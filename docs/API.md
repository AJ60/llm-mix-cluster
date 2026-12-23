# Silica Cluster API Reference

Base URL: `http://<master>:3000` (default `http://127.0.0.1:3000`)

All endpoints return JSON. Data-plane endpoints require `Authorization: Bearer <token>` where the token is either `CLUSTER_API_TOKEN` (admin) or a per-device `sil_dev_…` token issued by `/api/pairing/claim`.

## Authentication

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /health` | GET | None | Master health check. Returns `status`, `engineRunning`, `draining`, `rpcProtocolVersion`. |
| `GET /metrics` | GET | None | Prometheus text-format metrics. |
| `GET /api/version` | GET | None | Master version and build info. |
| `GET /api/cluster/beacon` | GET | None | Discovery beacon. Includes `authRequired`, `protocolVersion`, `handshakeVersion`. |

## Pairing & Device Management

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/network/wifi-direct/qr` | GET | Admin (or public if no `CLUSTER_API_TOKEN`) | Mints a single-use pairing code. Returns QR matrix + `pairingCode`. |
| `POST /api/pairing/claim` | POST | Public (rate-limited) | Redeems a pairing code. Returns `deviceToken` (`sil_dev_…`) and `workerControlToken` (`sil_wctl_…`). Rate-limited: 10 claims/min per source IP. |
| `GET /api/pairing/devices` | GET | Admin | Lists paired devices (public view only; token hashes not exposed). |
| `POST /api/pairing/devices/:id/revoke` | POST | Admin | Revokes a device token and unregisters its node. |
| `POST /api/pairing/devices/:id/rotate` | POST | Admin | Issues a replacement token pair; previous token stops working immediately. |

## Worker Registration & Telemetry

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /api/cluster/nodes/register` | POST | Device or Admin | Worker registration. Binds authenticated device to `node_id`. Requires v11 protocol version (or no version declared). |
| `POST /api/cluster/nodes/unregister` | POST | Device or Admin | Unregisters a worker node. |
| `GET /api/cluster/hardware` | GET | Device or Admin | Returns verified worker list with telemetry (RAM, safeCapMb, RTT, bandwidth, packet loss). |
| `POST /api/cluster/calibrate` | POST | Device or Admin | Runs node calibration (RTT, packet loss, bandwidth probe). |

## Engine Control

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /api/engine/reload` | POST | Admin only | Reloads the model across the cluster. |
| `POST /api/engine/stop` | POST | Admin only | Stops the engine. |
| `GET /api/engine/binaries` | GET | Device or Admin | Lists available engine binaries. |
| `GET /api/engine/jobs/:id` | GET | Device or Admin | Checks reload job status. |

## Model Management

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/models` | GET | Device or Admin | Lists available models. |
| `GET /api/local/models` | GET | Device or Admin | Lists local GGUF models. |
| `POST /api/models/activate` | POST | Admin only | Activates a model for inference. |
| `POST /api/models/inspect` | POST | Device or Admin | Inspects a GGUF file. |
| `GET /api/models/:fingerprint/blob` | GET | Device or Admin | Downloads a model blob by fingerprint. |
| `GET /api/hf/models` | GET | Device or Admin | Lists HuggingFace models. |

## Chat / Inference

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `POST /v1/chat/completions` | POST | Device or Admin | OpenAI-compatible chat completions. |
| `GET /v1/models` | GET | Device or Admin | Lists models via OpenAI-compatible API. |

## Cache

| Endpoint | Method | Auth | Description |
|----------|--------|------|-------------|
| `GET /api/cache/stats` | GET | Device or Admin | Flash tensor cache statistics. |
| `POST /api/cache/verify` | POST | Device or Admin | Verify cached layer range. |
| `POST /api/cache/store-layer` | POST | Device or Admin | Store a layer in the cache. |
| `POST /api/cache/clear` | POST | Device or Admin | Clear the tensor cache. |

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
