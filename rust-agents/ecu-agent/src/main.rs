use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
#[allow(unused_imports)]
use std::io::Read;
use std::process::Command;
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Response, Server};

#[derive(Deserialize)]
struct DeployRequest {
    workload: String,
    version: i64,
    image_uri: String,
}

struct EcuConfig {
    ecu_name: String,
    zone_name: String,
    sock: String,
    bind_addr: String,
    netns_path: String,
}

fn run_ctr(sock: &str, args: &[&str]) -> (bool, String, String) {
    let mut full_args = vec!["--address", sock];
    full_args.extend_from_slice(args);
    match Command::new("ctr").args(&full_args).output() {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        ),
        Err(e) => (false, String::new(), e.to_string()),
    }
}

fn get_app_health(ecu_name: &str, zone_name: &str) -> Value {
    match ureq::get("http://127.0.0.1:8080/health")
        .timeout(Duration::from_secs(2))
        .call()
    {
        Ok(resp) => match resp.into_string() {
            Ok(body) => serde_json::from_str(&body).unwrap_or_else(|_| {
                json!({"ecu": ecu_name, "zone": zone_name, "status": "UNHEALTHY", "error": "invalid json"})
            }),
            Err(e) => json!({"ecu": ecu_name, "zone": zone_name, "status": "UNHEALTHY", "error": e.to_string()}),
        },
        Err(e) => json!({"ecu": ecu_name, "zone": zone_name, "status": "UNHEALTHY", "error": e.to_string()}),
    }
}

fn deploy_workload(cfg: &EcuConfig, req: &DeployRequest, is_rollback: bool) -> Result<Value, String> {
    let action = if is_rollback { "ROLLBACK" } else { "DEPLOY" };
    println!(
        "[{}:{}-agent] [{}] {} -> v{} ({})",
        cfg.zone_name, cfg.ecu_name, action, req.workload, req.version, req.image_uri
    );

    let (ok, imgs_out, imgs_err) = run_ctr(&cfg.sock, &["images", "ls", "-q"]);
    if !ok {
        return Err(format!("Failed to list images in {}: {}", cfg.sock, imgs_err));
    }
    if !imgs_out.lines().any(|line| line.trim() == req.image_uri) {
        return Err(format!("Image {} not staged in {}", req.image_uri, cfg.sock));
    }

    let _ = run_ctr(&cfg.sock, &["tasks", "kill", "-s", "SIGKILL", &req.workload]);
    thread::sleep(Duration::from_millis(300));
    let _ = run_ctr(&cfg.sock, &["tasks", "rm", "-f", &req.workload]);
    let _ = run_ctr(&cfg.sock, &["containers", "rm", &req.workload]);

    let env_ecu = format!("ECU_NAME={}", cfg.ecu_name);
    let env_zone = format!("ZONE={}", cfg.zone_name);
    let ns_arg = format!("network:{}", cfg.netns_path);
    let (run_ok, _, run_err) = run_ctr(
        &cfg.sock,
        &[
            "run", "-d",
            "--env", &env_ecu,
            "--env", &env_zone,
            "--with-ns", &ns_arg,
            &req.image_uri, &req.workload,
        ],
    );
    if !run_ok {
        return Err(format!("ctr run failed: {}", run_err.trim()));
    }

    let mut consecutive_ok = 0;
    for attempt in 1..=20 {
        thread::sleep(Duration::from_millis(500));
        let (_, tasks_out, _) = run_ctr(&cfg.sock, &["tasks", "ls"]);
        if tasks_out.contains("STOPPED") || (!tasks_out.contains("RUNNING") && attempt >= 4) {
            return Err(format!("Task crashed/STOPPED on check #{}: {}", attempt, tasks_out.trim()));
        }
        let health = get_app_health(&cfg.ecu_name, &cfg.zone_name);
        let status_ok = health.get("status").and_then(|v| v.as_str()) == Some("healthy");
        let ver_ok = health.get("version").and_then(|v| v.as_i64()) == Some(req.version);
        if status_ok && ver_ok {
            consecutive_ok += 1;
            if consecutive_ok >= 2 {
                println!("[{}:{}-agent] [{}] SUCCESS: {}", cfg.zone_name, cfg.ecu_name, action, health);
                return Ok(health);
            }
        } else {
            consecutive_ok = 0;
            if attempt == 20 {
                return Err(format!("Health check timed out: {}", health));
            }
        }
    }

    Err("Health verification timed out".to_string())
}

fn json_response(code: u16, body: Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    Response::from_string(body.to_string())
        .with_status_code(code)
        .with_header(header)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 5 {
        eprintln!("Usage: ecu-agent <ecu_name> <containerd_sock> <bind_ip:port> <netns_path> [zone_name]");
        std::process::exit(1);
    }

    let cfg = EcuConfig {
        ecu_name: args[1].clone(),
        sock: args[2].clone(),
        bind_addr: args[3].clone(),
        netns_path: args[4].clone(),
        zone_name: if args.len() >= 6 { args[5].clone() } else { "zone0".to_string() },
    };

    let server = Server::http(&cfg.bind_addr).expect("Failed to bind ECU Agent HTTP server");
    println!(
        "[{}:{}-agent] Rust ECU Agent listening on {} (socket={})",
        cfg.zone_name, cfg.ecu_name, cfg.bind_addr, cfg.sock
    );

    for mut request in server.incoming_requests() {
        let resp = match (request.method(), request.url()) {
            (&Method::Get, "/status") => {
                let health = get_app_health(&cfg.ecu_name, &cfg.zone_name);
                json_response(
                    200,
                    json!({
                        "ecu": cfg.ecu_name,
                        "zone": cfg.zone_name,
                        "health": health
                    }),
                )
            }
            (&Method::Post, "/deploy") | (&Method::Post, "/rollback") => {
                let is_rollback = request.url() == "/rollback";
                let mut body = String::new();
                if request.as_reader().read_to_string(&mut body).is_err() {
                    json_response(400, json!({"error": "failed to read body"}))
                } else {
                    match serde_json::from_str::<DeployRequest>(&body) {
                        Ok(dep_req) => match deploy_workload(&cfg, &dep_req, is_rollback) {
                            Ok(health) => json_response(
                                200,
                                json!({"status": if is_rollback { "ROLLED_BACK" } else { "DEPLOYED" }, "health": health}),
                            ),
                            Err(err) => {
                                eprintln!("[{}:{}-agent] FAILED: {}", cfg.zone_name, cfg.ecu_name, err);
                                json_response(500, json!({"status": "FAILED", "error": err}))
                            }
                        },
                        Err(e) => json_response(400, json!({"error": format!("invalid json: {}", e)})),
                    }
                }
            }
            _ => json_response(404, json!({"error": "not found"})),
        };
        let _ = request.respond(resp);
    }
}
