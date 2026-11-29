# Local GGUF Cluster Performance Report

Generated: 2026-11-29T14:23:11+05:30

## Environment

- Host: win32 ALOJYOTI
- CPU: AMD64 Family 25 Model 80 Stepping 0, AuthenticAMD (16 logical cores)
- RAM: 32094 MB total / 24422 MB available
- GPU: NVIDIA GeForce RTX 3050 Laptop GPU (4096 MB VRAM)
- llama-server: C:\Users\alojy\AppData\Local\Microsoft\WinGet\Packages\ggml.llamacpp_Microsoft.Winget.Source_8wekyb3d8bbwe\llama-server.EXE
- Registered workers: 2
  - android-samsung-sm-g990e-r9s @ :55002 — RTT 22.2 ms, 121 Mb/s, loss 0.0%
  - android-samsung-sm-x216b-gta9p @ :55001 — RTT 15.8 ms, 108 Mb/s, loss 0.0%

## Models discovered

| Model | Size (MB) | Arch | Params (B) | Layers | Context | KV quant | mmproj |
| --- | ---: | --- | ---: | ---: | ---: | --- | --- |
| Ternary-Bonsai-2.5-27B | 7546 | Dense/qwen35 | 13.64 | 65 | 262144 | q8_0 | no |
| Src | 14381 | MoE/inkling2_loop | 26.00 | 24 | 1048576 | - | no |

## Ternary-Bonsai-2.5-27B

Path: `C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf`

| Config | Context | KV | NGL | Load (s) | TTFT (s) | Tok/s (measured) | Est. tok/s (planner) | Tier | Coverage | Handoff (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| g16-q8-4k | 4096 | q8_0 | 16 | 10.4 | None | 3.67 | 20.3 | S | 100.0% | 74.7 |
| g16-q4-4k | 4096 | q4_0 | 16 | 5.95 | None | 3.61 | 20.0 | S | 100.0% | 35.9 |
| g16-f16-4k | 4096 | f16 | 16 | 5.72 | None | 3.91 | 20.3 | S | 100.0% | 49.8 |
| g8-q8-8k | 8192 | q8_0 | 8 | 5.28 | None | 3.33 | 20.0 | S | 100.0% | 34.5 |
| cpu-q8-4k | 4096 | q8_0 | 0 | 4.72 | None | 3.07 | 19.9 | S | 100.0% | 16.4 |
| g16-q8-16k | 16384 | q8_0 | 16 | 6.17 | None | 3.69 | 19.9 | S | 100.0% | 19.4 |

### g16-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.9,2.9,4.2`
- KV cache total: 460.4 MB; safe pool: 23185 MB; model need: 15202 MB
- Measured runs: [{"elapsed_s": 17.605, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.64, "text": ""}, {"elapsed_s": 17.31, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.7, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.339, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.69}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.9%, KV 425.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.5, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 14.2 MB, RTT 23.2 ms, 120 Mb/s, loss 0.0%, score 2.8, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.2%, KV 21.2 MB, RTT 12.9 ms, 118 Mb/s, loss 0.0%, score 4.7, handoffs 1)

### g16-q4-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q4_0 -ctv q4_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 91.5,4.3,4.2`
- KV cache total: 243.8 MB; safe pool: 23671 MB; model need: 14986 MB
- Measured runs: [{"elapsed_s": 17.91, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.57, "text": ""}, {"elapsed_s": 17.543, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.65, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.566, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.64}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L58 (59L, 91.5%, KV 221.3 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 91.8, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L62–L64 (3L, 4.3%, KV 11.3 MB, RTT 7.2 ms, 136 Mb/s, loss 0.0%, score 4.0, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L59–L61 (3L, 4.2%, KV 11.3 MB, RTT 9.6 ms, 132 Mb/s, loss 0.0%, score 4.3, handoffs 1)

### g16-f16-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk f16 -ctv f16 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.8,2.9,4.2`
- KV cache total: 866.7 MB; safe pool: 22780 MB; model need: 15609 MB
- Measured runs: [{"elapsed_s": 16.376, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.91, "text": ""}, {"elapsed_s": 16.357, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.91, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 16.302, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.93}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.8%, KV 800.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 91.9, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 26.7 MB, RTT 14.3 ms, 136 Mb/s, loss 0.0%, score 3.5, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.2%, KV 40.0 MB, RTT 9.5 ms, 129 Mb/s, loss 0.0%, score 4.6, handoffs 1)

### g8-q8-8k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 8192 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 8 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 91.5,4.3,4.2`
- KV cache total: 920.8 MB; safe pool: 22146 MB; model need: 15663 MB
- Measured runs: [{"elapsed_s": 19.166, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.34, "text": ""}, {"elapsed_s": 19.286, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.32, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 19.21, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.33}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L58 (59L, 91.5%, KV 835.8 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.0, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L62–L64 (3L, 4.3%, KV 42.5 MB, RTT 7.6 ms, 112 Mb/s, loss 0.0%, score 4.1, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L59–L61 (3L, 4.2%, KV 42.5 MB, RTT 8.4 ms, 137 Mb/s, loss 0.0%, score 3.9, handoffs 1)

### cpu-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 0 -t 8 --jinja --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002 --tensor-split 95.7,4.3`
- KV cache total: 460.4 MB; safe pool: 20411 MB; model need: 15202 MB
- Measured runs: [{"elapsed_s": 20.886, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.06, "text": ""}, {"elapsed_s": 20.837, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.07, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 21.173, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.02}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L61 (62L, 95.7%, KV 439.2 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 95.8, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L0–L0 (0L, 0.0%, KV 0.0 MB, RTT 8.1 ms, 131 Mb/s, loss 0.0%, score 0.0, handoffs 0)
  - samsung SM-G990E (Android) (Worker): L62–L64 (3L, 4.3%, KV 21.2 MB, RTT 7.1 ms, 86 Mb/s, loss 0.0%, score 4.2, handoffs 1)

### g16-q8-16k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 16384 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002 --tensor-split 95.7,4.3`
- KV cache total: 1841.7 MB; safe pool: 20152 MB; model need: 16584 MB
- Measured runs: [{"elapsed_s": 17.347, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.69, "text": ""}, {"elapsed_s": 17.376, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.68, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.494, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.66}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L61 (62L, 95.7%, KV 1756.7 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 96.0, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L62–L64 (3L, 4.3%, KV 85.0 MB, RTT 9.0 ms, 151 Mb/s, loss 0.0%, score 4.0, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L0–L0 (0L, 0.0%, KV 0.0 MB, RTT 8.9 ms, 134 Mb/s, loss 0.0%, score 0.0, handoffs 0)

## Src

Path: `C:\Users\alojy\Downloads\Inkling-2-Mini-Uncensored-AD-IQ4_XS.gguf`

| Config | Context | KV | NGL | Load (s) | TTFT (s) | Tok/s (measured) | Est. tok/s (planner) | Tier | Coverage | Handoff (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| g16-q8-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g16-q4-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g16-f16-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g8-q8-8k | - | - | - | - | - | ERROR | - | - | - | - |
| cpu-q8-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g16-q8-16k | - | - | - | - | - | ERROR | - | - | - | - |

### g16-q8-4k

FAILED: llama-server did not become healthy: <urlopen error timed out>

### g16-q4-4k

FAILED: llama-server did not become healthy: <urlopen error timed out>

### g16-f16-4k

FAILED: llama-server did not become healthy: <urlopen error timed out>

### g8-q8-8k

FAILED: llama-server did not become healthy: <urlopen error timed out>

### cpu-q8-4k

FAILED: llama-server did not become healthy: <urlopen error timed out>

### g16-q8-16k

FAILED: llama-server did not become healthy: <urlopen error timed out>

## Notes

- Android workers in this configuration run the embedded handshake-only responder (`EXTRA_FORCE_EMBEDDED_RPC`); link RTT, bandwidth and loss are measured, but ggml RPC opcode dispatch/inference is not wired yet. Layer placement is computed by `clusterd`, while token generation executes on the host master.
- Context is not split into independent windows. Stock llama.cpp keeps one KV context; KV cache is resident on the node owning each layer and the planner sizes `-c` from the safe memory pool.
- Tokens/s is measured from three identical low-temperature prompts per config after one warmup; TTFT comes from a separate streaming run.
