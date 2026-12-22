import base64, json, os, subprocess, sys

if len(sys.argv) < 4:
    print("Usage: python3 create_campaign.py <campaign_id> <zone_atomic:true|false> <ecu:ver:image_uri> [...]")
    sys.exit(1)

campaign_id = sys.argv[1]
zone_atomic = sys.argv[2].lower() == "true"
targets = []
for spec in sys.argv[3:]:
    parts = spec.split(":", 2)
    ecu, ver, uri = parts[0], int(parts[1]), parts[2]
    targets.append({
        "ecu": ecu,
        "workload": f"{ecu}-app",
        "version": ver,
        "image_uri": uri
    })

manifest = {
    "vehicle_id": "VIN-SIL-VEHICLE-001",
    "campaign_id": campaign_id,
    "expires_at": "2030-12-31T23:59:59Z",
    "zone_atomic": zone_atomic,
    "targets": targets
}

with open("tmp_manifest.json", "wb") as f:
    f.write(json.dumps(manifest, indent=2).encode())

subprocess.run(
    ["openssl", "dgst", "-sha256", "-sign", "../pki/ota-sign.priv", "-out", "tmp_manifest.sig", "tmp_manifest.json"],
    check=True
)

with open("tmp_manifest.json", "rb") as f: m_b64 = base64.b64encode(f.read()).decode()
with open("tmp_manifest.sig", "rb") as f: s_b64 = base64.b64encode(f.read()).decode()

os.makedirs("campaigns", exist_ok=True)
with open("campaigns/VIN-SIL-VEHICLE-001.json", "w") as f:
    json.dump({"manifest_b64": m_b64, "signature_b64": s_b64}, f, indent=2)

print(f"[CLOUD-ADMIN] Published signed Zonal campaign '{campaign_id}' (atomic={zone_atomic}, targets={len(targets)})")
