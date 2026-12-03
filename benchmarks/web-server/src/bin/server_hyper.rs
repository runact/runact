use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use tokio::net::TcpListener;

async fn handle(request: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path();
    let (content_type, body) = if path == "/" {
        ("text/plain; charset=utf-8", "Hello, World!".to_string())
    } else if path == "/json" {
        ("application/json", r#"{"message":"Hello, World!"}"#.to_string())
    } else if let Some(id) = path.strip_prefix("/users/") {
        ("application/json", format!(r#"{{"id":"{id}"}}"#))
    } else {
        return Ok(Response::builder()
            .status(404)
            .body(Full::new(Bytes::new()))
            .unwrap());
    };

    Ok(Response::builder()
        .status(200)
        .header("content-type", content_type)
        .header("content-length", body.len().to_string())
        .body(Full::new(Bytes::from(body)))
        .unwrap())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = runact_web_server_bench::addr_from_args();
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("hyper server on {addr}");

    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let _ = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(io, hyper::service::service_fn(handle))
                .await;
        });
    }
}
