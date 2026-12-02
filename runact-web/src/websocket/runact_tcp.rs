//! Adapter that bridges `runact::net::tcp_api::TcpStream` to `std::io::Read`
//! and `std::io::Write`, so it can be used with `WebSocketServer` and
//! `AsyncWebSocket`.
//!
//! Sockets are blocking `std::net` sockets. The adapter simply delegates;
//! the WebSocket server runs reads/writes on its own reader and writer
//! threads, so blocking there does not stall a Runact worker.

use std::io::{self, Read, Write};
use std::time::Duration;

/// Wrapper that implements `Read` and `Write` for `runact::net::tcp_api::TcpStream`.
pub struct RunactTcpStream(pub runact::net::tcp_api::TcpStream);

impl Read for RunactTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for RunactTcpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Report partial progress. `write_all_with_shutdown` owns the retry
        // loop; swallowing a partial write here would duplicate bytes after a
        // timeout and corrupt the frame.
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl super::server::SetReadTimeout for RunactTcpStream {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_write_timeout(timeout)
    }
}

impl RunactTcpStream {
    /// Returns a reference to the inner runact `TcpStream`.
    pub fn inner(&self) -> &runact::net::tcp_api::TcpStream {
        &self.0
    }

    /// Consumes the adapter and returns the inner runact `TcpStream`.
    pub fn into_inner(self) -> runact::net::tcp_api::TcpStream {
        self.0
    }
}
