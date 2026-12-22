use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, Utc};
use p256::ecdsa::{
    signature::{Signer, Verifier},
    Signature, SigningKey, VerifyingKey,
};
use p256::pkcs8::DecodePublicKey;
use p256::SecretKey;
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::BufReader;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const VIN: &str = "VIN-SIL-VEHICLE-001";
const CLOUD_URL: &str = "https://192.168.50.1:8443";
const CA_CERT: &str = "/etc/ota/certs/ca.crt";
const CLIENT_CERT: &str = "/etc/ota/certs/vehicle.crt";
const CLIENT_KEY: &str = "/etc/ota/certs/vehicle.key";
const PUB_KEY: &str = "/etc/ota/certs/ota-sign.pub";
const TOPOLOGY_FILE: &str = "/data/ota-vehicle/zonal_topology.json";
const SIGNALS_FILE: &str = "/data/ota-vehicle/vehicle_signals.json";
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
    #[serde(default)]
    zone_atomic: bool,
    targets: Vec<TargetSpec>,
}

#[derive(Deserialize, Clone)]
struct EcuTopology {
    zone: String,
    ip: String,
    safety_critical: bool,
}

#[derive(Deserialize)]
struct VehicleSignals {
    speed_kmh: f64,
    gear: String,
    battery_soc: i64,
    driver_consent: bool,
}

#[derive(Deserialize, Serialize, Clone)]
struct EcuInstalled {
    zone: String,
    workload: String,
    version: i64,
    image_uri: String,
}

fn load_topology() -> BTreeMap<String, EcuTopology> {
    let s = fs::read_to_string(TOPOLOGY_FILE).expect("Missing zonal_topology.json");
    serde_json::from_str(&s).expect("Invalid zonal_topology.json")
}

fn load_signals() -> VehicleSignals {
    if let Ok(s) = fs::read_to_string(SIGNALS_FILE) {
        if let Ok(sig) = serde_json::from_str(&s) {
            return sig;
        }
    }
    VehicleSignals {
        speed_kmh: 0.0,
        gear: "PARK".to_string(),
        battery_soc: 85,
        driver_consent: true,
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

fn load_installed_state(topo: &BTreeMap<String, EcuTopology>) -> BTreeMap<String, EcuInstalled> {
    if let Ok(s) = fs::read_to_string(STATE_FILE) {
        if let Ok(map) = serde_json::from_str(&s) {
            return map;
        }
    }
    let mut map = BTreeMap::new();
    for (ecu, info) in topo {
        map.insert(
            ecu.clone(),
            EcuInstalled {
                zone: info.zone.clone(),
                workload: format!("{}-app", ecu),
                version: 1,
                image_uri: "192.168.50.1:5000/zonal-ecu-app:v1".to_string(),
            },
        );
    }
    save_installed_state(&map);
    map
}

fn save_installed_state(state: &BTreeMap<String, EcuInstalled>) {
    let _ = fs::write(STATE_FILE, serde_json::to_string_pretty(state).unwrap());
}

fn sync_ankaios_state(state: &BTreeMap<String, EcuInstalled>) -> Result<(), String> {
    let mut yaml = String::from("apiVersion: v1\nworkloads:\n");
    for (ecu, info) in state {
        yaml.push_str(&format!(
            "  {}:\n    agent: {}-agent\n    restartPolicy: ALWAYS\n    runtime: containerd\n    runtimeConfig: |\n      zone: {}\n      image: {}\n      version: {}\n",
            info.workload, ecu, info.zone, info.image_uri, info.version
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
    println!("[MASTER-AGENT] Ankaios desiredState updated via `ank apply` ({} ECUs)", state.len());
    Ok(())
}

fn collect_ecu_inventory(topo: &BTreeMap<String, EcuTopology>) -> Result<Value, String> {
    let inv = Mutex::new(serde_json::Map::new());
    let first_err: Mutex<Option<String>> = Mutex::new(None);
    let inv_ref = &inv;
    let err_ref = &first_err;

    thread::scope(|s| {
        for (ecu, info) in topo {
            s.spawn(move || {
                let url = format!("http://{}:9000/status", info.ip);
                match ureq::get(&url).timeout(Duration::from_secs(3)).call() {
                    Ok(resp) => {
                        if let Ok(body) = resp.into_string() {
                            if let Ok(parsed) = serde_json::from_str::<Value>(&body) {
                                inv_ref.lock().unwrap().insert(ecu.clone(), parsed["health"].clone());
                                return;
                            }
                        }
                        *err_ref.lock().unwrap() = Some(format!("{} invalid status JSON", ecu));
                    }
                    Err(e) => {
                        *err_ref.lock().unwrap() = Some(format!("{} ({}) unreachable: {}", ecu, info.ip, e));
                    }
                }
            });
        }
    });

    if let Some(err) = first_err.into_inner().unwrap() {
        return Err(err);
    }
    Ok(Value::Object(inv.into_inner().unwrap()))
}

fn register_with_cloud(agent: &ureq::Agent, topo: &BTreeMap<String, EcuTopology>) -> Result<(), String> {
    let inv = collect_ecu_inventory(topo)?;
    let resp = agent
        .post(&format!("{}/api/v1/vehicles/register", CLOUD_URL))
        .set("Content-Type", "application/json")
        .send_string(&json!({ "ecus": inv }).to_string())
        .map_err(|e| e.to_string())?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    println!("[MASTER-AGENT] Cloud registration response: {}", body);
    Ok(())
}

fn sign_and_send_report(
    agent: &ureq::Agent,
    topo: &BTreeMap<String, EcuTopology>,
    campaign_id: &str,
    status: &str,
    reason: &str,
) {
    let ecus = collect_ecu_inventory(topo).unwrap_or_else(|e| json!({"error": e}));
    let report_bytes = serde_json::to_vec(&json!({
        "vehicle_id": VIN,
        "campaign_id": campaign_id,
        "status": status,
        "reason": reason,
        "ecu_states": ecus
    }))
    .unwrap();

    let key_pem = match fs::read_to_string(CLIENT_KEY) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("[MASTER-AGENT] Cannot read vehicle key for signing: {}", e);
            return;
        }
    };
    let sk = SecretKey::from_sec1_pem(&key_pem).expect("Invalid SEC1 EC private key");
    let signing_key = SigningKey::from(&sk);
    let sig: Signature = signing_key.sign(&report_bytes);
    let sig_der = sig.to_der();

    let payload = json!({
        "report_b64": STANDARD.encode(&report_bytes),
        "signature_b64": STANDARD.encode(sig_der.as_bytes()),
    });

    match agent
        .post(&format!("{}/api/v1/reports", CLOUD_URL))
        .set("Content-Type", "application/json")
        .send_string(&payload.to_string())
    {
        Ok(r) => println!(
            "[MASTER-AGENT] Signed cloud report sent ({}): {}",
            status,
            r.into_string().unwrap_or_default()
        ),
        Err(e) => eprintln!("[MASTER-AGENT] Failed to send signed cloud report: {}", e),
    }
}

fn verify_campaign(
    pkg: &CampaignPackage,
    installed: &BTreeMap<String, EcuInstalled>,
    topo: &BTreeMap<String, EcuTopology>,
) -> Result<Manifest, String> {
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

    // Gate 4: Target existence + Anti-rollback version check
    for t in &manifest.targets {
        if !topo.contains_key(&t.ecu) {
            return Err(format!("Unknown target ECU: {}", t.ecu));
        }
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
    println!(
        "[SECURITY GATE PASSED] Zonal campaign '{}' ({} targets, atomic={}) verified in Rust!",
        manifest.campaign_id,
        manifest.targets.len(),
        manifest.zone_atomic
    );
    Ok(manifest)
}

fn check_safety_preconditions(manifest: &Manifest, topo: &BTreeMap<String, EcuTopology>) -> Result<(), String> {
    let requires_safety = manifest
        .targets
        .iter()
        .any(|t| topo.get(&t.ecu).map(|e| e.safety_critical).unwrap_or(true));

    if !requires_safety {
        println!("[SAFETY GATE] Non-critical zone(s) only -> Safe to deploy.");
        return Ok(());
    }

    let sig = load_signals();
    if sig.speed_kmh > 0.0 || sig.gear != "PARK" || sig.battery_soc < 30 || !sig.driver_consent {
        return Err(format!(
            "Safety-critical zone update DEFERRED (speed={} km/h, gear={}, battery={}%, consent={})",
            sig.speed_kmh, sig.gear, sig.battery_soc, sig.driver_consent
        ));
    }
    println!(
        "[SAFETY GATE PASSED] Vehicle parked (speed=0, gear=PARK, battery={}%).",
        sig.battery_soc
    );
    Ok(())
}

fn pull_image_into_ecu(ecu: &str, image_uri: &str) -> Result<(), String> {
    let sock = ecu_sock(ecu);
    let out = Command::new("ctr")
        .args(["--address", &sock, "image", "pull", "--hosts-dir", HOSTS_DIR, image_uri])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("{}: ctr pull failed: {}", ecu, String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

fn post_ecu_action(ip: &str, action: &str, t: &TargetSpec) -> Result<(), String> {
    let url = format!("http://{}:9000/{}", ip, action);
    let payload = json!({
        "workload": t.workload,
        "version": t.version,
        "image_uri": t.image_uri
    });
    match ureq::post(&url)
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(30))
        .send_string(&payload.to_string())
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(_, resp)) => Err(resp.into_string().unwrap_or_else(|_| "ECU error".into())),
        Err(e) => Err(e.to_string()),
    }
}

fn execute_campaign(
    agent: &ureq::Agent,
    manifest: &Manifest,
    topo: &BTreeMap<String, EcuTopology>,
) {
    let prev_state = load_installed_state(topo);
    let mut new_state = prev_state.clone();

    // 1. Parallel TLS Staging into targeted ECUs' containerd instances
    println!("[MASTER-AGENT] Staging {} ECU image(s) over TLS in parallel...", manifest.targets.len());
    let stage_errs: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let stage_errs_ref = &stage_errs;
    thread::scope(|s| {
        for t in &manifest.targets {
            s.spawn(move || {
                if let Err(e) = pull_image_into_ecu(&t.ecu, &t.image_uri) {
                    stage_errs_ref.lock().unwrap().push(e);
                }
            });
        }
    });
    let errs = stage_errs.into_inner().unwrap();
    if !errs.is_empty() {
        let msg = errs.join("; ");
        eprintln!("[MASTER-AGENT] Staging failed: {}", msg);
        sign_and_send_report(agent, topo, &manifest.campaign_id, "FAILED", &msg);
        return;
    }

    // 2. Update Ankaios desiredState
    for t in &manifest.targets {
        let zone = topo[&t.ecu].zone.clone();
        new_state.insert(
            t.ecu.clone(),
            EcuInstalled {
                zone,
                workload: t.workload.clone(),
                version: t.version,
                image_uri: t.image_uri.clone(),
            },
        );
    }
    if let Err(e) = sync_ankaios_state(&new_state) {
        eprintln!("[MASTER-AGENT] Ankaios apply error: {}", e);
    }

    // 3. Parallel Deployment across targeted ECUs
    let deploy_results: Mutex<HashMap<String, Result<(), String>>> = Mutex::new(HashMap::new());
    let deploy_results_ref = &deploy_results;
    thread::scope(|s| {
        for t in &manifest.targets {
            let ip = &topo[&t.ecu].ip;
            s.spawn(move || {
                let res = post_ecu_action(ip, "deploy", t);
                deploy_results_ref.lock().unwrap().insert(t.ecu.clone(), res);
            });
        }
    });

    let results = deploy_results.into_inner().unwrap();
    let failed_ecus: Vec<(String, String)> = results
        .iter()
        .filter_map(|(ecu, r)| r.as_ref().err().map(|e| (ecu.clone(), e.clone())))
        .collect();

    if failed_ecus.is_empty() {
        save_installed_state(&new_state);
        println!("[MASTER-AGENT] All {} target ECU(s) updated cleanly!", manifest.targets.len());
        sign_and_send_report(agent, topo, &manifest.campaign_id, "SUCCESS", "All targets healthy");
        return;
    }

    // 4. Rollback Handling (Coordinated Zone Rollback if zone_atomic == true)
    let fail_summary = failed_ecus
        .iter()
        .map(|(e, msg)| format!("{}: {}", e, msg))
        .collect::<Vec<_>>()
        .join(" | ");
    eprintln!("[ROLLBACK TRIGGERED] Deployment failure -> {}", fail_summary);

    let rollback_ecus: Vec<String> = if manifest.zone_atomic {
        println!("[COORDINATED ROLLBACK] zone_atomic=true -> Rolling back ALL {} target ECUs together!", manifest.targets.len());
        manifest.targets.iter().map(|t| t.ecu.clone()).collect()
    } else {
        failed_ecus.iter().map(|(e, _)| e.clone()).collect()
    };

    let mut reverted_state = new_state.clone();
    for ecu in &rollback_ecus {
        if let Some(prev) = prev_state.get(ecu) {
            reverted_state.insert(ecu.clone(), prev.clone());
        }
    }
    let _ = sync_ankaios_state(&reverted_state);
    save_installed_state(&reverted_state);

    let rb_errs: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let rb_errs_ref = &rb_errs;
    thread::scope(|s| {
        for ecu in &rollback_ecus {
            if let Some(prev) = prev_state.get(ecu) {
                let ip = &topo[ecu].ip;
                let ecu_name = ecu.as_str();
                s.spawn(move || {
                    let rb_target = TargetSpec {
                        ecu: ecu_name.to_string(),
                        workload: prev.workload.clone(),
                        version: prev.version,
                        image_uri: prev.image_uri.clone(),
                    };
                    if let Err(e) = post_ecu_action(ip, "rollback", &rb_target) {
                        rb_errs_ref.lock().unwrap().push(format!("{}: {}", ecu_name, e));
                    }
                });
            }
        }
    });

    let rb_err_list = rb_errs.into_inner().unwrap();
    if rb_err_list.is_empty() {
        sign_and_send_report(agent, topo, &manifest.campaign_id, "ROLLED_BACK", &fail_summary);
    } else {
        sign_and_send_report(
            agent,
            topo,
            &manifest.campaign_id,
            "ROLLBACK_FAILED",
            &rb_err_list.join("; "),
        );
    }
}

fn main() {
    let topo = load_topology();
    let agent = build_mtls_agent().expect("Failed to initialize mTLS client");

    loop {
        match register_with_cloud(&agent, &topo) {
            Ok(_) => break,
            Err(e) => {
                eprintln!("[MASTER-AGENT] Waiting to register {} Zonal ECUs: {}", topo.len(), e);
                thread::sleep(Duration::from_secs(3));
            }
        }
    }

    println!("[MASTER-AGENT] Rust Zonal Master Agent ({} ECUs) polling cloud...", topo.len());
    let mut completed_token: Option<String> = None;
    let mut deferred_notified_token: Option<String> = None;

    loop {
        match agent.get(&format!("{}/api/v1/campaigns/{}", CLOUD_URL, VIN)).call() {
            Ok(resp) => {
                if resp.status() == 200 {
                    if let Ok(body) = resp.into_string() {
                        if let Ok(pkg) = serde_json::from_str::<CampaignPackage>(&body) {
                            let token = format!("{}{}", pkg.manifest_b64, pkg.signature_b64);
                            if completed_token.as_ref() != Some(&token) {
                                let installed = load_installed_state(&topo);
                                match verify_campaign(&pkg, &installed, &topo) {
                                    Ok(manifest) => match check_safety_preconditions(&manifest, &topo) {
                                        Ok(_) => {
                                            completed_token = Some(token);
                                            deferred_notified_token = None;
                                            execute_campaign(&agent, &manifest, &topo);
                                        }
                                        Err(reason) => {
                                            if deferred_notified_token.as_ref() != Some(&token) {
                                                println!("[SAFETY GATE DEFERRED] {}", reason);
                                                sign_and_send_report(&agent, &topo, &manifest.campaign_id, "DEFERRED_SAFETY", &reason);
                                                deferred_notified_token = Some(token);
                                            }
                                        }
                                    },
                                    Err(e) => {
                                        completed_token = Some(token);
                                        eprintln!("[SECURITY ALERT] Campaign REJECTED: {}", e);
                                    }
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
