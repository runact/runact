use runact_web::headers::Headers;
use runact_web::request::{Method, Request};
use runact_web::response::{Response, StatusCode};
use runact_web::router::Router;
use runact_web_server::{Server, ServerConfig};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

fn response(status: StatusCode, body: impl Into<Vec<u8>>) -> Response {
    Response {
        status,
        reason: status.reason().to_string(),
        version: "HTTP/1.1".to_string(),
        headers: Headers::new(),
        body: body.into(),
    }
}

fn router() -> Router {
    let mut router = Router::new();
    router.route(Method::Get, "/", |_| {
        response(StatusCode::OK, b"hello".to_vec())
    });
    router.route(Method::Get, "/hello", |_| {
        let mut headers = Headers::new();
        headers.insert("X-Test", "yes");
        Response {
            headers,
            ..response(StatusCode::OK, b"hello".to_vec())
        }
    });
    router.route(Method::Post, "/echo", |request: Request| {
        response(StatusCode::OK, request.body)
    });
    router
}

struct Running {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Running {
    fn start(config: ServerConfig) -> Self {
        let bound = Server::new(router())
            .with_config(config)
            .bind("127.0.0.1:0")
            .expect("bind");
        let addr = bound.local_addr().expect("local_addr");
        let shutdown = Arc::new(AtomicBool::new(false));
        let flag = shutdown.clone();
        let thread = thread::spawn(move || {
            bound
                .serve_with_shutdown(flag)
                .expect("server should stop cleanly");
        });
        Self {
            addr,
            shutdown,
            thread: Some(thread),
        }
    }

    fn send(&self, request: &[u8]) -> Vec<u8> {
        let mut stream = TcpStream::connect(self.addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream.write_all(request).expect("write request");
        stream.shutdown(Shutdown::Write).expect("shutdown write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        response
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("server thread");
        }
    }
}

fn get(addr: &str) -> Vec<u8> {
    format!("GET {addr} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").into_bytes()
}

#[test]
fn get_root_returns_body_and_content_length() {
    let server = Running::start(ServerConfig::default());
    let raw = server.send(&get("/"));
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"hello");
    assert_eq!(response.headers.get("content-length"), Some("5"));
    assert_eq!(response.headers.get("connection"), Some("close"));
    assert_eq!(response.headers.get("x-test"), None);
}

#[test]
fn route_headers_are_preserved() {
    let server = Running::start(ServerConfig::default());
    let raw = server.send(&get("/hello"));
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.headers.get("x-test"), Some("yes"));
    assert_eq!(response.body, b"hello");
}

#[test]
fn unknown_route_is_404() {
    let server = Running::start(ServerConfig::default());
    let raw = server.send(&get("/missing"));
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.status, StatusCode::NotFound);
}

#[test]
fn post_body_is_read_exactly() {
    let server = Running::start(ServerConfig::default());
    let request = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 11\r\nConnection: close\r\n\r\nhello world";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"hello world");
}

#[test]
fn missing_host_is_400() {
    let server = Running::start(ServerConfig::default());
    let request = b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status, StatusCode::BadRequest);
}

#[test]
fn transfer_encoding_is_rejected() {
    let server = Running::start(ServerConfig::default());
    let request =
        b"POST /echo HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status, StatusCode::BadRequest);
}

#[test]
fn duplicate_content_length_is_rejected() {
    let server = Running::start(ServerConfig::default());
    let request =
        b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status, StatusCode::BadRequest);
}

#[test]
fn header_limit_is_enforced() {
    let config = ServerConfig {
        max_header_bytes: 16,
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Long: 0123456789abcdef\r\n\r\n";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status.as_u16(), 431);
}

#[test]
fn body_limit_is_enforced() {
    let config = ServerConfig {
        max_body_bytes: 4,
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let request = b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n0123456789";
    let response = Response::parse(&server.send(request)).expect("parse response");
    assert_eq!(response.status.as_u16(), 413);
}

#[test]
fn head_suppresses_the_body_but_keeps_length() {
    let server = Running::start(ServerConfig::default());
    let request = b"HEAD / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let raw = server.send(request);
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.body.is_empty());
    assert_eq!(response.headers.get("content-length"), Some("5"));
}

#[test]
fn server_shutdown_returns_promptly() {
    let server = Running::start(ServerConfig::default());
    let raw = server.send(&get("/"));
    assert!(Response::parse(&raw).is_ok());
    // `Running::drop` sets the flag and joins.
}
