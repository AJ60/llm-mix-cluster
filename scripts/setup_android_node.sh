#!/usr/bin/env bash
# ==============================================================================
# scripts/setup_android_node.sh
# Triple-Port Android Worker Node Setup & Registration for Silica Cluster
# ==============================================================================
set -euo pipefail

echo "=========================================================="
echo "  Silica Cluster - Android Worker Node Automatic Setup    "
echo "=========================================================="

PKG="com.aistudio.clusterlab.kxmpzq"
ACTIVITY="$PKG/com.example.service.RpcControlActivity"
SECRET="${CLUSTER_SECRET:-clusterd-default-hmac-key}"
API_TOKEN="${CLUSTER_API_TOKEN:-}"
BASE_PORT="${BASE_RPC_PORT:-50055}"
MASTER_PORT="${MASTER_PORT:-3000}"

RAW_TARGETS=$(adb devices | awk 'NR>1 && $2=="device" {print $1}')
if [ -z "$RAW_TARGETS" ]; then
    echo "[ERROR] No authorized Android device connected via ADB!"
    exit 1
fi

# Deduplicate dual USB + wireless targets by get-serialno, preferring USB targets.
declare -A SERIAL_MAP=()
ORDERED_TARGETS=()
for TARGET in $RAW_TARGETS; do
    HW_SERIAL=$(adb -s "$TARGET" get-serialno 2>/dev/null | tr -d '\r' || echo "$TARGET")
    [ -z "$HW_SERIAL" ] && HW_SERIAL="$TARGET"
    if [[ -z "${SERIAL_MAP[$HW_SERIAL]+x}" ]] || { [[ "$TARGET" != *:* ]] && [[ "${SERIAL_MAP[$HW_SERIAL]}" == *:* ]]; }; then
        if [[ -z "${SERIAL_MAP[$HW_SERIAL]+x}" ]]; then
            ORDERED_TARGETS+=("$HW_SERIAL")
        fi
        SERIAL_MAP["$HW_SERIAL"]="$TARGET"
    fi
done

IDX=0
for HW_SERIAL in "${ORDERED_TARGETS[@]}"; do
    TARGET="${SERIAL_MAP[$HW_SERIAL]}"
    CTRL_PORT=$((BASE_PORT + IDX))
    GGML_PORT=$((CTRL_PORT + 1000))
    HTTP_PORT=$((CTRL_PORT + 2000))
    echo "[OK] Provisioning Android device #$IDX ($HW_SERIAL via $TARGET): v11=$CTRL_PORT ggml=$GGML_PORT http=$HTTP_PORT"

    adb -s "$TARGET" shell "settings put global settings_enable_monitor_phantom_procs false" >/dev/null 2>&1 || true
    adb -s "$TARGET" shell "pkill -9 -f com.silica.cluster.WorkerNode 2>/dev/null; rm -f /data/local/tmp/silica_worker.dex 2>/dev/null" || true

    adb -s "$TARGET" reverse "tcp:$MASTER_PORT" "tcp:$MASTER_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$CTRL_PORT" "tcp:$CTRL_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$GGML_PORT" "tcp:$GGML_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$HTTP_PORT" "tcp:$HTTP_PORT" >/dev/null

    adb -s "$TARGET" shell am force-stop "$PKG" >/dev/null 2>&1 || true
    EXTRA_ARGS=(
        --ei extra_rpc_port "$CTRL_PORT"
        --ez extra_native_rpc true
        --ez extra_force_embedded_rpc false
        --es extra_cluster_secret "$SECRET"
    )
    if [ -n "$API_TOKEN" ]; then
        EXTRA_ARGS+=(--es extra_api_token "$API_TOKEN")
    fi
    adb -s "$TARGET" shell am start -n "$ACTIVITY" "${EXTRA_ARGS[@]}" >/dev/null
    IDX=$((IDX + 1))
done

echo "[*] Provisioned $IDX Android worker node(s) with triple-port tunnels."
echo "=========================================================="
