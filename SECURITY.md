# Security Policy

## Supported Versions

| Version | Supported | Notes |
|---------|-----------|-------|
| 1.0.x   | ✅        | Current stable release |
| < 1.0   | ❌        | Unsupported |

## Reporting a Vulnerability

We take security seriously. If you discover a security vulnerability in the Silica Cluster, please report it responsibly.

### How to Report

1. **Do not** create a public GitHub issue for security vulnerabilities.
2. Email security@silica-cluster.lab (or contact the maintainer directly) with:
   - A description of the vulnerability
   - Steps to reproduce
   - The affected component(s) (master, worker, web UI, Android app, scripts)
   - Any proof-of-concept code or screenshots (optional but helpful)
3. We will acknowledge your report within 5 business days.

### Scope

- `silica-core/` (Rust `clusterd` master server)
- `app/` (Android worker Kotlin/Native)
- `src/` (React web UI)
- `bin/silica.ts` (CLI)
- `scripts/` (Python fleet/deploy tooling)
- `docs/` (documentation)

### Out of Scope

- Physical hardware attacks
- Social engineering
- Issues in third-party dependencies (report directly to the upstream project)

## Security Architecture

### Authentication

- **Master data-plane API:** Bearer token auth via `CLUSTER_API_TOKEN` (constant-time comparison). Health and beacon endpoints remain public.
- **Per-device tokens:** Paired workers authenticate with per-device tokens (`sil_dev_…`) issued by `/api/pairing/claim` (single-use pairing code, rate-limited). Tokens are SHA-256 hashed at rest in `devices.json`.
- **Worker control auth:** The `+2000` worker-control HTTP API requires a distinct per-device worker-control token (`sil_wctl_…`), never the master admin bearer. Fails closed even on loopback when no token is configured.
- **Pairing:** Single-use codes (QR or text), 10 claims/min per source IP, max 64 live codes, fail-closed CSPRNG.

### Transport

- Plaintext HTTP by default on loopback (`127.0.0.1`).
- Non-loopback binds (`--bind 0.0.0.0`) require `CLUSTER_API_TOKEN` and a non-default `CLUSTER_SECRET`.
- Android `network_security_config.xml`: cleartext permitted only for `127.0.0.1`/`localhost`; LAN workers require TLS (planned).
- TLS + SPKI certificate pinning via QR is planned (see `docs/TLS_AND_SCOPED_TOKENS.md`).

### Authorization

- Admin (`CLUSTER_API_TOKEN` or admin-scoped device token): full master access.
- Device (`sil_dev_…`): narrow worker data-plane surface only (register, heartbeat, blob read). Cannot invoke engine reload, settings, or model activation.
- Revocation: `POST /api/pairing/devices/:id/revoke` immediately invalidates tokens and unregisters the bound node.

## Disclosure Timeline

1. **Acknowledgment:** within 5 business days
2. **Initial assessment:** within 10 business days
3. **Fix development:** as needed, coordinated with the reporter
4. **Public disclosure:** after a fix is released, with credit to the reporter (if desired)

## Acknowledgments

Thank you to all security researchers who help keep Silica Cluster secure.
