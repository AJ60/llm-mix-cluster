# Silica Cluster — Improvement Plan (post-Phase-0)

Generated from the project review of `bfd3e32` / `main` (pushed 2026-12-23).
This is the working document for fixing every flaw raised in the review.
Work order: P0 (security/auth/test gaps) → P1 (observability/ops/structure) → P2 (strategic/TLS/U2).

Each item has: flaw, evidence (file:line), verification, status, and owner-agnostic next step.

---

## P0 — do now (security gaps, untested auth paths, unbounded state)

### P0-1: S1+A2 — Restrict device-token scope; worker tokens must be least-privilege

**Flaw.** `is_admin_path` (`silica-core/src/auth.rs:56-58`) gates only `/api/pairing/devices*`. Every paired phone (`sil_dev_` device token) can `POST /api/engine/reload`, `/api/models/activate`, `/api/engine/stop`, `/api/cache/clear`, `PUT /api/settings`, and call any future endpoint. A lost phone = full master compromise until manual revocation. Contradicts `docs/TLS_AND_SCOPED_TOKENS.md §2.2`.

**Evidence.**
- `silica-core/src/auth.rs:56-58` — `is_admin_path` returns true only for pairing device endpoints.
- `silica-core/src/routes/cluster.rs:342` — `Extension(identity)` exists but `identity.grant` is only used in `is_admin_path`.
- `silica-core/src/main.rs:363,370,393,399,301-302` — state-changing routes reachable by any bearer.
- `silica-core/src/device_tokens.rs` — `DeviceRecord.scope` field exists but scopes are `device`/`admin` only; no worker-specific scopes.

**Required change.**
1. Split `AuthGrant::Device` into checked scopes: a device token may touch `/api/pairing/devices/:id` (its own), `/api/pairing/claim`, `/health`, `/api/cluster/beacon`, blob-read paths, and nothing else. Admin (`CLUSTER_API_TOKEN` or `admin`-scoped device token) owns everything else.
2. Add `AuthIdentity.scope` to `AuthGrant` semantics: introduce `AuthScope { Admin, Worker }` or extend `AuthGrant` with scope field.
3. `post_worker_control` continues to be reachable because it's worker-control auth (`sil_wctl_`) on the *worker side*, not master API — clarify: worker calls `post_worker_control` internally from `clusterd` (state-to-state), not via bearer auth on the master HTTP API. The master's own data-plane endpoints for worker registration remain device-scope.

**Verification.**
- `cargo test --locked` — new unit test: device token gets `403` on `/api/engine/reload`, `403` on `/api/models/activate`, `200` on `/health`, `200` on `/api/pairing/devices/:self`.
- Python E2E: pair device, attempt reload with device token → assert `403`.

**Status.** DONE (2026-12-23).
- `silica-core/src/auth.rs`: added `is_worker_allowed_path`; `authenticate_bearer` returns `Forbidden` for device tokens on non-worker paths; Forbidden error message generalized.
- `silica-core/src/main.rs`: pairing-claim test now asserts device token reaches `/api/cluster/nodes/register` (worker surface) and is `Forbidden` on `/api/cluster/state` + `/api/pairing/devices`.
- Gates: `cargo test --locked` **161/161**, `cargo fmt --check` clean, `cargo clippy -D warnings` clean.
**Order.** First P0 item (complete).

---

### P0-2: S2+T1 — Auth-enabled E2E harness coverage (highest-value test gap)

**Flaw.** CI `python-e2e` (`ci.yml:319-341`) launches `clusterd` with no `CLUSTER_API_TOKEN`. The TS harness (`clusterdHarness.ts:135-144`) spreads `...process.env` and never sets one. Result: *every* 401/403, bearer check, device-token verify, admin-gate is unit-tested only. A regression silently disabling enforcement passes all gates. Bonus: `...process.env` leaks ambient `CLUSTER_API_TOKEN` into TS tests.

**Evidence.**
- `.github/workflows/ci.yml:321-323` — `CLUSTER_SECRET: clusterd-default-hmac-key`, no `CLUSTER_API_TOKEN`.
- `src/__tests__/helpers/clusterdHarness.ts:135-144` — `...process.env`, no auth normalization.

**Required change.**
1. Add `tests/test_auth_e2e.py`: starts throwaway clusterd on ephemeral port with `CLUSTER_API_TOKEN`, exercises the pairing/data-plane/admin matrix (401 without token, device token → worker surface only / 403 on admin + device mgmt, admin → everything, revoke → 401).
2. TS harness: normalize auth env vars explicitly (`CLUSTER_API_TOKEN` unset by default unless `extraEnv` provides it).
3. Wire `test_auth_e2e.py` into CI `python-e2e` job (auto-discovered by `unittest discover`).

**Verification.**
- `python -m unittest tests.test_auth_e2e -v` — 4/4 pass against live clusterd.
- TS `npm test` still passes with unset/ambient `CLUSTER_API_TOKEN`.

**Status.** DONE. 
- tests/test_auth_e2e.py: 4/4 pass against live clusterd.
- clusterdApi.test.ts: updated scoped-auth test for least-privilege (device token → /api/cluster/hardware 200, /api/cluster/state 403).
- clusterdHarness.ts: strips ambient CLUSTER_API_TOKEN so auth is opt-in via extraEnv.
- npm test: 159/159 pass.
**Order.** Second P0 item (complete).

---

### P0-3: T2 — Unit-test `provision_worker_tokens` (the helper every fleet script depends on)

**Flaw.** `tests/cluster_test_lib.py:270` `provision_worker_tokens` is used by `benchmark_local_models.py`, `verify_two_android_nodes.py`, `deploy_android_fleet.ps1`, `setup_android_node.ps1/.sh` — zero unit tests. A stub-server test (QR parse, claim success, 429 backoff, missing-token error) locks down the fragile part of the token rollout.

**Evidence.**
- `tests/cluster_test_lib.py:270-328` — helper has no tests.
- Scripts call it but none assert its behavior.

**Required change.**
1. Add `tests/test_provision_worker_tokens.py` using `http.server.ThreadingHTTPServer` stubs for `/api/network/wifi-direct/qr` and `/api/pairing/claim`.
   - Success path returns `(device_token, worker_control_token)`.
   - Missing `pairingCode` → raises.
   - Non-ok claim → raises.
   - `429` → retries after wait window (mock `time.sleep` to keep fast).
   - Label passed through to claim body.
2. Wire into `python-e2e` CI subset (`-v` run list).

**Verification.**
- `python -m unittest tests.test_provision_worker_tokens -v` — all stub cases pass, no network, no master.
- Stub server returns deterministic pairing codes; `429` retry counted.

**Status.** NOT STARTED.
**Order.** Third P0 item.

---

### P0-4: S4+P1 — `devices.json` cap, O(1) lookup, eviction of revoked/stale entries

**Flaw.** `DeviceTokenStore.verify()` (`device_tokens.rs:336-366`) linear-scans every device under a **write lock** on every authenticated request; revoked records are never removed (`device_tokens.rs:347` skip-forever); no cap, no TTL, no eviction. Fleet scripts add devices per phone per run — O(n) hot path with unbounded growth.

**Evidence.**
- `silica-core/src/device_tokens.rs:345-364` — `for rec in guard.devices.iter_mut()` linear scan under `write()`.
- `silica-core/src/device_tokens.rs:347` — `if rec.revoked { continue; }` (tombstone forever).
- `silica-core/src/device_tokens.rs` — no `MAX_DEVICES`, no prune logic, no TTL.

**Required change.**
1. Replace `Vec<DeviceRecord>` with `HashMap<String, DeviceRecord>` keyed by `device_id` → O(1) `verify`.
2. Add `MAX_ACTIVE_DEVICES` (e.g., 1024); on overflow evict oldest revoked, then oldest stale by `last_used_at_s`.
3. `revoke()` sets `revoked=true` + `revoked_at_s`; background prune (or eager on-write) removes revoked older than TTL (e.g., 30 days).
4. `verify()` takes read lock for lookup; write lock only for debounced `last_used_at_s` persist (already debounced).

**Verification.**
- Existing `device_tokens.rs` unit tests still pass (binding/revocation/rotation/persistence/redaction).
- New bench/unit: 10k devices, `verify()` latency bounded; revoked records pruned after TTL.

**Status.** NOT STARTED.
**Order.** Fourth P0 item.

---

### P0-5 (defer to P1 if time) — Device-token idle TTL + audit log

**Flaw.** Tokens never expire (`device_tokens.rs` has `last_used_at_s` but no TTL policy). Revokes/rotates/401s leave no record (`audit` — none).

**Required change.** Add admin-configurable `device_idle_ttl_days` (default 90); `verify()` skips tokens idle past TTL and marks them `stale` for prune. Append-only `audit.json` (actor, action, target, ts, ip) written for revoke/rotate/claim/401.

**Status.** NOT STARTED. P1 candidate.

---

## P1 — this quarter (observability, ops, structure)

### P1-1: O1 — `/metrics` + structured JSON logging + ring-buffer log API
### P1-2: O2 — `/health` readiness split (`ready: bool`, `degraded_reasons[]`)
### P1-3: O3 — `DeviceRecord` schema version + migration path
### P1-4: O4 — worker min/max supported protocol-version enforcement on register
### P1-5: A1 — `RpcService.kt` decomposition round 2 (intent parsing, control auth, notify blob)
### P1-6: T3 — fuzz targets for handshake decode + GGUF header
### P1-7: A6 — axum 0.8 / getrandom 0.3 / Node alignment
### P1-8: S6 — scope Android `network_security_config.xml` cleartext to loopback/paired masters

---

## P2 — strategic (TLS milestones, HA, docs, UX)

### P2-1: TLS Milestone B (SPKI pinning), C (strict cleartext)
### P2-2: v12 per-device HMAC keys (S3)
### P2-3: Master failure model doc → HA decision
### P2-4: `silica doctor`, SECURITY.md + OSS templates, API reference

---

## Implementation rule

Implement **one P0 item at a time**, in order P0-1 → P0-2 → P0-3 → P0-4. After each item:
1. Re-run affected gates (`cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --locked`, `npm run lint`, `npm test`, `npm run build`, Python CI-safe subset).
2. Update `docs/PROJECT_IMPROVEMENT_PLAN.md` status fields.
3. Commit locally; push only when user approves.
