# NEON tok/s Baseline (reference phones)

Baseline for the future Vulkan spike: the sustained tok/s the current ARM NEON
path delivers on each reference phone, measured with `gpuOffloadLayers=0`.

## Reference phones

| Reference Class | Device Profile | SoC / GPU | Vulkan |
| --- | --- | --- | --- |
| `<ANDROID_SERIAL_1>` | Reference Android 16 Octa-Core (Flagship Class) | Mali-G78 (ARMv8.2+dotp+fp16, no i8mm) | 1.1 |
| `<ANDROID_SERIAL_2>` | Reference Android 10/11 Mid-Range Class | Adreno 612 (ARMv8.2+dotp) | 1.1 |

Both register over `adb reverse`/`adb forward` and fall back to ARM NEON
(Vulkan 1.2 gate rejects their 1.1 drivers).

## Capture

Prerequisites: phones attached (`adb devices` shows both as `device`), a GGUF
model available, master not already running.

```bash
python3 scripts/capture_neon_baseline.py \
    --model-dir /path/to/models \
    --serial <ANDROID_SERIAL_1> --serial <ANDROID_SERIAL_2>
```

The wrapper runs `scripts/benchmark_local_models.py` with the `cpu-q8-4k`
config (NEON, `gpuOffloadLayers=0`) and writes `reports/neon-baseline.json`:

```json
{
  "generated_at": "...",
  "config": "cpu-q8-4k",
  "gpu_offload_layers": 0,
  "workers": [
    { "label": "...", "tok_per_s": 0.0, "estimated_tok_per_s": 0.0, "allocated_layers": 0, "model": "..." }
  ],
  "reference_serials": ["<ANDROID_SERIAL_1>", "<ANDROID_SERIAL_2>"]
}
```

The Vulkan spike (Step 2) must beat these numbers on the same model and
prompt to justify flipping `SILICA_VULKAN_RPC`.

## Status

Requires at least one physical Android handset attached (`adb devices`). Run the command above on a machine with phones attached to populate `reports/neon-baseline.json`, and see `docs/BENCHMARKS_AND_TESTS.md` for sanitized baseline methodology.
```