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
BASE_PORT="${BASE_RPC_PORT:-50055}"
MASTER_PORT="${MASTER_PORT:-3000}"
MASTER_URL="http://127.0.0.1:${MASTER_PORT}"

json_encode_claim() {
    local code="$1" label="$2"
    if command -v python3 >/dev/null 2>&1; then
        python3 -c 'import json, sys; print(json.dumps({"code": sys.argv[1], "label": sys.argv[2]}))' "$code" "$label"
    elif command -v jq >/dev/null 2>&1; then
        jq -nc --arg code "$code" --arg label "$label" '{code: $code, label: $label}'
    else
        echo "[ERROR] python3 or jq is required to encode pairing claim JSON safely" >&2
        return 1
    fi
}

json_get_field() {
    local json_input="$1" path="$2"
    if command -v python3 >/dev/null 2>&1; then
        printf '%s' "$json_input" | python3 -c '
import json, sys
try:
    cur = json.load(sys.stdin)
except Exception:
    sys.exit(0)
for key in sys.argv[1].split("."):
    if isinstance(cur, dict):
        cur = cur.get(key)
    else:
        cur = None
        break
if cur is not None:
    print(cur)
' "$path"
    elif command -v jq >/dev/null 2>&1; then
        printf '%s' "$json_input" | jq -r ".${path} // empty"
    else
        echo "[ERROR] python3 or jq is required to parse pairing JSON safely" >&2
        return 1
    fi
}

provision_worker_tokens() {
    local label="$1"
    local auth_args=()
    if [ -n "${CLUSTER_API_TOKEN:-}" ]; then
        auth_args=(-H "Authorization: Bearer ${CLUSTER_API_TOKEN}")
    fi
    local qr code claim_body claim_raw http_code attempt
    if ! qr=$(curl -fsS "${auth_args[@]}" "${MASTER_URL}/api/network/wifi-direct/qr"); then
        echo "[ERROR] Failed to issue pairing QR from ${MASTER_URL} (is the master running?)" >&2
        return 1
    fi
    code=$(json_get_field "$qr" "qr.pairingCode")
    if [ -z "$code" ]; then
        echo "[ERROR] Master QR response did not include a pairing code" >&2
        return 1
    fi
    claim_body=$(json_encode_claim "$code" "$label")
    # Claim is public but rate-limited to 10 claims/min per source IP (wall-clock
    # minute bucket), so back off past the window on HTTP 429.
    for attempt in 1 2 3; do
        claim_raw=$(curl -sS -w $'\n%{http_code}' -X POST "${MASTER_URL}/api/pairing/claim" \
            -H "Content-Type: application/json" \
            -d "$claim_body") || claim_raw=$'\n000'
        http_code="${claim_raw##*$'\n'}"
        claim="${claim_raw%$'\n'*}"
        DEVICE_TOKEN=$(json_get_field "$claim" "deviceToken")
        WORKER_CONTROL_TOKEN=$(json_get_field "$claim" "workerControlToken")
        HMAC_KEY=$(json_get_field "$claim" "hmacKey")
        if [ "$http_code" = "200" ] && [ -n "$DEVICE_TOKEN" ] && [ -n "$WORKER_CONTROL_TOKEN" ]; then
            return 0
        fi
        if [ "$http_code" = "429" ]; then
            if [ "$attempt" -lt 3 ]; then
                echo "[WARN] Pairing claim rate-limited (HTTP 429); waiting for the per-minute window..." >&2
                sleep 30
                continue
            fi
        fi
        echo "[ERROR] Pairing claim failed (HTTP ${http_code}): ${claim:-no response}" >&2
        return 1
    done
    echo "[ERROR] Pairing claim kept rate-limiting after retries" >&2
    return 1
}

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

pick_free_port() {
    local target="$1"
    local base="$2"
    shift 2
    local used="$*"
    local app_uid=""
    app_uid=$(adb -s "$target" shell dumpsys package "$PKG" 2>/dev/null | sed -n 's/.*\(userId\|appId\)=\([0-9][0-9]*\).*/\2/p' | head -n1 || true)
    local busy=""
    busy=$(adb -s "$target" shell "cat /proc/net/tcp /proc/net/tcp6" 2>/dev/null | awk -v au="$app_uid" '
        NR>1 && $1!="sl" && NF>=8 {
            st = strtonum("0x"$4)
            if (and(st, 15) == 10) {
                n = split($2, a, ":")
                p = strtonum("0x"a[n])
                u = $8 + 0
                if (p > 0 && (au == "" || u != au + 0)) print p
            }
        }' || true)
    local cand
    for ((cand=base; cand<=base+80; cand++)); do
        local g=$((cand + 1000))
        local h=$((cand + 2000))
        local hit=0
        for p in $cand $g $h; do
            if grep -qw "$p" <<<"$used $busy"; then
                hit=1
                break
            fi
        done
        if [ "$hit" -eq 0 ]; then
            echo "$cand"
            return
        fi
    done
    echo "[ERROR] No free ADB port triple found on device $target in range $base..$((base + 80))" >&2
    return 1
}

USED_PORTS=""
IDX=0
for HW_SERIAL in "${ORDERED_TARGETS[@]}"; do
    TARGET="${SERIAL_MAP[$HW_SERIAL]}"
    CTRL_PORT=$(pick_free_port "$TARGET" "$BASE_PORT" "$USED_PORTS")
    GGML_PORT=$((CTRL_PORT + 1000))
    HTTP_PORT=$((CTRL_PORT + 2000))
    USED_PORTS="$USED_PORTS $CTRL_PORT $GGML_PORT $HTTP_PORT"
    echo "[OK] Provisioning Android device #$IDX ($HW_SERIAL via $TARGET): v11=$CTRL_PORT ggml=$GGML_PORT http=$HTTP_PORT"

    adb -s "$TARGET" shell "settings put global settings_enable_monitor_phantom_procs false" >/dev/null 2>&1 || true
    adb -s "$TARGET" shell "pkill -9 -f com.silica.cluster.WorkerNode 2>/dev/null; rm -f /data/local/tmp/silica_worker.dex 2>/dev/null" || true

    adb -s "$TARGET" reverse "tcp:$MASTER_PORT" "tcp:$MASTER_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$CTRL_PORT" "tcp:$CTRL_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$GGML_PORT" "tcp:$GGML_PORT" >/dev/null
    adb -s "$TARGET" forward "tcp:$HTTP_PORT" "tcp:$HTTP_PORT" >/dev/null

    adb -s "$TARGET" shell am force-stop "$PKG" >/dev/null 2>&1 || true
    provision_worker_tokens "android:$TARGET"
    EXTRA_ARGS=(
        --ei extra_rpc_port "$CTRL_PORT"
        --ez extra_native_rpc true
        --ez extra_force_embedded_rpc false
        --es extra_cluster_secret "$SECRET"
        --es extra_api_token "$DEVICE_TOKEN"
        --es extra_worker_control_token "$WORKER_CONTROL_TOKEN"
    )
    if [ -n "${HMAC_KEY:-}" ]; then
        EXTRA_ARGS+=(--es extra_hmac_key "$HMAC_KEY")
    fi
    adb -s "$TARGET" shell am start -n "$ACTIVITY" "${EXTRA_ARGS[@]}" >/dev/null
    IDX=$((IDX + 1))
done

echo "[*] Provisioned $IDX Android worker node(s) with triple-port tunnels."
echo "=========================================================="
