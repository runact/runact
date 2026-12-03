//! Request framing for the server.
//!
//! This is deliberately strict: no chunked encoding, no obs-fold, no duplicate
//! `Content-Length`, and hard size limits. Keep-alive is not implemented yet.

use crate::config::ServerConfig;
use runact_web::headers::Headers;
use runact_web::request::{Method, Request};
use runact_web::response::StatusCode;
use std::io::{self, Read, Write};
use std::net::TcpStream;

type HeadAndRest = (Vec<u8>, Vec<u8>);

pub(crate) enum ReadError {
    Io(io::Error),
    Http {
        status: StatusCode,
        reason: &'static str,
        message: &'static str,
    },
}

fn http(status: StatusCode, reason: &'static str, message: &'static str) -> ReadError {
    ReadError::Http {
        status,
        reason,
        message,
    }
}

/// One parsed request plus whether the client sent bytes beyond it.
pub(crate) struct ReadOutcome {
    pub(crate) request: Request,
    /// Bytes for a following request were already buffered. M1 does not
    /// pipeline; the caller must close after responding.
    pub(crate) pipelined: bool,
}

/// Read exactly one request. `Ok(None)` means the peer closed before sending
/// anything.
pub(crate) fn read_request(
    stream: &mut TcpStream,
    config: &ServerConfig,
) -> Result<Option<ReadOutcome>, ReadError> {
    let Some((head, leftover)) = read_head(stream, config.max_header_bytes)? else {
        return Ok(None);
    };

    let parsed = parse_head(&head, config)?;
    let mut body = Vec::new();
    let pipelined = leftover.len() > parsed.content_length;

    if parsed.expect_continue {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(ReadError::Io)?;
    }

    if parsed.content_length > 0 {
        let from_leftover = leftover.len().min(parsed.content_length);
        body.extend_from_slice(&leftover[..from_leftover]);
        let mut remaining = parsed.content_length - from_leftover;
        let mut buf = [0u8; 8192];
        while remaining > 0 {
            let want = remaining.min(buf.len());
            let read = stream.read(&mut buf[..want]).map_err(ReadError::Io)?;
            if read == 0 {
                return Err(http(
                    StatusCode::BadRequest,
                    "Bad Request",
                    "request body ended early",
                ));
            }
            body.extend_from_slice(&buf[..read]);
            remaining -= read;
        }
    }

    Ok(Some(ReadOutcome {
        request: Request::new(parsed.method, &parsed.target, &parsed.version)
            .with_headers(parsed.headers)
            .with_body(body),
        pipelined,
    }))
}

struct ParsedHead {
    method: Method,
    target: String,
    version: String,
    headers: Headers,
    content_length: usize,
    expect_continue: bool,
}

fn read_head(
    stream: &mut TcpStream,
    max_header_bytes: usize,
) -> Result<Option<HeadAndRest>, ReadError> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];

    loop {
        if buffer.len() > max_header_bytes {
            return Err(http(
                StatusCode::Custom(431),
                "Request Header Fields Too Large",
                "request headers exceed the configured limit",
            ));
        }

        let read = stream.read(&mut chunk).map_err(ReadError::Io)?;
        if read == 0 {
            if buffer.is_empty() {
                return Ok(None);
            }
            return Err(http(
                StatusCode::BadRequest,
                "Bad Request",
                "connection closed during request headers",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);

        if let Some(position) = find_subslice(&buffer, b"\r\n\r\n") {
            if position > max_header_bytes {
                return Err(http(
                    StatusCode::Custom(431),
                    "Request Header Fields Too Large",
                    "request headers exceed the configured limit",
                ));
            }
            let head = buffer[..position].to_vec();
            let rest = buffer[position + 4..].to_vec();
            return Ok(Some((head, rest)));
        }
    }
}

fn parse_head(head: &[u8], config: &ServerConfig) -> Result<ParsedHead, ReadError> {
    let text = std::str::from_utf8(head).map_err(|_| {
        http(
            StatusCode::BadRequest,
            "Bad Request",
            "request headers are not valid UTF-8",
        )
    })?;

    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    if request_line.is_empty() {
        return Err(http(
            StatusCode::BadRequest,
            "Bad Request",
            "missing request line",
        ));
    }

    let mut parts = request_line.split(' ');
    let method_text = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let version = parts.next().unwrap_or_default();
    if target.is_empty() || version.is_empty() || parts.next().is_some() {
        return Err(http(
            StatusCode::BadRequest,
            "Bad Request",
            "malformed request line",
        ));
    }
    if !target.starts_with('/') {
        return Err(http(
            StatusCode::BadRequest,
            "Bad Request",
            "only origin-form request targets are supported",
        ));
    }
    let method: Method = method_text.parse().map_err(|_| {
        http(
            StatusCode::BadRequest,
            "Bad Request",
            "unsupported HTTP method",
        )
    })?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(http(
            StatusCode::Custom(505),
            "HTTP Version Not Supported",
            "only HTTP/1.0 and HTTP/1.1 are supported",
        ));
    }

    let mut headers = Headers::new();
    let mut header_count = 0usize;
    let mut content_length = None;
    let mut expect_continue = false;

    for line in lines {
        if line.is_empty() {
            continue;
        }
        header_count += 1;
        if header_count > config.max_headers {
            return Err(http(
                StatusCode::Custom(431),
                "Request Header Fields Too Large",
                "too many request headers",
            ));
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err(http(
                StatusCode::BadRequest,
                "Bad Request",
                "obsolete header folding is not supported",
            ));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(http(
                StatusCode::BadRequest,
                "Bad Request",
                "malformed header line",
            ));
        };
        let name = name.trim();
        let value = value.trim();
        if !is_valid_header_name(name) || !is_valid_header_value(value) {
            return Err(http(
                StatusCode::BadRequest,
                "Bad Request",
                "invalid header name or value",
            ));
        }

        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(http(
                StatusCode::BadRequest,
                "Bad Request",
                "Transfer-Encoding is not supported yet",
            ));
        }
        if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return Err(http(
                    StatusCode::BadRequest,
                    "Bad Request",
                    "duplicate Content-Length",
                ));
            }
            let parsed = value.parse::<usize>().map_err(|_| {
                http(
                    StatusCode::BadRequest,
                    "Bad Request",
                    "invalid Content-Length",
                )
            })?;
            if parsed > config.max_body_bytes {
                return Err(http(
                    StatusCode::Custom(413),
                    "Payload Too Large",
                    "request body exceeds the configured limit",
                ));
            }
            content_length = Some(parsed);
        }
        if name.eq_ignore_ascii_case("expect") {
            if value.eq_ignore_ascii_case("100-continue") {
                expect_continue = true;
            } else {
                return Err(http(
                    StatusCode::Custom(417),
                    "Expectation Failed",
                    "unsupported Expect header",
                ));
            }
        }

        if name.eq_ignore_ascii_case("connection") {
            if let Some(previous) = headers.get("connection") {
                headers.insert("connection", &format!("{previous}, {value}"));
                continue;
            }
        }
        headers.insert(name, value);
    }

    if version == "HTTP/1.1" && headers.get("host").map(str::is_empty).unwrap_or(true) {
        return Err(http(
            StatusCode::BadRequest,
            "Bad Request",
            "HTTP/1.1 requires a Host header",
        ));
    }

    Ok(ParsedHead {
        method,
        target: target.to_string(),
        version: version.to_string(),
        headers,
        content_length: content_length.unwrap_or(0),
        expect_continue,
    })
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

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
