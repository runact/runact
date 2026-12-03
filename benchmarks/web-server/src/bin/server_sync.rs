use runact_web::request::{Method, Request};
use runact_web::response::Response;
use runact_web::router::Router;
use runact_web_server::{Server, ServerConfig};

fn main() {
    let addr = runact_web_server_bench::addr_from_args();
    let mut router = Router::new();
    router.route(Method::Get, "/", |_| {
        runact_web_server_bench::text_response("Hello, World!")
    });
    router.route(Method::Get, "/json", |_| {
        runact_web_server_bench::json_response(r#"{"message":"Hello, World!"}"#.to_string())
    });
    router.route(Method::Get, "/users/:id", |request: Request| -> Response {
        let id = request.param("id").unwrap_or("0");
        runact_web_server_bench::json_response(format!(r#"{{"id":"{id}"}}"#))
    });

    let server = Server::new(router)
        .with_config(ServerConfig { max_requests_per_connection: 0, ..ServerConfig::default() })
        .bind(&addr)
        .expect("bind");
    eprintln!("sync server on {addr}");
    server.serve().expect("serve");
}
