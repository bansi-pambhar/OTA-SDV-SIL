import http.server, ssl, json, os
from datetime import datetime, timezone

DB_FILE = "vehicles_db.json"
CAMPAIGN_DIR = "campaigns"
os.makedirs(CAMPAIGN_DIR, exist_ok=True)

def load_db():
    if os.path.exists(DB_FILE):
        with open(DB_FILE) as f: return json.load(f)
    return {}

def save_db(data):
    with open(DB_FILE, "w") as f: json.dump(data, f, indent=2)

class CloudHandler(http.server.BaseHTTPRequestHandler):
    def get_client_vin(self):
        cert = self.connection.getpeercert()
        for sub in cert.get("subject", ()):
            for k, v in sub:
                if k == "commonName":
                    return v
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
            db[vin] = {
                "last_seen": datetime.now(timezone.utc).isoformat(),
                "status": "REGISTERED",
                "ecus": payload.get("ecus", {})
            }
            save_db(db)
            print(f"[CLOUD] Vehicle registered via mTLS: {vin} -> ECUs: {payload.get('ecus')}", flush=True)
            self.send_json(200, {"message": "registered", "vin": vin})

        elif self.path == "/api/v1/reports":
            db.setdefault(vin, {})
            db[vin]["last_report"] = payload
            db[vin]["ecus"] = payload.get("ecu_states", db[vin].get("ecus", {}))
            db[vin]["last_seen"] = datetime.now(timezone.utc).isoformat()
            save_db(db)
            print(f"[CLOUD] Report from {vin}: {payload}", flush=True)
            self.send_json(200, {"message": "report_accepted"})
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

ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(certfile="../pki/server.crt", keyfile="../pki/server.key")
ctx.load_verify_locations(cafile="../pki/ca.crt")
ctx.verify_mode = ssl.CERT_REQUIRED

httpd = http.server.HTTPServer(("192.168.50.1", 8443), CloudHandler)
httpd.socket = ctx.wrap_socket(httpd.socket, server_side=True)
print("[CLOUD] mTLS OTA Cloud Server listening on https://192.168.50.1:8443", flush=True)
httpd.serve_forever()
