import base64, http.server, json, os, ssl, subprocess, tempfile
from datetime import datetime, timezone

DB_FILE = "vehicles_db.json"
CAMPAIGN_DIR = "campaigns"
VEHICLE_PUB = "vehicle_pub.pem"
os.makedirs(CAMPAIGN_DIR, exist_ok=True)

def load_db():
    if os.path.exists(DB_FILE):
        with open(DB_FILE) as f: return json.load(f)
    return {}

def save_db(data):
    with open(DB_FILE, "w") as f: json.dump(data, f, indent=2)

def verify_report_signature(report_bytes, sig_bytes):
    with tempfile.NamedTemporaryFile(delete=False) as rf, tempfile.NamedTemporaryFile(delete=False) as sf:
        rf.write(report_bytes)
        sf.write(sig_bytes)
        r_path, s_path = rf.name, sf.name
    try:
        res = subprocess.run(
            ["openssl", "dgst", "-sha256", "-verify", VEHICLE_PUB, "-signature", s_path, r_path],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        return res.returncode == 0
    finally:
        os.unlink(r_path)
        os.unlink(s_path)

class CloudHandler(http.server.BaseHTTPRequestHandler):
    def get_client_vin(self):
        cert = self.connection.getpeercert()
        for sub in cert.get("subject", ()):
            for k, v in sub:
                if k == "commonName": return v
        return None

    def send_json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        vin = self.get_client_vin()
        length = int(self.headers.get("Content-Length", 0))
        payload = json.loads(self.rfile.read(length).decode())
        db = load_db()

        if self.path == "/api/v1/vehicles/register":
            ecus = payload.get("ecus", {})
            db[vin] = {
                "last_seen": datetime.now(timezone.utc).isoformat(),
                "status": "REGISTERED",
                "ecu_count": len(ecus),
                "ecus": ecus
            }
            save_db(db)
            print(f"[CLOUD] Vehicle registered via mTLS: {vin} ({len(ecus)} Zonal ECUs online)", flush=True)
            self.send_json(200, {"message": "registered", "vin": vin, "ecu_count": len(ecus)})

        elif self.path == "/api/v1/reports":
            if "report_b64" not in payload or "signature_b64" not in payload:
                self.send_json(400, {"error": "unsigned report rejected"})
                return
            report_bytes = base64.b64decode(payload["report_b64"])
            sig_bytes = base64.b64decode(payload["signature_b64"])
            if not verify_report_signature(report_bytes, sig_bytes):
                print(f"[CLOUD SECURITY ALERT] Invalid report signature from {vin}!", flush=True)
                self.send_json(403, {"error": "invalid report signature"})
                return

            report = json.loads(report_bytes.decode())
            db.setdefault(vin, {})
            db[vin]["last_report"] = report
            db[vin]["report_signature_verified"] = True
            db[vin]["ecus"] = report.get("ecu_states", db[vin].get("ecus", {}))
            db[vin]["last_seen"] = datetime.now(timezone.utc).isoformat()
            save_db(db)
            print(f"[CLOUD] VERIFIED SIGNED REPORT from {vin}: campaign={report.get('campaign_id')} status={report.get('status')}", flush=True)
            self.send_json(200, {"message": "signed_report_accepted"})
        else:
            self.send_json(404, {"error": "not found"})

    def do_GET(self):
        vin = self.get_client_vin()
        if self.path == f"/api/v1/campaigns/{vin}":
            campaign_file = os.path.join(CAMPAIGN_DIR, f"{vin}.json")
            if os.path.exists(campaign_file):
                with open(campaign_file) as f:
                    self.send_json(200, json.load(f))
            else:
                self.send_json(204, {})
        else:
            self.send_json(404, {"error": "not found"})

    def log_message(self, format, *args): pass

ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(certfile="../pki/server.crt", keyfile="../pki/server.key")
ctx.load_verify_locations(cafile="../pki/ca.crt")
ctx.verify_mode = ssl.CERT_REQUIRED

httpd = http.server.HTTPServer(("192.168.50.1", 8443), CloudHandler)
httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)
print("[CLOUD] mTLS + Signed-Report OTA Cloud Server listening on https://192.168.50.1:8443", flush=True)
httpd.serve_forever()
