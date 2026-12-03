# runact-web-server

A **minimal blocking HTTP/1.1 server** built on `runact-web` types and routing.
No hyper, no Tokio.

**Status: M3.** Adds async handlers executed as Runact tasks, with a
request deadline and cancellation token. The sync `runact-web` router path
remains. It is still not production-ready.

## Scope

- `std::net::TcpListener`, thread per connection
- request line + header framing with size limits
- `Content-Length` bodies (no chunked yet)
- `runact-web::Router` (synchronous handlers)
- HTTP/1.1 keep-alive, HTTP/1.0 close-by-default, max requests per connection
- automatic 405 with `Allow`, automatic `OPTIONS`
- HEAD routed as GET with body suppression
- safe response writing with `Content-Length`
- read/write/idle timeouts
- bounded connection admission with 503 on overload
- graceful shutdown: close idle keep-alive connections, drain in-flight
  requests up to `drain_timeout`, force sockets, then join finished threads
- malformed/slow-client tests (timeouts, header/body limits, response-splitting)
- async `AsyncHandler` bridge executed on Runact, with `request_timeout`,
  cooperative cancellation and 504/500/503 mapping

## Async bridge

```rust,no_run
use runact::Runtime;
use runact_web_server::{RequestContext, Server};
use runact_web::request::Request;
use runact_web::response::{Response, StatusCode};
# let runtime = Runtime::new().unwrap();
let app = Server::new_async(
    |_request: Request, context: RequestContext| async move {
        // runs on a Runact worker
        let _ = context.remaining();
        Response {
            status: StatusCode::OK,
            reason: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: Default::default(),
            body: b"hello".to_vec(),
        }
    },
    runtime.handle(),
);
# drop(app);
```

The `Runtime` must outlive the server. On timeout the server returns 504 and
cancels the context token; the handler must observe it or the task leaks. On
shutdown, async in-flight requests get `drain_timeout`; after that the token is
cancelled and the connection is forced. Async mode owns routing/405/OPTIONS;
the server's automatic 405/OPTIONS apply only to the sync router path.

## Not yet

- streaming bodies
- HTTP/2, TLS
- WebSocket upgrade
- async-mode automatic 405/OPTIONS (delegated to the async handler)
- orphan-task accounting after a request timeout: handlers **must** observe
  the cancellation token, otherwise a timed-out task keeps running on the
  worker pool and is not counted against `max_connections`
- chunked request bodies
- graceful drain of active connections on shutdown
- automatic 405/OPTIONS responses bypass `runact-web` router middleware;
  server-level hooks/CORS come later
- handler panics become 500s; panics in request/response I/O are not caught,
  and `panic = "abort"` downstream disables the 500 isolation
- overload rejects use one short-lived thread per rejected connection; a
  connection flood can still create many short-lived threads

## Example

```rust,no_run
use runact_web::request::Method;
use runact_web::response::{Response, StatusCode};
use runact_web::router::Router;
use runact_web_server::Server;

let mut router = Router::new();
router.route(Method::Get, "/", |_| Response {
    status: StatusCode::OK,
    reason: "OK".into(),
    version: "HTTP/1.1".into(),
    headers: Default::default(),
    body: b"hello".to_vec(),
});

let server = Server::new(router)
    .bind("127.0.0.1:3000")
    .expect("bind");
server.serve().expect("serve");
```
