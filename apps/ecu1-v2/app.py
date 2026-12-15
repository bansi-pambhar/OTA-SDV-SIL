import http.server, json, os
VERSION = os.getenv("APP_VERSION", "1")
ECU_NAME = os.getenv("ECU_NAME", "ecu1")

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"ecu": ECU_NAME, "version": int(VERSION), "status": "healthy"}).encode())
        else:
            self.send_response(404)
            self.end_headers()
    def log_message(self, format, *args): pass

print(f"[{ECU_NAME}] Running version {VERSION} on :8080", flush=True)
http.server.HTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
