//! A minimal blocking HTTP/1.1 server for `runact-web`.
//!
//! **Status: M0 scaffold.** One request per connection, then close. No
//! keep-alive, streaming, HTTP/2, TLS or WebSocket upgrade yet.
//!
//! This crate exists to keep HTTP transport separate from the `runact-web`
//! protocol layer. It uses only `std` + `runact-web`; no hyper, no Tokio.

pub mod config;
mod connection;
mod request;
mod response;

pub use config::ServerConfig;

use runact_web::router::Router;
use std::io;
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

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

        while !shutdown.load(Ordering::Acquire) {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    // The listener is non-blocking; accepted sockets must be
                    // returned to blocking mode for the connection loop.
                    stream.set_nonblocking(false)?;
                    let router = self.router.clone();
                    let config = self.config.clone();

                    let spawned = thread::Builder::new()
                        .name("runact-web-connection".to_string())
                        .spawn(move || {
                            let _ = connection::serve(stream, router, config);
                        });

                    if spawned.is_err() {
                        // Drop the stream; the accept loop keeps running.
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
