import base64, json, os, subprocess, sys

if len(sys.argv) < 4:
    print("Usage: python3 create_campaign.py <campaign_id> <version> <image_uri> [expires_at]")
    sys.exit(1)

campaign_id = sys.argv[1]
version = int(sys.argv[2])
image_uri = sys.argv[3]
expires_at = sys.argv[4] if len(sys.argv) > 4 else "2030-12-31T23:59:59Z"

manifest = {
    "vehicle_id": "VIN-SIL-VEHICLE-001",
    "campaign_id": campaign_id,
    "expires_at": expires_at,
    "targets": [
        {
            "ecu": "ecu1",
            "workload": "ecu1-app",
            "version": version,
            "image_uri": image_uri
        }
    ]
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

print(f"[CLOUD-ADMIN] Published signed campaign '{campaign_id}' (v{version}) -> {image_uri}")
