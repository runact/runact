# runact-web-server

A **minimal blocking HTTP/1.1 server** built on `runact-web` types and routing.
No hyper, no Tokio.

**Status: M0 scaffold.** It handles one request per connection, then closes.
It is not production-ready.

## Scope

- `std::net::TcpListener`, thread per connection
- request line + header framing with size limits
- `Content-Length` bodies (no chunked yet)
- `runact-web::Router` (synchronous handlers)
- safe response writing with `Content-Length`
- read/write timeouts
- graceful shutdown flag

## Not yet

- keep-alive
- streaming bodies
- HTTP/2, TLS
- WebSocket upgrade
- Runact task bridge
- connection admission / backpressure
- 405, HEAD specifics beyond body suppression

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
