# NEON tok/s Baseline (reference phones)

Baseline for the future Vulkan spike: the sustained tok/s the current ARM NEON
path delivers on each reference phone, measured with `gpuOffloadLayers=0`.

## Reference phones

| Serial | Device | SoC / GPU | Vulkan |
| --- | --- | --- | --- |
| `RZCT810AMVV` | Samsung SM-G990E | Mali-G78 (no i8mm) | 1.1 |
| `ab52c291` | Redmi Note 7 Pro | Adreno 612 | 1.1 |

Both register over `adb reverse`/`adb forward` and fall back to ARM NEON
(Vulkan 1.2 gate rejects their 1.1 drivers).

## Capture

Prerequisites: phones attached (`adb devices` shows both as `device`), a GGUF
model available, master not already running.

```bash
python3 scripts/capture_neon_baseline.py \
    --model-dir /path/to/models \
    --serial RZCT810AMVV --serial ab52c291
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
  "reference_serials": ["RZCT810AMVV", "ab52c291"]
}
```

The Vulkan spike (Step 2) must beat these numbers on the same model and
prompt to justify flipping `SILICA_VULKAN_RPC`.

## Status

Not yet captured: requires the physical reference phones, which are not
available in this environment. Run the command above on a machine with both
phones attached to populate `reports/neon-baseline.json`.
```