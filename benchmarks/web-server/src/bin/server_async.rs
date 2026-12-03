use runact::{Runtime, RuntimeConfig};
use runact_web::request::Request;
use runact_web::response::Response;
use runact_web_server::{RequestContext, Server, ServerConfig};

fn main() {
    let addr = runact_web_server_bench::addr_from_args();
    let runtime = Runtime::with_config(RuntimeConfig {
        async_workers: 4,
        ..RuntimeConfig::default()
    })
    .expect("runtime");
    let handle = runtime.handle();

    let server = Server::new_async(
        |request: Request, _context: RequestContext| async move {
            match request.path.as_str() {
                "/" => runact_web_server_bench::text_response("Hello, World!"),
                "/json" => runact_web_server_bench::json_response(
                    r#"{"message":"Hello, World!"}"#.to_string(),
                ),
                path if path.starts_with("/users/") => {
                    let id = path.trim_start_matches("/users/");
                    runact_web_server_bench::json_response(format!(r#"{{"id":"{id}"}}"#))
                }
                _ => Response {
                    status: runact_web::response::StatusCode::NotFound,
                    reason: "Not Found".to_string(),
                    version: "HTTP/1.1".to_string(),
                    headers: Default::default(),
                    body: Vec::new(),
                },
            }
        },
        handle,
    )
    .with_config(ServerConfig { max_requests_per_connection: 0, ..ServerConfig::default() });

    let bound = server.bind(&addr).expect("bind");
    eprintln!("async server on {addr}");
    // The runtime must outlive the server.
    let _runtime = runtime;
    bound.serve().expect("serve");
}
