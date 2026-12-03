//! Per-request context for async handlers.

use runact::CancellationToken;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// Identity, deadline and cancellation for one request.
///
/// Cloning is cheap and shares the cancellation token. The handler receives a
/// clone; the server keeps one to cancel on timeout or shutdown.
#[derive(Clone)]
pub struct RequestContext {
    request_id: u64,
    deadline: Instant,
    cancellation: CancellationToken,
    peer_addr: Option<SocketAddr>,
}

impl RequestContext {
    pub(crate) fn new(request_id: u64, deadline: Instant, peer_addr: Option<SocketAddr>) -> Self {
        Self {
            request_id,
            deadline,
            cancellation: CancellationToken::new(),
            peer_addr,
        }
    }

    /// Monotonic request id for logs and correlation.
    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    /// Absolute request deadline.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Time left before the deadline; zero once expired.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Whether the request has been cancelled (timeout, shutdown, or an explicit
    /// handler `cancel()`).
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    /// Cancel the request.
    ///
    /// The server observes this and returns 503 instead of waiting further;
    /// handlers can use it to abort work they no longer need.
    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    /// The cancellation token, for `select!` or `cancelled().await`.
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    /// Peer address, if available.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }
}
