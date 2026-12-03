//! Connection lifecycle: keep-alive, dispatch, 405/OPTIONS.

use crate::ConnectionGuard;
use crate::config::ServerConfig;
use crate::request::{self, ReadError};
use crate::response;
use runact_web::headers::Headers;
use runact_web::request::{Method, Request};
use runact_web::response::{Response, StatusCode};
use runact_web::router::Router;
use std::io;
use std::net::TcpStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn serve(
    mut stream: TcpStream,
    router: Arc<Router>,
    config: ServerConfig,
    _guard: ConnectionGuard,
    shutdown: Arc<AtomicBool>,
    in_flight: Arc<AtomicBool>,
) -> io::Result<()> {
    stream.set_write_timeout(Some(config.write_timeout))?;
    let _ = stream.set_nodelay(true);

    let mut served = 0usize;
    loop {
        if served > 0 && shutdown.load(Ordering::Acquire) {
            break;
        }
        let read_timeout = if served == 0 {
            config.read_timeout
        } else {
            config.keep_alive_timeout
        };
        stream.set_read_timeout(Some(read_timeout))?;

        let outcome = match request::read_request(&mut stream, &config) {
            Ok(Some(outcome)) => outcome,
            Ok(None) => break,
            Err(ReadError::Http {
                status,
                reason,
                message,
            }) => {
                let _ = response::write_error(&mut stream, status, reason, message);
                break;
            }
            Err(ReadError::Io(error))
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                if served == 0 {
                    let _ = response::write_error(
                        &mut stream,
                        StatusCode::Custom(408),
                        "Request Timeout",
                        "request read timed out",
                    );
                }
                break;
            }
            Err(ReadError::Io(error)) => return Err(error),
        };

        in_flight.store(true, Ordering::Release);
        let method = outcome.request.method;
        let mut keep_alive = keep_alive_for(&outcome.request, &config, served)
            && !outcome.pipelined
            && !shutdown.load(Ordering::Acquire);

        let (response, panicked) =
            match catch_unwind(AssertUnwindSafe(|| dispatch(&router, outcome.request))) {
                Ok(response) => (response, false),
                Err(_) => (
                    response::error_response(
                        StatusCode::InternalServerError,
                        "Internal Server Error",
                        "internal server error",
                    ),
                    true,
                ),
            };
        if panicked {
            // A handler panic is not safe to keep alive; respond 500 and close.
            keep_alive = false;
        }
        let write_result = response::write_response(&mut stream, &response, method, keep_alive);
        in_flight.store(false, Ordering::Release);
        write_result?;

        if !keep_alive || shutdown.load(Ordering::Acquire) {
            break;
        }
        served += 1;
    }

    Ok(())
}

fn keep_alive_for(request: &Request, config: &ServerConfig, served: usize) -> bool {
    let mut close = false;
    let mut keep_alive = false;
    if let Some(value) = request.headers.get("connection") {
        for token in value.split(',') {
            match token.trim().to_ascii_lowercase().as_str() {
                "close" => close = true,
                "keep-alive" => keep_alive = true,
                _ => {}
            }
        }
    }

    let protocol_keep_alive = if request.version == "HTTP/1.1" {
        !close
    } else {
        keep_alive && !close
    };
    let request_limit_ok =
        config.max_requests_per_connection == 0 || served + 1 < config.max_requests_per_connection;

    protocol_keep_alive && request_limit_ok
}

fn dispatch(router: &Router, request: Request) -> Response {
    let original_method = request.method;
    let allowed = router.allowed_methods(&request.path);

    let routing_method = if original_method == Method::Head {
        if allowed.contains(&Method::Head) {
            Method::Head
        } else {
            Method::Get
        }
    } else {
        original_method
    };

    // Automatic OPTIONS when no explicit OPTIONS route exists.
    if original_method == Method::Options
        && !allowed.is_empty()
        && !allowed.contains(&Method::Options)
    {
        return allow_response(StatusCode::NoContent, &allowed);
    }

    if !allowed.is_empty() && !allowed.contains(&routing_method) {
        return allow_response(StatusCode::MethodNotAllowed, &allowed);
    }

    let mut request = request;
    if original_method == Method::Head {
        request.method = routing_method;
    }
    router.handle(request)
}

fn allow_response(status: StatusCode, allowed: &[Method]) -> Response {
    let mut methods: Vec<String> = allowed.iter().map(ToString::to_string).collect();
    if allowed.contains(&Method::Get) && !allowed.contains(&Method::Head) {
        methods.push("HEAD".to_string());
    }
    if !allowed.is_empty() && !allowed.contains(&Method::Options) {
        methods.push("OPTIONS".to_string());
    }

    let mut headers = Headers::new();
    headers.insert("Allow", &methods.join(", "));

    Response {
        status,
        reason: status.reason().to_string(),
        version: "HTTP/1.1".to_string(),
        headers,
        body: Vec::new(),
    }
}
