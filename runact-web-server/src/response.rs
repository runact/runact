//! Response wire encoding for the M0 server.
//!
//! `runact_web::Response::encode` does not add `Content-Length` and writes
//! headers verbatim. This module owns framing and validates outgoing header
//! names/values to prevent response splitting.

use runact_web::headers::Headers;
use runact_web::request::Method;
use runact_web::response::{Response, StatusCode};
use std::io::{self, Write};
use std::net::TcpStream;

pub(crate) fn write_response(
    stream: &mut TcpStream,
    response: &Response,
    request_method: Method,
    keep_alive: bool,
) -> io::Result<()> {
    let status = response.status;
    let status_code = status.as_u16();
    let reason = if response.reason.is_empty() {
        status.reason()
    } else {
        response.reason.as_str()
    };
    let reason = if reason.is_empty() { "Unknown" } else { reason };
    if reason
        .bytes()
        .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "response reason contains a control character",
        ));
    }

    let body_forbidden = matches!(status, StatusCode::NoContent | StatusCode::NotModified)
        || request_method == Method::Head;

    let mut headers = response.headers.clone();
    headers.remove("content-length");
    headers.remove("connection");
    headers.remove("transfer-encoding");

    if !matches!(status, StatusCode::NoContent | StatusCode::NotModified) {
        headers.insert("content-length", &response.body.len().to_string());
    }
    headers.insert(
        "connection",
        if keep_alive { "keep-alive" } else { "close" },
    );

    let mut head = format!("HTTP/1.1 {status_code} {reason}\r\n");
    for (name, value) in headers.iter() {
        if !is_valid_header_name(name) || !is_valid_header_value(value) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response contains an invalid header name or value",
            ));
        }
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");

    stream.write_all(head.as_bytes())?;
    if !body_forbidden {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

pub(crate) fn error_response(status: StatusCode, reason: &str, message: &str) -> Response {
    let mut headers = Headers::new();
    headers.insert("Content-Type", "text/plain; charset=utf-8");
    Response {
        status,
        reason: reason.to_string(),
        version: "HTTP/1.1".to_string(),
        headers,
        body: message.as_bytes().to_vec(),
    }
}

pub(crate) fn write_error(
    stream: &mut TcpStream,
    status: StatusCode,
    reason: &str,
    message: &str,
) -> io::Result<()> {
    write_response(
        stream,
        &error_response(status, reason, message),
        Method::Get,
        false,
    )
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_valid_header_value(value: &str) -> bool {
    !value
        .bytes()
        .any(|byte| byte == b'\r' || byte == b'\n' || byte == 0)
}
