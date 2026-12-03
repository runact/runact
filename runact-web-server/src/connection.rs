//! One connection, one request (M0).

use crate::config::ServerConfig;
use crate::request::{self, ReadError};
use crate::response;
use runact_web::request::Method;
use runact_web::response::StatusCode;
use runact_web::router::Router;
use std::io;
use std::net::TcpStream;
use std::sync::Arc;

pub(crate) fn serve(
    mut stream: TcpStream,
    router: Arc<Router>,
    config: ServerConfig,
) -> io::Result<()> {
    stream.set_read_timeout(Some(config.read_timeout))?;
    stream.set_write_timeout(Some(config.write_timeout))?;
    let _ = stream.set_nodelay(true);

    match request::read_request(&mut stream, &config) {
        Ok(Some(mut request)) => {
            let method = request.method;
            // HEAD is routed as GET and the body is suppressed when writing.
            if method == Method::Head {
                request.method = Method::Get;
            }
            let response = router.handle(request);
            response::write_response(&mut stream, &response, method)
        }
        Ok(None) => Ok(()),
        Err(ReadError::Http {
            status,
            reason,
            message,
        }) => response::write_error(&mut stream, status, reason, message),
        Err(ReadError::Io(error))
            if error.kind() == io::ErrorKind::WouldBlock
                || error.kind() == io::ErrorKind::TimedOut =>
        {
            let _ = response::write_error(
                &mut stream,
                StatusCode::Custom(408),
                "Request Timeout",
                "request read timed out",
            );
            Ok(())
        }
        Err(ReadError::Io(error)) => Err(error),
    }
}
