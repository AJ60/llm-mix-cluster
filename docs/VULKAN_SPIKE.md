# Step 2: Vulkan Spike (nightly, measurement only)

Goal: determine whether the ggml-vulkan backend beats the ARM NEON path on the
reference phones. **Runtime enablement stays off (`SILICA_VULKAN_RPC=false`)
until a measured win exists.** This doc is the runbook; no code here flips the
default.

## Preconditions

- NEON baseline captured: `reports/neon-baseline.json` populated via
  `scripts/capture_neon_baseline.py` (see `docs/NEON_BASELINE.md`).
- Nightly CI now compiles with `-PsilicaWithVulkan=true` (`.github/workflows/ci.yml`),
  so the code path is known to build. This spike reuses that flag locally.

## 1. Build the Vulkan APK

```bash
export JAVA_HOME=$HOME/silica-toolchain/jdk
export ANDROID_HOME=$HOME/silica-toolchain/android-sdk
export PATH=$JAVA_HOME/bin:$PATH
echo "sdk.dir=${ANDROID_HOME}" > local.properties
./gradlew :app:assembleDebug --stacktrace -PsilicaWithVulkan=true
ls -l app/build/outputs/apk/debug/app-debug.apk
```

Record the APK size (bytes) — compare against the non-Vulkan build to quantify
the Vulkan payload cost.

## 2. Install on a Reference Phone

```bash
adb -s <ANDROID_SERIAL> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk
adb -s <ANDROID_SERIAL> reverse tcp:3000 tcp:3000
adb -s <ANDROID_SERIAL> shell am start -n com.aistudio.clusterlab.kxmpzq/com.example.service.RpcControlActivity
```

Confirm which device actually served (must read `GPU` for a win to be possible):

```bash
adb -s <ANDROID_SERIAL> logcat -s SilicaRpcService:D SilicaRpcNative:D | grep -m1 "ggml_rpc_device_type="
adb -s <ANDROID_SERIAL> logcat -s SilicaRpcService:D | grep -m1 "Vulkan probe:"
```

If the native line reports `CPU`, the spike is over for this phone — capture
the reason and stop (no measurement possible).

## 3. Measure tok/s

Run the existing benchmark against the phone with the Vulkan APK installed:

```bash
python3 scripts/benchmark_local_models.py \
    --model-dir /path/to/models \
    --output-dir reports/vulkan-spike \
    --limit 1
```

Extract the Vulkan config row (`dev_label` containing `Vulkan`) and the NEON
row (`cpu-q8-4k`) tok/s from `reports/vulkan-spike/local_model_benchmark_*.json`.
Compare against `reports/neon-baseline.json`.

## 4. Decision criteria

- **Win:** Vulkan tok/s >= 1.10x NEON tok/s on a Vulkan 1.2+ capable device **and** no
  thermal/crash regression, and APK size increase acceptable.
  -> Proceed to flip `SILICA_VULKAN_RPC` default and add a measurement gate.
- **No win / regression:** keep `SILICA_VULKAN_RPC=false`. Document the result
  in `CHANGELOG.md` and close the spike. The honesty gates already shipped stay.
- **Inconclusive (device reports CPU):** file the probe reason; revisit only if
  a driver update or header bump changes the gate.

## 5. Cleanup

- The spike does not change defaults; only measurement artifacts under `reports/`.
- Pinned tags in `CMakeLists.txt` (`vulkan-sdk-1.4.357.0`) must be bumped
  deliberately, not silently.
- Patch-landed assertions in `CMakeLists.txt` will fail the build if upstream
  ggml-vulkan changes shape — update patches consciously.
```