# Silica Cluster API Reference

Base URL: `http://<master>:3000` (default `http://127.0.0.1:3000`)

All endpoints return JSON (except `/metrics`, which returns Prometheus text). When `CLUSTER_API_TOKEN` is set, non-public `/api/*` and `/v1/*` routes enforce `Authorization: Bearer <token>`:
- **Admin** scope (`CLUSTER_API_TOKEN` or an admin-scoped device token) reaches every endpoint.
- **Device** scope (`sil_dev_…` issued by `/api/pairing/claim`) is restricted to the narrow worker data-plane surface (`is_worker_allowed_path` in `silica-core/src/auth.rs`). All other protected endpoints return `403`.
- When `CLUSTER_API_TOKEN` is unset (loopback-only dev), protected endpoints are open but requests with a non-loopback `Host` header are rejected (`403`).

## Health, Metrics & Discovery

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /health` | GET | None | Master liveness/readiness check. Returns `ok`, `status`, `ready`, `service`, `version`, `runtime`, `rpcProtocolVersion` (11), `bootId`, `timestamp`, `engineRunning`, `draining`, `activeTurns`, `verifiedWorkers`, `degradedReasons`. |
| `GET /metrics` | GET | Loopback unauth / LAN Admin | Prometheus text-format metrics (`text/plain; version=0.0.4`). Open on unauthenticated loopback dev; requires Admin bearer token when `CLUSTER_API_TOKEN` is set / non-loopback bind. |
| `GET /api/version` | GET | Admin only | Master version, build SHA, and runtime (`rust-clusterd`). |
| `GET /api/cluster/beacon` | GET | None | Discovery beacon. Includes `authRequired`, `protocolVersion` (11), `handshakeVersion` (11), `masterPort`. |

## Pairing & Device Management

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/network/wifi-direct/qr` | GET | Admin only | Mints a single-use pairing code. Returns QR matrix + `pairingCode` (never embeds reusable secrets/tokens). |
| `POST /api/pairing/claim` | POST | Public (rate-limited) | Redeems a pairing code. Returns `deviceId`, `deviceToken` (`sil_dev_…`), `workerControlToken` (`sil_wctl_…`), and `hmacKey` (`sil_hmac_…`). Rate-limited: 10 claims/min per source IP, 30/min global. |
| `GET /api/pairing/devices` | GET | Admin only | Lists paired devices (public view only; token hashes not exposed). |
| `POST /api/pairing/devices/:id/revoke` | POST | Admin only | Revokes a device token and unregisters its node. |
| `POST /api/pairing/devices/:id/rotate` | POST | Admin only | Issues replacement credentials (`deviceToken`, `workerControlToken`, and rotated `hmacKey` once wired in `ops.rs`); previous token stops working immediately. |

## Worker Registration & Telemetry

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /api/cluster/nodes/register` | POST | Device or Admin | Worker registration. Binds authenticated device to `id`. Requires v11 protocol version (or no version declared). |
| `POST /api/cluster/nodes/unregister` | POST | Device or Admin | Unregisters a worker node. |
| `POST /api/worker/webgpu/poll` | POST | Device or Admin | Polls queued browser WebGPU worker tasks. |
| `POST /api/worker/webgpu/result` | POST | Device or Admin | Submits browser WebGPU task results. |
| `GET /api/cluster/hardware` | GET | Device or Admin | Returns verified worker list with telemetry (RAM, safeCapMb, RTT, bandwidth, packet loss). |
| `POST /api/cluster/calibrate` | POST | Admin only | Runs node calibration (RTT, packet loss, bandwidth probe). |

## Engine Control

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /api/engine/reload` | POST | Admin only | Reloads the model across the cluster. |
| `POST /api/engine/stop` | POST | Admin only | Stops the engine. |
| `GET /api/engine/binaries` | GET | Admin only | Lists available engine binaries. |
| `GET /api/engine/jobs/:id` | GET | Admin only | Checks reload job status. |

## Model Management

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/models` | GET | Admin only | Lists available models. |
| `GET /api/local/models` | GET | Admin only | Lists local GGUF models. |
| `POST /api/models/activate` | POST | Admin only | Activates a model for inference. |
| `POST /api/models/inspect` | POST | Admin only | Inspects a GGUF file. |
| `GET /api/models/:fingerprint/blob` | GET | Device or Admin | Downloads a model blob by fingerprint. |
| `GET /api/hf/models` | GET | Admin only | Lists HuggingFace models. |

## Chat / Inference

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /v1/chat/completions` | POST | Admin only | OpenAI-compatible chat completions. |
| `GET /v1/models` | GET | Admin only | Lists models via OpenAI-compatible API. |

## Cache

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/cache/stats` | GET | Admin only | Flash tensor cache statistics. |
| `POST /api/cache/verify` | POST | Admin only | Verify cached layer range. |
| `POST /api/cache/store-layer` | POST | Admin only | Store a layer in the cache. |
| `POST /api/cache/clear` | POST | Admin only | Clear the tensor cache. |

## Worker Control (`+2000`)

The Android worker exposes an HTTP control API on `rpcPort + 2000` (e.g., port `52055`):

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /worker/status` | GET | Worker-control token (`sil_wctl_…`) | Worker status check. |
| `POST /worker/prepare` | POST | Worker-control token | Prepare a layer for loading. |
| `POST /worker/load` | POST | Worker-control token | Load a layer onto the worker. |

**Important:** The `+2000` control listener fails closed without the paired worker-control token, even on loopback. The master never sends its admin bearer token to workers; it uses the per-node `workerControlToken` bound during registration.

## Security Headers

All responses include:

- `Content-Security-Policy: default-src 'self'; script-src 'self'; ...`
- `X-Content-Type-Options: nosniff`
- `Referrer-Policy: no-referrer`
- `X-Frame-Options: DENY`
- `Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=()`

## Rate Limits

| Endpoint | Limit |
|----------|-------|
| `POST /api/pairing/claim` | 10 claims/min per source IP, 30 claims/min global; max 64 live codes |

## Error Responses

All errors return JSON:

```json
{ "ok": false, "error": "human-readable message" }
```

HTTP status codes: `401` (unauthorized), `403` (forbidden/insufficient scope), `429` (rate limited), `404` (not found), `500` (server error).
