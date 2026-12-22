# Design Doc: TLS & Per-Device Scoped Tokens

> **Status:** Proposed (Phase 3 security endgame) · **Scope:** `silica-core/` (Rust master), `app/` (Android worker), `src/` (Web UI), `src-tauri/` (Desktop shell).

## 1. Why This Change Is Needed

Today, LAN mode relies on:
- Plaintext HTTP between master, workers (`+2000` control API, `/api/models/:fp/blob`), and Web UI.
- A single shared `CLUSTER_API_TOKEN` (full master privileges) and a single shared `CLUSTER_SECRET` (HMAC key for all workers).
- Single-use pairing (`/api/pairing/claim`) returning both raw secrets over cleartext HTTP.
- Global `cleartextTrafficPermitted="true"` in `app/src/main/res/xml/network_security_config.xml`.

Consequences:
1. Anyone on the same Wi-Fi LAN can sniff `CLUSTER_API_TOKEN` / `CLUSTER_SECRET` in transit.
2. Compromising or losing one phone exposes the entire cluster (no per-device revocation).
3. Loopback Android apps can reach an unpaired `+2000` worker-control listener.

## 2. Target Architecture

### 2.1 Mutual/Pinned TLS Without External CA
- **Master (`clusterd`):** on first LAN bind (when `--tls-cert`/`--tls-key` are not supplied), generate a self-signed Ed25519 or ECDSA P-256 certificate + key via `rcgen` and persist them under the OS config dir (`~/.config/silica/tls/` / `%APPDATA%\silica\tls\`), with `0600` permissions on Unix.
- Serve HTTPS via `axum-server` (`tls-rustls`) on the same port (or opt-in flag `--tls` during migration, default ON for `--bind 0.0.0.0`).
- **Certificate pinning:** compute the SHA-256 SPKI fingerprint (`spkiSha256`) and embed it in the single-use QR pairing payload (`clusterd://pair?master=...&code=...&pin=<base64url>`). No public CA or DNS name required.
- **Android worker:** verify TLS connections to the master strictly against the pinned `spkiSha256` stored per paired master in `MasterSessionStore` (encrypted via Keystore). Reject system-CA fallback or mismatched pins with `PairingRequired(CERT_PIN_MISMATCH)`.
- **Loopback exemption:** `127.0.0.1` / `adb reverse` stays plain HTTP unless `--tls` is forced, keeping local development frictionless.

### 2.2 Per-Device Scoped Tokens (Replacing Shared `CLUSTER_API_TOKEN` for Workers)
Store a `devices.json` registry on master (atomic temp+rename, `0600`):
```json
{
  "deviceId": "dev_<random-128bit>",
  "nodeId": "android-sm-g990e-...",
  "label": "SM-G990E",
  "tokenHash": "sha256:<hex>",
  "scopes": ["worker:register", "worker:heartbeat", "worker:blob:read"],
  "createdAtMs": 1766400000000,
  "lastSeenMs": 1766400123000,
  "revoked": false
}
```
- **Raw token format:** `sil_dev_<base64url-256bit>` — returned **once** by `/api/pairing/claim`, stored **hashed** on master (never plaintext), stored encrypted via `SecretProtector` on Android.
- **Master → Worker control token:** `/api/pairing/claim` also issues a separate per-device `workerControlToken` (256-bit random) so the master **never** sends its own admin `CLUSTER_API_TOKEN` to any worker. The phone requires this token on `+2000` `/worker/{prepare,load,verify,unload}` (even on loopback once paired; unpaired loopback requires an ephemeral install-local token or explicit dev flag).
- **Scopes:**
  - `admin` — Web UI / CLI (`CLUSTER_API_TOKEN` or user session).
  - `worker:register`, `worker:heartbeat`, `worker:blob:read` — issued to paired workers; cannot invoke `/api/engine/reload`, `/api/settings`, or `/api/models/activate`.
- **Revocation:** `DELETE /api/cluster/devices/:deviceId` sets `revoked: true`, invalidates active worker sessions, and removes the node from the planner pool immediately.

### 2.3 Handshake v12 (Per-Device HMAC Key)
- Keep v11 decode support during one transition release.
- Derive per-device HMAC key during pairing claim (or issue a random 256-bit `hmacKey` alongside `deviceToken`) so compromising one phone cannot forge v12 handshakes for another.

## 3. Migration Plan (Backward-Compatible)
1. **Milestone A — Device registry + scoped tokens (HTTP):** add `devices.rs` store, `scopes` check in `auth.rs`, `/api/cluster/devices` UI & revocation route, separate `workerControlToken`. Legacy `CLUSTER_API_TOKEN` stays valid for `admin`.
2. **Milestone B — Optional TLS + QR SPKI pin:** add `--tls` + `rcgen` cert generation in `clusterd`, expose `pin=` in QR payload, pin check in Android `SilicaMasterApiClient`.
3. **Milestone C — Default-on TLS for LAN & strict Android network config:** require TLS for `--bind 0.0.0.0` (unless `--allow-insecure-lan`), restrict `network_security_config.xml` cleartext to `127.0.0.1` / `localhost` only.
4. **Milestone D — Remove shared `CLUSTER_SECRET` broadcast/fallback on LAN** once all fleet phones run Milestone C.

## 4. Test Matrix
- Unit: SPKI pin match/mismatch, scope enforcement (worker token rejected on `/api/engine/reload` → 403), revoked token rejected → 401, constant-time hash comparison.
- E2E: pair two fake workers → revoke worker 1 → verify worker 2 continues serving while worker 1 gets 401.
- Security: confirm `clusterd` never sends `CLUSTER_API_TOKEN` to worker `+2000` endpoints.
