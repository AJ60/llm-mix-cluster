#!/usr/bin/env python3
"""Fake llama-server stub for CI.

Mimics just enough of a stock llama-server for clusterd's reload spawn path:
binds 127.0.0.1:8080, answers 200 on /health, and stays alive until killed.
It answers `--list-devices` like stock llama-server (no devices) and ignores
all other CLI args. Used via SILICA_LLAMA_SERVER_BINARY in CI so the reload
spawn/supervision code is exercised without a real GGUF engine.
"""
import http.server
import socketserver
import sys
import threading
import time

PORT = 8080


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/health"):
            body = b'{"status":"ok"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

    def log_message(self, *args):
        pass


class ReusableServer(socketserver.TCPServer):
    allow_reuse_address = True


def heartbeat():
    while True:
        print("fake-llama-server heartbeat", flush=True)
        time.sleep(5)


if __name__ == "__main__":
    if "--version" in sys.argv:
        print("version: 1.1.1-dev (build 12977, fake-llama-server)", flush=True)
        sys.exit(0)
    if "--list-devices" in sys.argv:
        print("Available devices:", flush=True)
        sys.exit(0)
    print("fake-llama-server ready", flush=True)
    threading.Thread(target=heartbeat, daemon=True).start()
    with ReusableServer(("127.0.0.1", PORT), Handler) as httpd:
        httpd.serve_forever()