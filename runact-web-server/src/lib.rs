//! A minimal blocking HTTP/1.1 server for `runact-web`.
//!
//! **Status: M1.** HTTP/1.1 keep-alive, automatic 405/OPTIONS and bounded
//! connection admission are implemented. No streaming, HTTP/2, TLS, WebSocket
//! upgrade or Runact task bridge yet.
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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

    /// Serve until `shutdown` becomes true.
    ///
    /// The listener is polled in non-blocking mode so shutdown is observed
    /// within a few milliseconds. Active connection threads are detached;
    /// M0 does not yet drain them.
    pub fn serve_with_shutdown(self, shutdown: Arc<AtomicBool>) -> io::Result<()> {
        self.listener.set_nonblocking(true)?;
        let active = Arc::new(AtomicUsize::new(0));

        while !shutdown.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    // The listener is non-blocking; accepted sockets must be
                    // returned to blocking mode for the connection loop.
                    stream.set_nonblocking(false)?;

                    let Some(guard) = try_acquire(&active, self.config.max_connections) else {
                        let _ = thread::Builder::new()
                            .name("runact-web-reject".to_string())
                            .spawn(move || reject_overloaded(stream));
                        continue;
                    };

                    let router = self.router.clone();
                    let config = self.config.clone();
                    let spawned = thread::Builder::new()
                        .name("runact-web-connection".to_string())
                        .spawn(move || {
                            let _ = connection::serve(stream, router, config, guard);
                        });

                    if spawned.is_err() {
                        // The closure (and admission guard) is dropped here;
                        // the accept loop keeps running.
                    }
                }
                Err(ref error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(ref error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }

        Ok(())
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
    active: Arc<AtomicUsize>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<ConnectionGuard> {
    if max == 0 {
        active.fetch_add(1, Ordering::AcqRel);
        return Some(ConnectionGuard {
            active: active.clone(),
        });
    }

    let mut current = active.load(Ordering::Acquire);
    loop {
        if current >= max {
            return None;
        }
        match active.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                return Some(ConnectionGuard {
                    active: active.clone(),
                });
            }
            Err(actual) => current = actual,
        }
    }
}
