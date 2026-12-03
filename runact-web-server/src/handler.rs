//! Async handler contract for the Runact bridge.

use crate::context::RequestContext;
use runact_web::request::Request;
use runact_web::response::Response;
use std::future::Future;
use std::pin::Pin;

/// Boxed, `Send` future used at the Runact boundary.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// An asynchronous request handler executed as a Runact task.
///
/// The server creates a [`RequestContext`], spawns `handle` on the Runact
/// executor, and waits for the response with the request deadline. On timeout
/// it returns 504 and cancels the context token; it does not forcibly stop the
/// task.
///
/// **Handlers must observe the cancellation token.** A handler that ignores it
/// keeps running after the 504, consumes a Runact worker, and is not counted
/// against `max_connections` (the connection is already released). Repeated
/// timeouts can therefore accumulate orphan tasks.
pub trait AsyncHandler: Send + Sync + 'static {
    fn handle(&self, request: Request, context: RequestContext) -> BoxFuture<Response>;
}

impl<F, Fut> AsyncHandler for F
where
    F: Fn(Request, RequestContext) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    fn handle(&self, request: Request, context: RequestContext) -> BoxFuture<Response> {
        Box::pin(self(request, context))
    }
}
