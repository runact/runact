//! A minimal blocking HTTP/1.1 server for `runact-web`.
//!
//! **Status: M3.** Adds a Runact task bridge: async handlers receive a
//! request context with a deadline and cancellation token and execute on the
//! Runact executor. The synchronous `runact-web::Router` path remains. No
//! streaming, HTTP/2, TLS or WebSocket upgrade yet.
//!
//! This crate exists to keep HTTP transport separate from the `runact-web`
//! protocol layer. It uses `std` + `runact` + `runact-web`; no hyper, no Tokio.

pub mod config;
mod connection;
pub mod context;
pub mod handler;
mod request;
mod response;

pub use config::ServerConfig;
pub use context::RequestContext;
pub use handler::{AsyncHandler, BoxFuture};

use runact::RuntimeHandle;
use runact_web::response::StatusCode;
use runact_web::router::Router;
use std::io::{self, Read};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Dispatch strategy: synchronous `runact-web` router or a Runact task.
#[derive(Clone)]
pub(crate) enum Dispatcher {
    Sync(Arc<Router>),
    Async {
        handler: Arc<dyn AsyncHandler>,
        runtime: RuntimeHandle,
        request_ids: Arc<AtomicU64>,
    },
}

impl Dispatcher {
    pub(crate) fn next_request_id(&self) -> u64 {
        match self {
            Self::Sync(_) => 0,
            Self::Async { request_ids, .. } => request_ids.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// A configured server, not yet bound.
pub struct Server {
    dispatcher: Dispatcher,
    config: ServerConfig,
}

impl Server {
    /// Create a server using the synchronous `runact-web` router.
    pub fn new(router: Router) -> Self {
        Self {
            dispatcher: Dispatcher::Sync(Arc::new(router)),
            config: ServerConfig::default(),
        }
    }

    /// Create a server whose handlers execute as Runact tasks.
    ///
    /// The handler owns routing, 405/OPTIONS and extraction. The server
    /// provides a deadline and cancellation token, returns 504 on deadline,
    /// and maps handler panics/shutdown to 500/503.
    ///
    /// The [`Runtime`](runact::Runtime) must outlive the server. Dropping the
    /// runtime shuts down the shared executor, after which spawns fail and
    /// requests receive 503.
    pub fn new_async<H: AsyncHandler>(handler: H, runtime: RuntimeHandle) -> Self {
        Self {
            dispatcher: Dispatcher::Async {
                handler: Arc::new(handler),
                runtime,
                request_ids: Arc::new(AtomicU64::new(0)),
            },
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
            dispatcher: self.dispatcher,
            config: self.config,
        })
    }
}

/// A bound server. Call [`serve`](Self::serve) or
/// [`serve_with_shutdown`](Self::serve_with_shutdown) to accept connections.
pub struct BoundServer {
    listener: TcpListener,
    dispatcher: Dispatcher,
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

                    let dispatcher = self.dispatcher.clone();
                    let config = self.config.clone();
                    let connection_shutdown = shutdown.clone();
                    let connection_force = state.force.clone();
                    let spawned = thread::Builder::new()
                        .name("runact-web-connection".to_string())
                        .spawn(move || {
                            let _ = connection::serve(
                                stream,
                                dispatcher,
                                config,
                                guard,
                                connection_shutdown,
                                connection_force,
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
            state.force.store(true, Ordering::Release);
            // Give async dispatches a moment to write their 503 before
            // forcibly closing sockets.
            let _ = state.wait_empty(FORCE_GRACE);
            state.force_shutdown();
            let _ = state.wait_empty(Duration::from_secs(1));
        }
        join_finished(handles, Duration::from_secs(1));

        Ok(())
    }
}

/// Grace between setting `force` and closing sockets, so a connection thread
/// that was descheduled can still write its 503.
const FORCE_GRACE: Duration = Duration::from_millis(200);

struct ConnectionEntry {
    stream: TcpStream,
    in_flight: Arc<AtomicBool>,
}

struct ServerState {
    max_connections: usize,
    active: Mutex<usize>,
    /// Set after the drain deadline; connections abort in-flight async work.
    force: Arc<AtomicBool>,
    idle: Condvar,
    connections: Mutex<std::collections::HashMap<u64, ConnectionEntry>>,
    next_id: AtomicU64,
}

impl ServerState {
    fn new(max_connections: usize) -> Arc<Self> {
        Arc::new(Self {
            max_connections,
            active: Mutex::new(0),
            force: Arc::new(AtomicBool::new(false)),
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
