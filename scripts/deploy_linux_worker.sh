#!/usr/bin/env bash
# =============================================================================
# scripts/deploy_linux_worker.sh
# Turnkey Linux Worker Node Build & Join Script for Silica Cluster.
# - Auto-detects NVIDIA CUDA / Vulkan / OpenBLAS and builds or runs `clusterd worker`
# - Connects to a Windows or Linux Master Coordinator over Ethernet/Wi-Fi LAN
# =============================================================================
set -euo pipefail

MASTER_ADDR="${1:-}"
RPC_PORT="${2:-50052}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${REPO_ROOT}"

echo "=============================================================================="
echo " Silica Cluster — Linux Worker Node Deployment"
echo "=============================================================================="

if command -v nvidia-smi >/dev/null 2>&1; then
  echo "[GPU] NVIDIA GPU detected:"
  nvidia-smi --query-gpu=name,memory.total,memory.free --format=csv,noheader
elif command -v vulkaninfo >/dev/null 2>&1; then
  echo "[GPU] Vulkan runtime detected."
else
  echo "[CPU] Running in CPU / OpenBLAS worker mode."
fi

# Build client dist/ if missing (required by rust-embed when compiling clusterd)
if [[ ! -f "${REPO_ROOT}/dist/index.html" ]]; then
  echo "[1/3] Building embedded client assets (npm run build:client)..."
  npm run build:client
fi

CLUSTERD_BIN="${REPO_ROOT}/silica-core/target/release/clusterd"
if [[ ! -x "${CLUSTERD_BIN}" ]]; then
  if command -v cargo >/dev/null 2>&1; then
    echo "[2/3] Compiling release clusterd binary..."
    cargo build --manifest-path "${REPO_ROOT}/silica-core/Cargo.toml" --release
  fi
fi

echo "[3/3] Launching Silica Linux Worker on RPC port ${RPC_PORT}..."
if [[ -z "${SILICA_WORKER_CONTROL_TOKEN:-}" ]]; then
  echo "[WARN] SILICA_WORKER_CONTROL_TOKEN is not set; non-loopback worker control listener refuses to start without it." >&2
fi
if [[ -z "${CLUSTER_SECRET:-}" || "${CLUSTER_SECRET}" == "clusterd-default-hmac-key" ]]; then
  echo "[WARN] CLUSTER_SECRET is default or empty; non-loopback worker mode will refuse it." >&2
fi
if [[ -x "${CLUSTERD_BIN}" ]]; then
  if [[ -n "${MASTER_ADDR}" ]]; then
    exec "${CLUSTERD_BIN}" worker --master "${MASTER_ADDR}" --bind 0.0.0.0 --rpc-port "${RPC_PORT}"
  else
    exec "${CLUSTERD_BIN}" worker --bind 0.0.0.0 --rpc-port "${RPC_PORT}"
  fi
else
  if [[ -n "${MASTER_ADDR}" ]]; then
    exec npx tsx bin/silica.ts run --master "http://${MASTER_ADDR}" --port "${RPC_PORT}"
  else
    exec npx tsx bin/silica.ts run --port "${RPC_PORT}"
  fi
fi
