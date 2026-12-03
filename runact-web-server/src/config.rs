use std::time::Duration;

/// Limits and timeouts for the M0 server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Maximum bytes in the request line plus headers.
    pub max_header_bytes: usize,
    /// Maximum number of header lines.
    pub max_headers: usize,
    /// Maximum `Content-Length` body size.
    pub max_body_bytes: usize,
    /// Read timeout for headers and body.
    pub read_timeout: Duration,
    /// Write timeout for the response.
    pub write_timeout: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            max_header_bytes: 16 * 1024,
            max_headers: 100,
            max_body_bytes: 8 * 1024 * 1024,
            read_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_secs(10),
        }
    }
}
