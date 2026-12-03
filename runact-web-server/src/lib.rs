//! A minimal blocking HTTP/1.1 server for `runact-web`.
//!
//! **Status: M2.** HTTP/1.1 keep-alive, automatic 405/OPTIONS, bounded
//! connection admission and graceful drain/shutdown are implemented. No
//! streaming, HTTP/2, TLS, WebSocket upgrade or Runact task bridge yet.
//!
//! This crate exists to keep HTTP transport separate from the `runact-web`
//! protocol layer. It uses only `std` + `runact-web`; no hyper, no Tokio.

pub mod config;
mod connection;
mod request;
mod response;

pub use config::ServerConfig;

use runact_web::response::StatusCode;
use runact_web::router::Router;
use std::io::{self, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A configured server, not yet bound.
pub struct Server {
    router: Router,
    config: ServerConfig,
}

impl Server {
    /// Create a server with default limits.
    pub fn new(router: Router) -> Self {
        Self {
            router,
            config: ServerConfig::default(),
        }
    }

    /// Replace the server configuration.
    pub fn with_config(mut self, config: ServerConfig) -> Self {
        self.config = config;
        self
    }

    /// Bind a TCP listener.
    pub fn bind<A: ToSocketAddrs>(self, addr: A) -> io::Result<BoundServer> {
        let listener = TcpListener::bind(addr)?;
        Ok(BoundServer {
            listener,
            router: Arc::new(self.router),
            config: self.config,
        })
    }
}

/// A bound server. Call [`serve`](Self::serve) or
/// [`serve_with_shutdown`](Self::serve_with_shutdown) to accept connections.
pub struct BoundServer {
    listener: TcpListener,
    router: Arc<Router>,
    config: ServerConfig,
}

impl BoundServer {
    /// The address the listener is bound to.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serve until the listener fails. This never returns on its own; use
    /// [`serve_with_shutdown`](Self::serve_with_shutdown) for a stoppable
    /// server.
    pub fn serve(self) -> io::Result<()> {
        self.serve_with_shutdown(Arc::new(AtomicBool::new(false)))
    }

    /// Serve until `shutdown` becomes true, then drain.
    ///
    /// Idle keep-alive connections are closed immediately. In-flight requests
    /// get `drain_timeout`; sockets still active after that are forcibly shut
    /// down. Finished connection threads are joined.
    pub fn serve_with_shutdown(self, shutdown: Arc<AtomicBool>) -> io::Result<()> {
        self.listener.set_nonblocking(true)?;
        let state = ServerState::new(self.config.max_connections);
        let mut handles = Vec::new();
        let mut accepted = 0usize;

        while !shutdown.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    // The listener is non-blocking; accepted sockets must be
                    // returned to blocking mode for the connection loop.
                    if stream.set_nonblocking(false).is_err() {
                        continue;
                    }

                    let (guard, in_flight) = match state.try_acquire(&stream) {
                        Ok(Some(acquired)) => acquired,
                        Ok(None) => {
                            let _ = thread::Builder::new()
                                .name("runact-web-reject".to_string())
                                .spawn(move || reject_overloaded(stream));
                            continue;
                        }
                        Err(()) => {
                            // Could not duplicate the socket for tracking;
                            // drop the connection rather than misreporting it
                            // as capacity overload.
                            drop(stream);
                            continue;
                        }
                    };

                    let router = self.router.clone();
                    let config = self.config.clone();
                    let connection_shutdown = shutdown.clone();
                    let spawned = thread::Builder::new()
                        .name("runact-web-connection".to_string())
                        .spawn(move || {
                            let _ = connection::serve(
                                stream,
                                router,
                                config,
                                guard,
                                connection_shutdown,
                                in_flight,
                            );
                        });

                    match spawned {
                        Ok(handle) => {
                            handles.push(handle);
                            accepted += 1;
                            if accepted % 64 == 0 {
                                handles.retain(|handle| !handle.is_finished());
                            }
                        }
                        Err(_) => {
                            // The closure (and admission guard) is dropped
                            // here; the accept loop keeps running.
                        }
                    }
                }
                Err(ref error) if error.kind() == io::ErrorKind::WouldBlock => {
                    // Reap finished connection threads so the handle vector
                    // does not grow for the lifetime of the accept loop.
                    handles.retain(|handle| !handle.is_finished());
                    thread::sleep(Duration::from_millis(10));
                }
                Err(ref error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }

        // Stop accepting. Close connections that are not currently executing
        // a request, then give in-flight work the drain window.
        state.shutdown_idle();
        let remaining = state.wait_empty(self.config.drain_timeout);
        if remaining > 0 {
            state.force_shutdown();
            let _ = state.wait_empty(Duration::from_secs(1));
        }
        join_finished(handles, Duration::from_secs(1));

        Ok(())
    }
}

struct ConnectionEntry {
    stream: TcpStream,
    in_flight: Arc<AtomicBool>,
}

struct ServerState {
    max_connections: usize,
    active: Mutex<usize>,
    idle: Condvar,
    connections: Mutex<std::collections::HashMap<u64, ConnectionEntry>>,
    next_id: AtomicU64,
}

impl ServerState {
    fn new(max_connections: usize) -> Arc<Self> {
        Arc::new(Self {
            max_connections,
            active: Mutex::new(0),
            idle: Condvar::new(),
            connections: Mutex::new(std::collections::HashMap::new()),
            next_id: AtomicU64::new(0),
        })
    }

    /// `Ok(Some(...))` acquired, `Ok(None)` at capacity, `Err(())` could not
    /// duplicate the socket for tracking.
    fn try_acquire(
        self: &Arc<Self>,
        stream: &TcpStream,
    ) -> Result<Option<(ConnectionGuard, Arc<AtomicBool>)>, ()> {
        let registered = stream.try_clone().map_err(|_| ())?;

        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.max_connections != 0 && *active >= self.max_connections {
                return Ok(None);
            }
            *active += 1;
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let in_flight = Arc::new(AtomicBool::new(false));
        self.connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                id,
                ConnectionEntry {
                    stream: registered,
                    in_flight: in_flight.clone(),
                },
            );

        Ok(Some((
            ConnectionGuard {
                state: self.clone(),
                id,
            },
            in_flight,
        )))
    }

    fn shutdown_idle(&self) {
        let connections = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for entry in connections.values() {
            if !entry.in_flight.load(Ordering::Acquire) {
                let _ = entry.stream.shutdown(Shutdown::Both);
            }
        }
    }

    fn force_shutdown(&self) {
        let connections = self
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for entry in connections.values() {
            let _ = entry.stream.shutdown(Shutdown::Both);
        }
    }

    fn wait_empty(&self, timeout: Duration) -> usize {
        let deadline = Instant::now().checked_add(timeout);
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *active > 0 {
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (next, _) = self
                        .idle
                        .wait_timeout(active, deadline - now)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    active = next;
                }
                None => {
                    active = self
                        .idle
                        .wait(active)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
        *active
    }
}

fn join_finished(handles: Vec<std::thread::JoinHandle<()>>, grace: Duration) {
    let deadline = Instant::now() + grace;
    for handle in handles {
        while !handle.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

/// Best-effort overload response. Runs on its own thread so the accept loop
/// is not serialized by rejects.
///
/// Send the 503 first, half-close, then drain briefly so closing does not
/// reset the response away while the client is still writing a body. Large
/// in-flight uploads are still best-effort.
fn reject_overloaded(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = response::write_error(
        &mut stream,
        StatusCode::ServiceUnavailable,
        "Service Unavailable",
        "server is at capacity",
    );
    let _ = stream.shutdown(Shutdown::Write);

    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut drained = 0usize;
    let mut buffer = [0u8; 4096];
    while drained < 1024 * 1024 && Instant::now() < deadline {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => drained += read,
            Err(ref error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(_) => break,
        }
    }
}

pub(crate) struct ConnectionGuard {
    state: Arc<ServerState>,
    id: u64,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.state
            .connections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
        let mut active = self
            .state
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active -= 1;
        self.state.idle.notify_all();
    }
}
