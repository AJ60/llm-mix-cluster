"""Unit tests for ``cluster_test_lib.provision_worker_tokens``.

Starts a stub HTTP server that mimics the master's pairing endpoints
(``/api/network/wifi-direct/qr`` and ``/api/pairing/claim``) so the helper can
be exercised without a device, ADB, or a live clusterd.
"""

import json
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
import sys

sys.path.insert(0, str(ROOT / "tests"))

import cluster_test_lib as ctl  # noqa: E402


class _StubHandler(BaseHTTPRequestHandler):
    """Handles QR (GET) and claim (POST) requests from a stub master.

    Class-level ``requests`` log captures every request for assertions.
    Class-level ``responses`` maps endpoint name -> (body, status).
    """

    requests: list[tuple[str, str, dict | None, dict | None]] = []
    responses: dict[str, tuple[dict, int]] = {}

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)

    def do_GET(self):  # noqa: N802
        if self.path == "/api/network/wifi-direct/qr":
            _StubHandler.requests.append(("GET", self.path, dict(self.headers), None))
            body, status = _StubHandler.responses.get(
                "qr", ({"ok": True, "qr": {"pairingCode": "default-code"}}, 200)
            )
            self._send_json(status, body)
        else:
            self._send_json(404, {"ok": False, "error": "not found"})

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("Content-Length", 0))
        body_raw = self.rfile.read(length) if length else b""
        body = json.loads(body_raw) if body_raw else {}
        if self.path == "/api/pairing/claim":
            _StubHandler.requests.append(("POST", self.path, dict(self.headers), body))
            resp, status = _StubHandler.responses.get(
                "claim",
                (
                    {"ok": True, "deviceToken": "sil_dev_x", "workerControlToken": "sil_wctl_x"},
                    200,
                ),
            )
            self._send_json(status, resp)
        else:
            self._send_json(404, {"ok": False, "error": "not found"})

    def _send_json(self, status: int, body: dict) -> None:
        payload = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, format, *args):  # noqa: ARG002
        pass


class ProvisionWorkerTokensTest(unittest.TestCase):
    server: ThreadingHTTPServer | None = None

    @classmethod
    def _start_stub(cls, responses: dict[str, tuple[dict, int]]) -> int:
        _StubHandler.responses = responses
        _StubHandler.requests = []
        server = ThreadingHTTPServer(("127.0.0.1", 0), _StubHandler)
        port = server.socket.getsockname()[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        return server, port

    @classmethod
    def _stop_stub(cls, server: ThreadingHTTPServer) -> None:
        server.shutdown()
        server.server_close()

    def test_success_returns_device_and_control_tokens(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": True, "qr": {"pairingCode": "pair-code-123"}}, 200),
                "claim": (
                    {
                        "ok": True,
                        "deviceToken": "sil_dev_issued-token",
                        "workerControlToken": "sil_wctl_issued-token",
                        "hmacKey": "sil_hmac_issued-key",
                    },
                    200,
                ),
            }
        )
        try:
            device_token, wctl, hmac_key = ctl.provision_worker_tokens(
                f"http://127.0.0.1:{port}"
            )
        finally:
            self._stop_stub(server)
        self.assertEqual(device_token, "sil_dev_issued-token")
        self.assertEqual(wctl, "sil_wctl_issued-token")
        self.assertEqual(hmac_key, "sil_hmac_issued-key")
        self.assertEqual(len(_StubHandler.requests), 2)
        self.assertEqual(_StubHandler.requests[0][0], "GET")
        self.assertEqual(_StubHandler.requests[0][1], "/api/network/wifi-direct/qr")
        self.assertEqual(_StubHandler.requests[1][0], "POST")
        self.assertEqual(_StubHandler.requests[1][1], "/api/pairing/claim")
        self.assertEqual(_StubHandler.requests[1][3], {"code": "pair-code-123"})

    def test_label_is_forwarded_to_claim(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": True, "qr": {"pairingCode": "code"}}, 200),
                "claim": (
                    {"ok": True, "deviceToken": "sil_dev_t", "workerControlToken": "sil_wctl_t"},
                    200,
                ),
            }
        )
        try:
            ctl.provision_worker_tokens(f"http://127.0.0.1:{port}", label="my-worker")
        finally:
            self._stop_stub(server)
        self.assertEqual(_StubHandler.requests[1][3], {"code": "code", "label": "my-worker"})

    def test_admin_token_sent_to_qr_endpoint(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": True, "qr": {"pairingCode": "code"}}, 200),
                "claim": (
                    {"ok": True, "deviceToken": "sil_dev_t", "workerControlToken": "sil_wctl_t"},
                    200,
                ),
            }
        )
        try:
            ctl.provision_worker_tokens(f"http://127.0.0.1:{port}", admin_token="admin-secret")
        finally:
            self._stop_stub(server)
        auth = _StubHandler.requests[0][2].get("Authorization")
        self.assertEqual(auth, "Bearer admin-secret")

    def test_qr_missing_pairing_code_raises(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": True, "qr": {}}, 200),
                "claim": ({"ok": True, "deviceToken": "x", "workerControlToken": "y"}, 200),
            }
        )
        try:
            with self.assertRaises(RuntimeError):
                ctl.provision_worker_tokens(f"http://127.0.0.1:{port}")
        finally:
            self._stop_stub(server)

    def test_claim_not_ok_raises(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": True, "qr": {"pairingCode": "code"}}, 200),
                "claim": ({"ok": False, "error": "invalid code"}, 400),
            }
        )
        try:
            with self.assertRaises(RuntimeError):
                ctl.provision_worker_tokens(f"http://127.0.0.1:{port}")
        finally:
            self._stop_stub(server)

    def test_429_retries_then_succeeds(self):
        call_count = {"n": 0}

        class RetryHandler(_StubHandler):
            def do_POST(self):  # noqa: N802
                if self.path == "/api/pairing/claim":
                    call_count["n"] += 1
                    if call_count["n"] == 1:
                        self._send_json(429, {"ok": False, "error": "rate limited"})
                        return
                    self._send_json(
                        200,
                        {
                            "ok": True,
                            "deviceToken": "sil_dev_retried",
                            "workerControlToken": "sil_wctl_retried",
                        },
                    )
                    return
            def do_GET(self):  # noqa: N802
                if self.path == "/api/network/wifi-direct/qr":
                    self._send_json(200, {"ok": True, "qr": {"pairingCode": "code-retry"}})
                    return
                self._send_json(404, {"ok": False, "error": "not found"})

        server = ThreadingHTTPServer(("127.0.0.1", 0), RetryHandler)
        port = server.socket.getsockname()[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with mock.patch.object(ctl.time, "sleep", return_value=None) as mock_sleep:
                device_token, wctl, hmac_key = ctl.provision_worker_tokens(
                    f"http://127.0.0.1:{port}"
                )
            self.assertEqual(device_token, "sil_dev_retried")
            self.assertEqual(wctl, "sil_wctl_retried")
            self.assertEqual(hmac_key, "")
            mock_sleep.assert_called_once()
        finally:
            server.shutdown()
            server.server_close()

    def test_qr_endpoint_unauthorized_raises(self):
        server, port = self._start_stub(
            {
                "qr": ({"ok": False, "error": "Bearer token required"}, 401),
                "claim": ({"ok": True, "deviceToken": "x", "workerControlToken": "y"}, 200),
            }
        )
        try:
            with self.assertRaises(RuntimeError):
                ctl.provision_worker_tokens(f"http://127.0.0.1:{port}")
        finally:
            self._stop_stub(server)


if __name__ == "__main__":
    unittest.main()
