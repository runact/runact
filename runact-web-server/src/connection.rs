//! Connection lifecycle: keep-alive, dispatch, 405/OPTIONS.

use crate::ConnectionGuard;
use crate::Dispatcher;
use crate::config::ServerConfig;
use crate::context::RequestContext;
use crate::handler::AsyncHandler;
use crate::request::{self, ReadError};
use crate::response;
use runact::{RuntimeHandle, TaskError};
use runact_web::headers::Headers;
use runact_web::request::{Method, Request};
use runact_web::response::{Response, StatusCode};
use runact_web::router::Router;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) fn serve(
    mut stream: TcpStream,
    dispatcher: Dispatcher,
    config: ServerConfig,
    _guard: ConnectionGuard,
    shutdown: Arc<AtomicBool>,
    force: Arc<AtomicBool>,
    in_flight: Arc<AtomicBool>,
) -> io::Result<()> {
    stream.set_write_timeout(Some(config.write_timeout))?;
    let _ = stream.set_nodelay(true);
    let peer_addr = stream.peer_addr().ok();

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
        let (response, force_close) = match catch_unwind(AssertUnwindSafe(|| {
            dispatch(&dispatcher, outcome.request, &config, peer_addr, &force)
        })) {
            Ok(result) => result,
            Err(_) => (
                response::error_response(
                    StatusCode::InternalServerError,
                    "Internal Server Error",
                    "internal server error",
                ),
                true,
            ),
        };
        if force_close {
            // Timeout, shutdown, panic or spawn failure is not safe to keep alive.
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

fn dispatch(
    dispatcher: &Dispatcher,
    request: Request,
    config: &ServerConfig,
    peer_addr: Option<SocketAddr>,
    force: &AtomicBool,
) -> (Response, bool) {
    match dispatcher {
        Dispatcher::Sync(router) => (dispatch_sync(router, request), false),
        Dispatcher::Async {
            handler, runtime, ..
        } => {
            // `0` means no practical deadline, matching the `0 = unlimited`
            // convention for the other limits.
            let deadline = if config.request_timeout.is_zero() {
                Instant::now() + Duration::from_secs(60 * 60 * 24 * 365 * 100)
            } else {
                Instant::now() + config.request_timeout
            };
            let context = RequestContext::new(dispatcher.next_request_id(), deadline, peer_addr);
            dispatch_async(handler.as_ref(), runtime, request, context, force)
        }
    }
}

fn map_task_result(result: Result<Response, TaskError>) -> (Response, bool) {
    match result {
        Ok(response) => (response, false),
        Err(TaskError::Panic(_)) => (
            response::error_response(
                StatusCode::InternalServerError,
                "Internal Server Error",
                "internal server error",
            ),
            true,
        ),
        Err(TaskError::Timeout) => (
            response::error_response(
                StatusCode::Custom(504),
                "Gateway Timeout",
                "request deadline exceeded",
            ),
            true,
        ),
        Err(TaskError::ExecutorShutdown) => (
            response::error_response(
                StatusCode::ServiceUnavailable,
                "Service Unavailable",
                "runact executor is shutting down",
            ),
            true,
        ),
    }
}

fn dispatch_async(
    handler: &dyn AsyncHandler,
    runtime: &RuntimeHandle,
    request: Request,
    context: RequestContext,
    force: &AtomicBool,
) -> (Response, bool) {
    let future = handler.handle(request, context.clone());
    let task = match runtime.spawn_task(future) {
        Ok(task) => task,
        Err(_) => {
            return (
                response::error_response(
                    StatusCode::ServiceUnavailable,
                    "Service Unavailable",
                    "runact executor is shutting down",
                ),
                true,
            );
        }
    };

    loop {
        match task.recv_timeout(Duration::from_millis(5)) {
            Ok(response) => return (response, false),
            Err(TaskError::Timeout) => {}
            other => return map_task_result(other),
        }

        if force.load(Ordering::Acquire) {
            context.cancel();
            return (
                response::error_response(
                    StatusCode::ServiceUnavailable,
                    "Service Unavailable",
                    "server is shutting down",
                ),
                true,
            );
        }

        if context.is_cancelled() {
            // A handler may cancel and complete in the same poll window. Prefer
            // the completed response over discarding it as a cancellation.
            if let Some(result) = task.try_recv() {
                return map_task_result(result);
            }
            return (
                response::error_response(
                    StatusCode::ServiceUnavailable,
                    "Service Unavailable",
                    "request cancelled",
                ),
                true,
            );
        }

        if Instant::now() >= context.deadline() {
            context.cancel();
            return (
                response::error_response(
                    StatusCode::Custom(504),
                    "Gateway Timeout",
                    "request deadline exceeded",
                ),
                true,
            );
        }
    }
}

fn dispatch_sync(router: &Router, request: Request) -> Response {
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
