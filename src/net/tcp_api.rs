//! Blocking TCP primitives built on `std::net`.
//!
//! Earlier versions used a Linux `epoll` reactor; that required `libc` and a
//! platform-specific, non-blocking socket layer. The standard library's
//! blocking sockets are portable, simpler to audit, and sufficient for the
//! thread-per-connection networking model used by `net::tcp` and `runact-web`.
//!
//! Reads and writes block. Callers that must not block an actor worker run
//! them on dedicated threads, which is what `NetConnection` and the WebSocket
//! server already do.

use std::io::{Read, Write};
use std::net::{
    SocketAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream, ToSocketAddrs,
};
use std::time::Duration;

/// A blocking TCP listener.
pub struct TcpListener {
    inner: StdTcpListener,
}

impl TcpListener {
    /// Bind to an address.
    pub fn bind<A: ToSocketAddrs>(addr: A) -> std::io::Result<Self> {
        Ok(Self {
            inner: StdTcpListener::bind(addr)?,
        })
    }

    /// Accept the next connection, blocking until one arrives.
    pub fn accept(&self) -> std::io::Result<TcpStream> {
        let (stream, _addr) = self.inner.accept()?;
        Ok(TcpStream { inner: stream })
    }

    /// The local address this listener is bound to.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    /// Set the timeout used by [`accept`](Self::accept).
    pub fn set_nonblocking(&self, nonblocking: bool) -> std::io::Result<()> {
        self.inner.set_nonblocking(nonblocking)
    }
}

/// A blocking TCP stream.
pub struct TcpStream {
    inner: StdTcpStream,
}

impl TcpStream {
    /// Connect to a remote address.
    pub fn connect<A: ToSocketAddrs>(addr: A) -> std::io::Result<Self> {
        Ok(Self {
            inner: StdTcpStream::connect(addr)?,
        })
    }

    /// Write the entire buffer.
    pub fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        self.inner.write_all(buf)
    }

    /// Flush buffered data.
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }

    /// Read up to `buf.len()` bytes. Returns `Ok(0)` at end of stream.
    pub fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }

    /// Read exactly `buf.len()` bytes.
    pub fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        self.inner.read_exact(buf)
    }

    /// Read until end of stream.
    pub fn read_to_end(&mut self, buf: &mut Vec<u8>) -> std::io::Result<usize> {
        self.inner.read_to_end(buf)
    }

    /// Shut down the read, write, or both halves.
    pub fn shutdown(&self, how: std::net::Shutdown) -> std::io::Result<()> {
        self.inner.shutdown(how)
    }

    /// Set the timeout for blocking reads.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }

    /// Set the timeout for blocking writes.
    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.inner.set_write_timeout(timeout)
    }

    /// The peer address, if connected.
    pub fn peer_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.peer_addr()
    }

    /// The local address, if connected.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

impl Read for TcpStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for TcpStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
