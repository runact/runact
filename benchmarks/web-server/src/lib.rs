use runact_web::headers::Headers;
use runact_web::response::{Response, StatusCode};

pub fn text_response(body: &'static str) -> Response {
    Response {
        status: StatusCode::OK,
        reason: "OK".to_string(),
        version: "HTTP/1.1".to_string(),
        headers: Headers::new(),
        body: body.as_bytes().to_vec(),
    }
}

pub fn json_response(body: String) -> Response {
    let mut headers = Headers::new();
    headers.insert("Content-Type", "application/json");
    Response {
        status: StatusCode::OK,
        reason: "OK".to_string(),
        version: "HTTP/1.1".to_string(),
        headers,
        body: body.into_bytes(),
    }
}

pub fn json_for_path(path: &str) -> Option<String> {
    if path == "/json" {
        Some(r#"{"message":"Hello, World!"}"#.to_string())
    } else if let Some(id) = path.strip_prefix("/users/") {
        Some(format!(r#"{{"id":"{id}"}}"#))
    } else {
        None
    }
}

pub fn addr_from_args() -> String {
    std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:18080".to_string())
}
