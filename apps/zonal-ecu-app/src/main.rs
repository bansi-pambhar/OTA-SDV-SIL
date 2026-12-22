use serde_json::json;
use std::env;
use std::process;
use tiny_http::{Header, Response, Server};

fn main() {
    let ecu = env::var("ECU_NAME").unwrap_or_else(|_| "unknown".into());
    let zone = env::var("ZONE").unwrap_or_else(|_| "zone0".into());
    let ver: i64 = env::var("APP_VERSION").unwrap_or_else(|_| "1".into()).parse().unwrap_or(1);
    let fault = env::var("FAULT_MODE").unwrap_or_else(|_| "ok".into());

    if fault == "crash" {
        eprintln!("[{}:{}] FATAL: Simulated v{} firmware crash!", zone, ecu, ver);
        process::exit(1);
    }

    let server = Server::http("0.0.0.0:8080").expect("Failed to bind :8080");
    println!("[{}:{}] Zonal ECU App v{} healthy on :8080", zone, ecu, ver);

    for req in server.incoming_requests() {
        let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
        let resp = if req.url() == "/health" {
            Response::from_string(
                json!({
                    "ecu": ecu,
                    "zone": zone,
                    "version": ver,
                    "status": "healthy"
                })
                .to_string(),
            )
            .with_status_code(200)
            .with_header(header)
        } else {
            Response::from_string(r#"{"error":"not found"}"#)
                .with_status_code(404)
                .with_header(header)
        };
        let _ = req.respond(resp);
    }
}
