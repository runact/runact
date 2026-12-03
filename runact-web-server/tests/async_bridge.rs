use runact::Runtime;
use runact_web::headers::Headers;
use runact_web::request::Request;
use runact_web::response::{Response, StatusCode};
use runact_web_server::{AsyncHandler, RequestContext, Server, ServerConfig};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn response(status: StatusCode, body: impl Into<Vec<u8>>) -> Response {
    Response {
        status,
        reason: status.reason().to_string(),
        version: "HTTP/1.1".to_string(),
        headers: Headers::new(),
        body: body.into(),
    }
}

struct Running {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    runtime: Runtime,
}

impl Running {
    fn start<H: AsyncHandler>(handler: H, config: ServerConfig) -> Self {
        let runtime = Runtime::new().expect("runtime");
        let server = Server::new_async(handler, runtime.handle()).with_config(config);
        let bound = server.bind("127.0.0.1:0").expect("bind");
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
            runtime,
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
        let _ = self.runtime.shutdown();
    }
}

fn get(path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").into_bytes()
}

#[test]
fn async_handler_runs_on_runact_and_returns() {
    let server = Running::start(
        |_request: Request, context: RequestContext| async move {
            assert!(context.remaining() > Duration::ZERO);
            let worker = std::thread::current()
                .name()
                .unwrap_or_default()
                .to_string();
            assert!(worker.starts_with("runact-async-worker"), "{worker}");
            let mut headers = Headers::new();
            headers.insert("X-Async", "yes");
            Response {
                headers,
                ..response(StatusCode::OK, b"async hello".to_vec())
            }
        },
        ServerConfig::default(),
    );

    let response = Response::parse(&server.send(&get("/"))).expect("parse response");
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"async hello");
    assert_eq!(response.headers.get("x-async"), Some("yes"));
}

#[test]
fn async_request_timeout_returns_504_and_cancels() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();

    let server = Running::start(
        move |_request: Request, context: RequestContext| {
            let flag = flag.clone();
            async move {
                let token = context.cancellation_token();
                token.cancelled().await;
                flag.store(true, Ordering::SeqCst);
                response(StatusCode::OK, b"late".to_vec())
            }
        },
        ServerConfig {
            request_timeout: Duration::from_millis(100),
            ..ServerConfig::default()
        },
    );

    let started = Instant::now();
    let response = Response::parse(&server.send(&get("/"))).expect("parse response");
    assert_eq!(response.status.as_u16(), 504);
    assert!(started.elapsed() < Duration::from_secs(2));

    // The token is cancelled cooperatively and the handler observes it.
    for _ in 0..100 {
        if cancelled.load(Ordering::SeqCst) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cancelled.load(Ordering::SeqCst));
}

#[test]
fn async_handler_panic_returns_500() {
    let server = Running::start(
        |request: Request, _context: RequestContext| async move {
            if request.path == "/panic" {
                panic!("async handler panic");
            }
            response(StatusCode::OK, b"alive".to_vec())
        },
        ServerConfig::default(),
    );

    let response = Response::parse(&server.send(&get("/panic"))).expect("parse response");
    assert_eq!(response.status, StatusCode::InternalServerError);

    // The server survives the panic.
    let next = Response::parse(&server.send(&get("/"))).expect("parse next response");
    assert_eq!(next.status, StatusCode::OK);
    assert_eq!(next.body, b"alive");
}

#[test]
fn async_shutdown_cancels_pending_handler() {
    let (started_tx, started_rx) = mpsc::channel();
    let server = Running::start(
        move |_request: Request, _context: RequestContext| {
            let started_tx = started_tx.clone();
            async move {
                let _ = started_tx.send(());
                std::future::pending::<()>().await;
                response(StatusCode::OK, Vec::new())
            }
        },
        ServerConfig {
            drain_timeout: Duration::from_millis(100),
            ..ServerConfig::default()
        },
    );

    let mut stream = TcpStream::connect(server.addr).expect("connect");
    stream.write_all(&get("/")).expect("write request");
    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("handler should start");

    server.shutdown.store(true, Ordering::Release);
    let mut response = Vec::new();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    let _ = stream.read_to_end(&mut response);
    let parsed = Response::parse(&response).expect("parse shutdown response");
    assert_eq!(parsed.status.as_u16(), 503);
    drop(server);
}

#[test]
fn async_shutdown_drains_a_fast_handler() {
    let (started_tx, started_rx) = mpsc::channel();
    let server = Running::start(
        move |_request: Request, _context: RequestContext| {
            let started_tx = started_tx.clone();
            async move {
                let _ = started_tx.send(());
                std::thread::sleep(Duration::from_millis(100));
                response(StatusCode::OK, b"drained".to_vec())
            }
        },
        ServerConfig {
            drain_timeout: Duration::from_secs(2),
            ..ServerConfig::default()
        },
    );

    let mut stream = TcpStream::connect(server.addr).expect("connect");
    stream.write_all(&get("/")).expect("write request");
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("handler should start");

    server.shutdown.store(true, Ordering::Release);
    let mut raw = Vec::new();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    stream.read_to_end(&mut raw).expect("read response");
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"drained");
}

#[test]
fn executor_shutdown_maps_to_503() {
    let mut runtime = Runtime::new().expect("runtime");
    let handle = runtime.handle();
    runtime.shutdown().expect("shutdown runtime");

    let server = Server::new_async(
        |_request: Request, _context: RequestContext| async move {
            response(StatusCode::OK, b"unreachable".to_vec())
        },
        handle,
    );
    let bound = server.bind("127.0.0.1:0").expect("bind");
    let addr = bound.local_addr().expect("local_addr");
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = shutdown.clone();
    let server_thread = thread::spawn(move || {
        bound
            .serve_with_shutdown(flag)
            .expect("server should stop cleanly");
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    stream.write_all(&get("/")).expect("write");
    stream.shutdown(Shutdown::Write).expect("shutdown write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read");
    let response = Response::parse(&raw).expect("parse response");
    assert_eq!(response.status.as_u16(), 503);

    shutdown.store(true, Ordering::Release);
    server_thread.join().expect("server thread");
}
