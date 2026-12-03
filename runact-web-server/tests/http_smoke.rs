use runact_web::headers::Headers;
use runact_web::request::{Method, Request};
use runact_web::response::{Response, StatusCode};
use runact_web::router::Router;
use runact_web_server::{Server, ServerConfig};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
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
    router.route(Method::Get, "/only", |_| {
        response(StatusCode::OK, b"only get".to_vec())
    });
    router.route(Method::Get, "/slow", |_| {
        std::thread::sleep(Duration::from_millis(200));
        response(StatusCode::OK, b"slow".to_vec())
    });
    router.route(Method::Get, "/very-slow", |_| {
        std::thread::sleep(Duration::from_secs(2));
        response(StatusCode::OK, b"very slow".to_vec())
    });
    router.route(Method::Get, "/panic", |_| -> Response {
        panic!("handler panic");
    });
    router.route(Method::Get, "/bad-header", |_| {
        let mut headers = Headers::new();
        headers.insert("X-Bad", "ok\r\nInjected: yes");
        Response {
            headers,
            ..response(StatusCode::OK, b"bad".to_vec())
        }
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
        Self::start_with_router(router(), config)
    }

    fn start_with_router(router: Router, config: ServerConfig) -> Self {
        let bound = Server::new(router)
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

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.addr).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream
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

fn read_one_response(stream: &mut TcpStream) -> Response {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let read = stream.read(&mut byte).expect("read header");
        assert_eq!(read, 1, "unexpected EOF in headers");
        head.push(byte[0]);
        assert!(head.len() < 64 * 1024, "header too large");
    }

    let parsed = Response::parse(&head).expect("parse headers");
    let length = parsed
        .headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).expect("read body");

    let mut raw = head;
    raw.extend_from_slice(&body);
    Response::parse(&raw).expect("parse response")
}

#[test]
fn keep_alive_serves_two_requests_on_one_connection() {
    let server = Running::start(ServerConfig::default());
    let mut stream = server.connect();

    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("first request");
    let first = read_one_response(&mut stream);
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.headers.get("connection"), Some("keep-alive"));

    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .expect("second request");
    let second = read_one_response(&mut stream);
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(second.headers.get("connection"), Some("close"));

    let mut eof = [0u8; 1];
    assert_eq!(stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn max_requests_per_connection_closes() {
    let config = ServerConfig {
        max_requests_per_connection: 1,
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let mut stream = server.connect();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("request");
    let response = read_one_response(&mut stream);
    assert_eq!(response.headers.get("connection"), Some("close"));
    let mut eof = [0u8; 1];
    assert_eq!(stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn wrong_method_is_405_with_allow() {
    let server = Running::start(ServerConfig::default());
    let response = Response::parse(&server.send(
        b"POST /only HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ))
    .expect("parse response");
    assert_eq!(response.status, StatusCode::MethodNotAllowed);
    let allow = response.headers.get("allow").expect("Allow header");
    assert!(allow.contains("GET"));
    assert!(allow.contains("HEAD"));
}

#[test]
fn automatic_options_reports_allow() {
    let server = Running::start(ServerConfig::default());
    let response = Response::parse(
        &server.send(b"OPTIONS /only HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
    .expect("parse response");
    assert_eq!(response.status.as_u16(), 204);
    assert_eq!(response.headers.get("allow"), Some("GET, HEAD, OPTIONS"));
}

#[test]
fn connection_admission_returns_503() {
    let config = ServerConfig {
        max_connections: 1,
        ..ServerConfig::default()
    };
    let server = Running::start(config);

    let mut held = server.connect();
    held.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("first request");
    let first = read_one_response(&mut held);
    assert_eq!(first.status, StatusCode::OK);

    let response = Response::parse(
        &server.send(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
    )
    .expect("parse response");
    assert_eq!(response.status, StatusCode::ServiceUnavailable);
}

#[test]
fn http10_defaults_to_close() {
    let server = Running::start(ServerConfig::default());
    let mut stream = server.connect();
    stream
        .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .expect("request");
    let response = read_one_response(&mut stream);
    assert_eq!(response.headers.get("connection"), Some("close"));
    let mut eof = [0u8; 1];
    assert_eq!(stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn http10_keep_alive_is_opt_in() {
    let server = Running::start(ServerConfig::default());
    let mut stream = server.connect();
    stream
        .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n")
        .expect("first request");
    let first = read_one_response(&mut stream);
    assert_eq!(first.headers.get("connection"), Some("keep-alive"));

    stream
        .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .expect("second request");
    let second = read_one_response(&mut stream);
    assert_eq!(second.headers.get("connection"), Some("close"));
}

#[test]
fn pipelined_bytes_close_after_the_first_response() {
    let server = Running::start(ServerConfig::default());
    let mut stream = server.connect();
    stream
        .write_all(
            b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n              GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .expect("pipelined requests");
    let first = read_one_response(&mut stream);
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.headers.get("connection"), Some("close"));
    let mut eof = [0u8; 1];
    assert_eq!(stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn max_requests_two_serves_exactly_two() {
    let config = ServerConfig {
        max_requests_per_connection: 2,
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let mut stream = server.connect();

    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("first");
    let first = read_one_response(&mut stream);
    assert_eq!(first.headers.get("connection"), Some("keep-alive"));

    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("second");
    let second = read_one_response(&mut stream);
    assert_eq!(second.headers.get("connection"), Some("close"));
    let mut eof = [0u8; 1];
    assert_eq!(stream.read(&mut eof).expect("eof"), 0);
}

#[test]
fn duplicate_connection_fields_are_combined() {
    let server = Running::start(ServerConfig::default());
    let response = Response::parse(&server.send(
        b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nConnection: close\r\n\r\n",
    ))
    .expect("parse response");
    assert_eq!(response.headers.get("connection"), Some("close"));
}

#[test]
fn shutdown_closes_idle_keep_alive_promptly() {
    let server = Running::start(ServerConfig::default());
    let mut stream = server.connect();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("request");
    let response = read_one_response(&mut stream);
    assert_eq!(response.status, StatusCode::OK);

    let started = std::time::Instant::now();
    drop(server);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn shutdown_waits_for_in_flight_request() {
    let (started_tx, started_rx) = mpsc::channel();
    let mut router = Router::new();
    router.route(Method::Get, "/slow", move |_| {
        let _ = started_tx.send(());
        std::thread::sleep(Duration::from_millis(200));
        response(StatusCode::OK, b"slow".to_vec())
    });
    let server = Running::start_with_router(
        router,
        ServerConfig {
            drain_timeout: Duration::from_secs(2),
            ..ServerConfig::default()
        },
    );

    let mut client = server.connect();
    client
        .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("request");
    let reader = thread::spawn(move || read_one_response(&mut client));

    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("handler should start");
    drop(server);

    let response = reader.join().expect("reader thread");
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"slow");
}

#[test]
fn slow_header_is_timed_out() {
    let config = ServerConfig {
        read_timeout: Duration::from_millis(100),
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let mut stream = server.connect();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost:")
        .expect("partial request");
    let response = read_one_response(&mut stream);
    assert_eq!(response.status.as_u16(), 408);
}

#[test]
fn slow_body_is_timed_out() {
    let config = ServerConfig {
        read_timeout: Duration::from_millis(100),
        ..ServerConfig::default()
    };
    let server = Running::start(config);
    let mut stream = server.connect();
    stream
        .write_all(b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-Length: 10\r\n\r\n")
        .expect("headers only");
    let response = read_one_response(&mut stream);
    assert_eq!(response.status.as_u16(), 408);
}

#[test]
fn handler_panic_returns_500_and_closes() {
    let server = Running::start(ServerConfig::default());
    // No Connection: close in the request: the panic path itself must force
    // the connection closed, otherwise it could stay keep-alive.
    let response = Response::parse(&server.send(b"GET /panic HTTP/1.1\r\nHost: localhost\r\n\r\n"))
        .expect("parse response");
    assert_eq!(response.status, StatusCode::InternalServerError);
    assert_eq!(response.headers.get("connection"), Some("close"));

    // The panic must not poison the server; the next connection still works.
    let next = Response::parse(&server.send(&get("/"))).expect("parse next response");
    assert_eq!(next.status, StatusCode::OK);
}

#[test]
fn invalid_response_header_closes_without_sending() {
    let server = Running::start(ServerConfig::default());
    let raw = server.send(&get("/bad-header"));
    assert!(raw.is_empty(), "response header injection must not be sent");
}

#[test]
fn drain_timeout_forces_a_stuck_handler() {
    let (started_tx, started_rx) = mpsc::channel();
    let mut router = Router::new();
    router.route(Method::Get, "/very-slow", move |_| {
        let _ = started_tx.send(());
        std::thread::sleep(Duration::from_secs(2));
        response(StatusCode::OK, b"very slow".to_vec())
    });
    let server = Running::start_with_router(
        router,
        ServerConfig {
            drain_timeout: Duration::from_millis(100),
            ..ServerConfig::default()
        },
    );

    let mut client = server.connect();
    client
        .write_all(b"GET /very-slow HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .expect("request");
    let reader = thread::spawn(move || {
        let started = std::time::Instant::now();
        let mut byte = [0u8; 1];
        let result = client.read(&mut byte);
        (started.elapsed(), result)
    });
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("handler should start");

    drop(server);
    let (client_elapsed, _) = reader.join().expect("client read should unblock");

    // With force-close the client unblocks at ~drain_timeout. Without it, the
    // read would stay blocked until the 2 s handler finishes.
    assert!(
        client_elapsed < Duration::from_millis(1500),
        "force shutdown must unblock the client before the handler completes"
    );
}
