"""End-to-end auth enforcement against a live clusterd started with CLUSTER_API_TOKEN.

Starts a throwaway clusterd on an ephemeral port with a static admin bearer token,
then exercises the pairing / data-plane / admin authorization matrix:

- unauthenticated calls to protected endpoints -> 401
- device token (sil_dev_*) reaches only the narrow worker data-plane surface
  (/api/cluster/nodes/register, /api/models/:fp/blob, /api/cluster/hardware)
- device token is Forbidden (403) on cluster admin (/api/cluster/state,
  /api/engine/reload) and device management (/api/pairing/devices*)
- admin token (CLUSTER_API_TOKEN or admin-scoped device token) reaches everything
- revoking a device invalidates its token immediately (401)

Runs without a device, without ADB, and without the master already running.
"""

import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))

LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def _find_clusterd() -> pathlib.Path:
    for name in ("clusterd.exe", "clusterd"):
        for profile in ("release", "debug"):
            cand = ROOT / "silica-core" / "target" / profile / name
            if cand.exists():
                return cand
    raise unittest.SkipTest(
        "clusterd not built; run `cargo build --manifest-path silica-core/Cargo.toml`"
    )


def _http_json(
    base_url: str,
    path: str,
    token: str | None = None,
    method: str = "GET",
    payload: dict | None = None,
    timeout: float = 8.0,
) -> tuple[int, dict]:
    url = base_url.rstrip("/") + path
    headers = {"Accept": "application/json"}
    body = None
    if payload is not None:
        body = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with LOCAL_OPENER.open(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return resp.status, json.loads(raw) if raw.strip() else {}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw) if raw.strip() else {}
        except json.JSONDecodeError:
            parsed = {"raw": raw}
        return err.code, parsed


class AuthE2ETest(unittest.TestCase):
    clusterd_proc: subprocess.Popen | None = None
    base_url: str = ""
    admin_token: str = "test-admin-token-99"
    port: int = 0

    @classmethod
    def setUpClass(cls) -> None:
        binary = _find_clusterd()
        # Pick a free port so this test can run beside the CI master on :3000.
        import socket

        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", 0))
            cls.port = s.getsockname()[1]
        cls.base_url = f"http://127.0.0.1:{cls.port}"

        cwd = tempfile.mkdtemp(prefix="silica-auth-e2e-")
        env = os.environ.copy()
        env["CLUSTER_API_TOKEN"] = cls.admin_token
        env["CLUSTER_SECRET"] = "clusterd-default-hmac-key"
        env["SILICA_DISABLE_ADB_AUTO_CONNECT"] = "1"
        env["SILICA_DEVICES_PATH"] = str(pathlib.Path(cwd) / "devices.json")
        env["SILICA_SETTINGS_PATH"] = str(pathlib.Path(cwd) / "settings.json")
        cls.clusterd_proc = subprocess.Popen(
            [str(binary), "--port", str(cls.port), "--bind", "127.0.0.1"],
            cwd=cwd,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        deadline = time.time() + 20
        while time.time() < deadline:
            try:
                with LOCAL_OPENER.open(f"{cls.base_url}/health", timeout=1) as resp:
                    if resp.status == 200:
                        return
            except Exception:
                pass
            if cls.clusterd_proc.poll() is not None:
                stderr = cls.clusterd_proc.stderr.read() if cls.clusterd_proc.stderr else ""
                raise RuntimeError(f"clusterd exited early: {stderr}")
            time.sleep(0.25)
        raise RuntimeError(f"clusterd did not become healthy on {cls.base_url}")

    @classmethod
    def tearDownClass(cls) -> None:
        if cls.clusterd_proc is not None:
            cls.clusterd_proc.terminate()
            try:
                cls.clusterd_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                cls.clusterd_proc.kill()

    def _pair_device(self, label: str = "auth-e2e-phone") -> tuple[str, str, str, str]:
        """Issue a pairing code (admin) and claim it (public) -> (deviceId, deviceToken, workerControlToken, hmacKey)."""
        status, qr = _http_json(
            self.base_url,
            "/api/network/wifi-direct/qr",
            token=self.admin_token,
        )
        self.assertEqual(status, 200, f"qr with admin token should work: {qr}")
        code = str((qr.get("qr") or {}).get("pairingCode") or "")
        self.assertTrue(code, f"qr missing pairingCode: {qr}")
        status, claim = _http_json(
            self.base_url,
            "/api/pairing/claim",
            method="POST",
            payload={"code": code, "label": label},
        )
        self.assertEqual(status, 200, f"claim failed: {claim}")
        self.assertTrue(claim.get("ok"), f"claim not ok: {claim}")
        device_id = str(claim.get("deviceId") or "")
        device_token = str(claim.get("deviceToken") or "")
        wctl_token = str(claim.get("workerControlToken") or "")
        hmac_key = str(claim.get("hmacKey") or "")
        self.assertTrue(device_id, f"claim missing deviceId: {claim}")
        self.assertTrue(device_token, f"claim missing deviceToken: {claim}")
        self.assertTrue(wctl_token, f"claim missing workerControlToken: {claim}")
        self.assertTrue(hmac_key, f"claim missing hmacKey: {claim}")
        return device_id, device_token, wctl_token, hmac_key

    def test_unauthenticated_protected_endpoint_returns_401(self):
        status, _ = _http_json(self.base_url, "/api/pairing/devices")
        self.assertEqual(status, 401)
        status, _ = _http_json(self.base_url, "/api/cluster/state")
        self.assertEqual(status, 401)

    def test_device_token_reaches_only_worker_data_plane(self):
        _, device_token, _, _ = self._pair_device()
        # Worker data-plane surface: OK.
        status, _ = _http_json(
            self.base_url, "/api/cluster/nodes/register", token=device_token, method="POST",
            payload={"id": "n1", "nodeId": "n1", "label": "e2e", "platform": "Android"},
        )
        self.assertNotIn(status, (401, 403), f"register should not be 401/403: {status}")
        status, _ = _http_json(
            self.base_url, "/api/models/abc123/blob", token=device_token
        )
        self.assertIn(status, (200, 404), f"blob read should not be 401/403: {status}")
        # Cluster admin + device management: 403.
        status, _ = _http_json(self.base_url, "/api/cluster/state", token=device_token)
        self.assertEqual(status, 403)
        status, _ = _http_json(
            self.base_url, "/api/pairing/devices", token=device_token
        )
        self.assertEqual(status, 403)

    def test_admin_token_reaches_everything(self):
        status, _ = _http_json(self.base_url, "/api/pairing/devices", token=self.admin_token)
        self.assertEqual(status, 200)
        status, _ = _http_json(self.base_url, "/api/cluster/state", token=self.admin_token)
        self.assertEqual(status, 200)

    def test_revoked_device_token_is_unauthorized(self):
        device_id, device_token, _, _ = self._pair_device()
        # Revoke the device directly using the deviceId returned by /api/pairing/claim.
        status, _ = _http_json(
            self.base_url,
            f"/api/pairing/devices/{device_id}/revoke",
            token=self.admin_token,
            method="POST",
        )
        self.assertEqual(status, 200)
        # Old device token now invalid.
        status, _ = _http_json(
            self.base_url, "/api/cluster/nodes/register", token=device_token, method="POST",
            payload={"id": "n2", "nodeId": "n2", "label": "e2e", "platform": "Android"},
        )
        self.assertEqual(status, 401)

    def test_rotate_device_returns_hmac_key_and_invalidates_old_token(self):
        device_id, old_device_token, _, old_hmac_key = self._pair_device("rotate-e2e-phone")
        status, rotated = _http_json(
            self.base_url,
            f"/api/pairing/devices/{device_id}/rotate",
            token=self.admin_token,
            method="POST",
        )
        self.assertEqual(status, 200, f"rotate failed: {rotated}")
        self.assertTrue(rotated.get("ok"), f"rotate not ok: {rotated}")
        new_device_token = str(rotated.get("deviceToken") or "")
        new_wctl_token = str(rotated.get("workerControlToken") or "")
        new_hmac_key = str(rotated.get("hmacKey") or "")
        self.assertTrue(new_device_token, f"rotate missing deviceToken: {rotated}")
        self.assertTrue(new_wctl_token, f"rotate missing workerControlToken: {rotated}")
        self.assertTrue(new_hmac_key, f"rotate missing hmacKey: {rotated}")
        self.assertNotEqual(new_device_token, old_device_token)
        self.assertNotEqual(new_hmac_key, old_hmac_key)
        status, _ = _http_json(
            self.base_url, "/api/cluster/hardware", token=old_device_token
        )
        self.assertEqual(status, 401)
        status, _ = _http_json(
            self.base_url, "/api/cluster/hardware", token=new_device_token
        )
        self.assertEqual(status, 200)


if __name__ == "__main__":
    unittest.main()
