use std::time::Duration;

/// Limits and timeouts for the server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Maximum bytes in the request line plus headers.
    pub max_header_bytes: usize,
    /// Maximum number of header lines.
    pub max_headers: usize,
    /// Maximum `Content-Length` body size.
    pub max_body_bytes: usize,
    /// Read timeout for the first request (headers and body).
    pub read_timeout: Duration,
    /// Idle timeout between keep-alive requests.
    pub keep_alive_timeout: Duration,
    /// Write timeout for the response.
    pub write_timeout: Duration,
    /// Maximum concurrent connection threads. `0` means unlimited.
    pub max_connections: usize,
    /// Maximum requests served on one connection. `0` means unlimited.
    pub max_requests_per_connection: usize,
    /// How long shutdown waits for in-flight requests before forcing sockets
    /// closed.
    pub drain_timeout: Duration,
    /// Deadline for one async request. On expiry the server returns 504 and
    /// cancels the request token; the handler must observe it to stop early.
    /// `Duration::ZERO` means no practical deadline.
    pub request_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024,
            max_headers: 100,
            max_body_bytes: 8 * 1024 * 1024,
            read_timeout: Duration::from_secs(10),
            keep_alive_timeout: Duration::from_secs(60),
            write_timeout: Duration::from_secs(10),
            max_connections: 1024,
            max_requests_per_connection: 100,
            drain_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
        }
    }
}
