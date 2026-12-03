# runact-web-server

A **minimal blocking HTTP/1.1 server** built on `runact-web` types and routing.
No hyper, no Tokio.

**Status: M2.** Keep-alive, 405/OPTIONS, admission and graceful
drain/shutdown are implemented. It is still not production-ready.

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

## Not yet

- streaming bodies
- HTTP/2, TLS
- WebSocket upgrade
- Runact task bridge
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
