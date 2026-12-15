use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use p256::pkcs8::DecodePublicKey;
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufReader;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const VIN: &str = "VIN-SIL-VEHICLE-001";
const CLOUD_URL: &str = "https://192.168.50.1:8443";
const CA_CERT: &str = "/etc/ota/certs/ca.crt";
const CLIENT_CERT: &str = "/etc/ota/certs/vehicle.crt";
const CLIENT_KEY: &str = "/etc/ota/certs/vehicle.key";
const PUB_KEY: &str = "/etc/ota/certs/ota-sign.pub";
const STATE_FILE: &str = "/data/ota-vehicle/installed_state.json";
const ANK_MANIFEST: &str = "/data/ota-vehicle/vehicle-state.yaml";
const STAGING_DIR: &str = "/data/ota-vehicle/staging";
const HOSTS_DIR: &str = "/etc/containerd/certs.d";

#[derive(Deserialize)]
struct CampaignPackage {
    manifest_b64: String,
    signature_b64: String,
}

#[derive(Deserialize, Serialize, Clone)]
struct TargetSpec {
    ecu: String,
    workload: String,
    version: i64,
    image_uri: String,
}

#[derive(Deserialize, Serialize)]
struct Manifest {
    vehicle_id: String,
    campaign_id: String,
    expires_at: String,
    targets: Vec<TargetSpec>,
}

#[derive(Deserialize, Serialize, Clone)]
struct EcuInstalled {
    workload: String,
    version: i64,
    image_uri: String,
}

fn ecu_endpoint(ecu: &str) -> &'static str {
    match ecu {
        "ecu1" => "http://10.10.0.11:9000",
        "ecu2" => "http://10.10.0.12:9000",
        _ => "",
    }
}

fn ecu_sock(ecu: &str) -> String {
    format!("/run/containerd-{}/containerd.sock", ecu)
}

fn build_mtls_agent() -> Result<ureq::Agent, Box<dyn std::error::Error>> {
    let mut ca_reader = BufReader::new(File::open(CA_CERT)?);
    let mut root_store = RootCertStore::empty();
    for cert in rustls_pemfile::certs(&mut ca_reader) {
        root_store.add(cert?)?;
    }

    let mut cert_reader = BufReader::new(File::open(CLIENT_CERT)?);
    let client_certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut cert_reader).collect::<Result<_, _>>()?;

    let mut key_reader = BufReader::new(File::open(CLIENT_KEY)?);
    let client_key: PrivateKeyDer<'static> =
        rustls_pemfile::private_key(&mut key_reader)?.ok_or("No private key found")?;

    let tls_config = rustls::ClientConfig::builder()
        .with_root_certificates(root_store)
        .with_client_auth_cert(client_certs, client_key)?;

    Ok(ureq::AgentBuilder::new()
        .tls_config(Arc::new(tls_config))
        .timeout(Duration::from_secs(10))
        .build())
}

fn load_installed_state() -> HashMap<String, EcuInstalled> {
    if let Ok(s) = fs::read_to_string(STATE_FILE) {
        if let Ok(map) = serde_json::from_str(&s) {
            return map;
        }
    }
    let mut map = HashMap::new();
    map.insert(
        "ecu1".to_string(),
        EcuInstalled {
            workload: "ecu1-app".to_string(),
            version: 1,
            image_uri: "192.168.50.1:5000/ecu1-app:v1".to_string(),
        },
    );
    map.insert(
        "ecu2".to_string(),
        EcuInstalled {
            workload: "ecu2-app".to_string(),
            version: 1,
            image_uri: "192.168.50.1:5000/ecu2-app:v1".to_string(),
        },
    );
    save_installed_state(&map);
    map
}

fn save_installed_state(state: &HashMap<String, EcuInstalled>) {
    let _ = fs::write(STATE_FILE, serde_json::to_string_pretty(state).unwrap());
}

fn sync_ankaios_state(state: &HashMap<String, EcuInstalled>) -> Result<(), String> {
    let mut yaml = String::from("apiVersion: v1\nworkloads:\n");
    let mut keys: Vec<&String> = state.keys().collect();
    keys.sort();
    for ecu in keys {
        let info = &state[ecu];
        yaml.push_str(&format!(
            "  {}:\n    agent: {}-agent\n    restartPolicy: ALWAYS\n    runtime: containerd\n    runtimeConfig: |\n      image: {}\n      version: {}\n",
            info.workload, ecu, info.image_uri, info.version
        ));
    }
    fs::write(ANK_MANIFEST, &yaml).map_err(|e| e.to_string())?;
    let out = Command::new("ank")
        .args(["--insecure", "--no-wait", "apply", ANK_MANIFEST])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).to_string());
    }
    println!("[MASTER-AGENT] Ankaios desiredState updated via `ank apply`");
    Ok(())
}

fn collect_ecu_inventory() -> Result<Value, String> {
    let mut inv = serde_json::Map::new();
    for ecu in ["ecu1", "ecu2"] {
        let url = format!("{}/status", ecu_endpoint(ecu));
        let resp = ureq::get(&url)
            .timeout(Duration::from_secs(3))
            .call()
            .map_err(|e| format!("{} unreachable: {}", ecu, e))?;
        let body = resp.into_string().map_err(|e| e.to_string())?;
        let parsed: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        inv.insert(ecu.to_string(), parsed["health"].clone());
    }
    Ok(Value::Object(inv))
}

fn register_with_cloud(agent: &ureq::Agent) -> Result<(), String> {
    let inv = collect_ecu_inventory()?;
    let resp = agent
        .post(&format!("{}/api/v1/vehicles/register", CLOUD_URL))
        .set("Content-Type", "application/json")
        .send_string(&json!({ "ecus": inv }).to_string())
        .map_err(|e| e.to_string())?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    println!("[MASTER-AGENT] Cloud registration response: {}", body);
    Ok(())
}

fn send_cloud_report(agent: &ureq::Agent, campaign_id: &str, status: &str, reason: &str) {
    let ecus = collect_ecu_inventory().unwrap_or_else(|e| json!({"error": e}));
    let report = json!({
        "vehicle_id": VIN,
        "campaign_id": campaign_id,
        "status": status,
        "reason": reason,
        "ecu_states": ecus
    });
    match agent
        .post(&format!("{}/api/v1/reports", CLOUD_URL))
        .set("Content-Type", "application/json")
        .send_string(&report.to_string())
    {
        Ok(r) => println!(
            "[MASTER-AGENT] Cloud report sent ({}): {}",
            status,
            r.into_string().unwrap_or_default()
        ),
        Err(e) => eprintln!("[MASTER-AGENT] Failed to send cloud report: {}", e),
    }
}

fn verify_campaign(pkg: &CampaignPackage, installed: &HashMap<String, EcuInstalled>) -> Result<Manifest, String> {
    let manifest_bytes = STANDARD.decode(&pkg.manifest_b64).map_err(|e| e.to_string())?;
    let sig_bytes = STANDARD.decode(&pkg.signature_b64).map_err(|e| e.to_string())?;

    // Gate 1: Pure-Rust ECDSA P-256 SHA256 Signature Verification
    let pub_pem = fs::read_to_string(PUB_KEY).map_err(|e| e.to_string())?;
    let vk = VerifyingKey::from_public_key_pem(&pub_pem).map_err(|e| e.to_string())?;
    let sig = Signature::from_der(&sig_bytes).map_err(|e| format!("Invalid DER signature: {}", e))?;
    vk.verify(&manifest_bytes, &sig)
        .map_err(|_| "Signature verification FAILED".to_string())?;

    let manifest: Manifest = serde_json::from_slice(&manifest_bytes).map_err(|e| e.to_string())?;

    // Gate 2: VIN check
    if manifest.vehicle_id != VIN {
        return Err(format!("VIN mismatch: expected {}, got {}", VIN, manifest.vehicle_id));
    }

    // Gate 3: Anti-replay expiry check
    let exp = DateTime::parse_from_rfc3339(&manifest.expires_at).map_err(|e| e.to_string())?;
    if exp.with_timezone(&Utc) <= Utc::now() {
        return Err(format!("Manifest EXPIRED at {}", manifest.expires_at));
    }

    // Gate 4: Anti-rollback version check
    for t in &manifest.targets {
        let cur_ver = installed.get(&t.ecu).map(|i| i.version).unwrap_or(0);
        if t.version <= cur_ver {
            return Err(format!(
                "Anti-rollback check FAILED for {}: target v{} <= installed v{}",
                t.ecu, t.version, cur_ver
            ));
        }
    }

    let _ = fs::create_dir_all(STAGING_DIR);
    let _ = fs::write(
        format!("{}/verified_plan.json", STAGING_DIR),
        serde_json::to_string_pretty(&manifest).unwrap(),
    );
    println!("[SECURITY GATE PASSED] Campaign '{}' verified in Rust!", manifest.campaign_id);
    Ok(manifest)
}

fn pull_image_into_ecu(ecu: &str, image_uri: &str) -> Result<(), String> {
    println!("[MASTER-AGENT] Staging {} into {} containerd over TLS...", image_uri, ecu);
    let sock = ecu_sock(ecu);
    let out = Command::new("ctr")
        .args(["--address", &sock, "image", "pull", "--hosts-dir", HOSTS_DIR, image_uri])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("ctr image pull failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

fn post_ecu_action(ecu: &str, action: &str, t: &TargetSpec) -> Result<(), String> {
    let url = format!("{}/{}", ecu_endpoint(ecu), action);
    let payload = json!({
        "workload": t.workload,
        "version": t.version,
        "image_uri": t.image_uri
    });
    match ureq::post(&url)
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(45))
        .send_string(&payload.to_string())
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(_, resp)) => Err(resp.into_string().unwrap_or_else(|_| "ECU error".into())),
        Err(e) => Err(e.to_string()),
    }
}

fn execute_campaign(agent: &ureq::Agent, manifest: &Manifest) {
    let mut state = load_installed_state();
    let prev_state = state.clone();

    for t in &manifest.targets {
        if ecu_endpoint(&t.ecu).is_empty() {
            send_cloud_report(agent, &manifest.campaign_id, "FAILED", &format!("Unknown ECU {}", t.ecu));
            return;
        }

        // Phase 3 Step A: Pull & verify immutable image over TLS into ECU containerd
        if let Err(e) = pull_image_into_ecu(&t.ecu, &t.image_uri) {
            eprintln!("[MASTER-AGENT] Staging failed: {}", e);
            send_cloud_report(agent, &manifest.campaign_id, "FAILED", &e);
            return;
        }

        // Phase 3 Step B: Update Ankaios desiredState
        state.insert(
            t.ecu.clone(),
            EcuInstalled {
                workload: t.workload.clone(),
                version: t.version,
                image_uri: t.image_uri.clone(),
            },
        );
        if let Err(e) = sync_ankaios_state(&state) {
            eprintln!("[MASTER-AGENT] Ankaios update error: {}", e);
        }

        // Phase 3 Step C & Phase 4 Health Check: Deploy via ECU Agent
        match post_ecu_action(&t.ecu, "deploy", t) {
            Ok(_) => {
                save_installed_state(&state);
                println!("[MASTER-AGENT] {} updated to v{} cleanly.", t.ecu, t.version);
            }
            Err(err) => {
                eprintln!("[ROLLBACK TRIGGERED] {} v{} failed health check: {}", t.ecu, t.version, err);
                // Phase 4: Revert Ankaios state & trigger ECU Agent rollback to cached previous version
                let _ = sync_ankaios_state(&prev_state);
                if let Some(prev) = prev_state.get(&t.ecu) {
                    let rb_target = TargetSpec {
                        ecu: t.ecu.clone(),
                        workload: prev.workload.clone(),
                        version: prev.version,
                        image_uri: prev.image_uri.clone(),
                    };
                    if let Err(rb_err) = post_ecu_action(&t.ecu, "rollback", &rb_target) {
                        eprintln!("[CRITICAL] Rollback failed: {}", rb_err);
                        send_cloud_report(agent, &manifest.campaign_id, "ROLLBACK_FAILED", &rb_err);
                        return;
                    }
                }
                send_cloud_report(agent, &manifest.campaign_id, "ROLLED_BACK", &err);
                return;
            }
        }
    }

    send_cloud_report(agent, &manifest.campaign_id, "SUCCESS", "All targets healthy");
}

fn main() {
    let agent = build_mtls_agent().expect("Failed to initialize mTLS client");

    loop {
        match register_with_cloud(&agent) {
            Ok(_) => break,
            Err(e) => {
                eprintln!("[MASTER-AGENT] Waiting to register: {}", e);
                thread::sleep(Duration::from_secs(3));
            }
        }
    }

    println!("[MASTER-AGENT] Rust Master Agent polling cloud for OTA campaigns...");
    let mut last_token: Option<String> = None;

    loop {
        match agent.get(&format!("{}/api/v1/campaigns/{}", CLOUD_URL, VIN)).call() {
            Ok(resp) => {
                if resp.status() == 200 {
                    if let Ok(body) = resp.into_string() {
                        if let Ok(pkg) = serde_json::from_str::<CampaignPackage>(&body) {
                            let token = format!("{}{}", pkg.manifest_b64, pkg.signature_b64);
                            if last_token.as_ref() != Some(&token) {
                                last_token = Some(token);
                                println!("[MASTER-AGENT] New OTA campaign received. Verifying...");
                                let installed = load_installed_state();
                                match verify_campaign(&pkg, &installed) {
                                    Ok(manifest) => execute_campaign(&agent, &manifest),
                                    Err(e) => eprintln!("[SECURITY ALERT] Campaign REJECTED: {}", e),
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => eprintln!("[MASTER-AGENT] Poll error: {}", e),
        }
        thread::sleep(Duration::from_secs(5));
    }
}
