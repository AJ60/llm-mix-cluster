# Local GGUF Cluster Performance Report

Generated: 2026-11-29T14:50:39+05:30

## Environment

- Host: win32 ALOJYOTI
- CPU: AMD64 Family 25 Model 80 Stepping 0, AuthenticAMD (16 logical cores)
- RAM: 32094 MB total / 25480 MB available
- GPU: NVIDIA GeForce RTX 3050 Laptop GPU (4096 MB VRAM)
- llama-server: C:\Users\alojy\AppData\Local\Microsoft\WinGet\Packages\ggml.llamacpp_Microsoft.Winget.Source_8wekyb3d8bbwe\llama-server.EXE
- Registered workers: 2
  - android-samsung-sm-x216b-gta9p @ :55001 — RTT 17.2 ms, 105 Mb/s, loss 0.0%
  - android-samsung-sm-g990e-r9s @ :55002 — RTT 15.5 ms, 88 Mb/s, loss 0.0%

## Models discovered

| Model | Size (MB) | Arch | Params (B) | Layers | Context | KV quant | mmproj |
| --- | ---: | --- | ---: | ---: | ---: | --- | --- |
| Ternary-Bonsai-2.5-27B | 7546 | Dense/qwen35 | 13.64 | 65 | 262144 | q8_0 | no |
| Src | 14381 | MoE/inkling2_loop | 26.00 | 24 | 1048576 | q8_0 | no |

## Ternary-Bonsai-2.5-27B

Path: `C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf`

| Config | Context | KV | NGL | Load (s) | TTFT (s) | Tok/s (measured) | Est. tok/s (planner) | Tier | Coverage | Handoff (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| g16-q8-4k | 4096 | q8_0 | 16 | 9.81 | None | 3.62 | 20.3 | S | 100.0% | 64.0 |
| g16-q4-4k | 4096 | q4_0 | 16 | 5.75 | None | 3.69 | 20.6 | S | 100.0% | 65.3 |
| g16-f16-4k | 4096 | f16 | 16 | 6.07 | None | 3.81 | 20.3 | S | 100.0% | 61.1 |
| g8-q8-8k | 8192 | q8_0 | 8 | 5.91 | None | 3.31 | 20.3 | S | 100.0% | 61.7 |
| cpu-q8-4k | 4096 | q8_0 | 0 | 4.7 | None | 3.65 | 20.6 | S | 100.0% | 75.5 |
| g16-q8-16k | 16384 | q8_0 | 16 | 5.78 | None | 3.68 | 20.3 | S | 100.0% | 69.2 |

### g16-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.9,2.9,4.2`
- KV cache total: 460.4 MB; safe pool: 24368 MB; model need: 15202 MB
- Measured runs: [{"elapsed_s": 17.749, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.61, "text": ""}, {"elapsed_s": 17.636, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.63, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.581, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.64}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.9%, KV 425.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.8, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 14.2 MB, RTT 18.2 ms, 128 Mb/s, loss 0.0%, score 3.0, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.2%, KV 21.2 MB, RTT 12.6 ms, 112 Mb/s, loss 0.0%, score 4.2, handoffs 1)

### g16-q4-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q4_0 -ctv q4_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 94.3,2.9,2.8`
- KV cache total: 243.8 MB; safe pool: 24391 MB; model need: 14986 MB
- Measured runs: [{"elapsed_s": 17.381, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.68, "text": ""}, {"elapsed_s": 17.261, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.71, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.304, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.7}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L60 (61L, 94.3%, KV 228.8 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.9, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 7.5 MB, RTT 14.9 ms, 101 Mb/s, loss 0.0%, score 3.3, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L61–L62 (2L, 2.8%, KV 7.5 MB, RTT 16.5 ms, 104 Mb/s, loss 0.0%, score 3.8, handoffs 1)

### g16-f16-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk f16 -ctv f16 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.8,2.9,4.2`
- KV cache total: 866.7 MB; safe pool: 24252 MB; model need: 15609 MB
- Measured runs: [{"elapsed_s": 16.845, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.8, "text": ""}, {"elapsed_s": 16.713, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.83, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 16.874, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.79}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.8%, KV 800.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.6, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 26.7 MB, RTT 16.0 ms, 114 Mb/s, loss 0.0%, score 3.2, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.2%, KV 40.0 MB, RTT 13.2 ms, 96 Mb/s, loss 0.0%, score 4.2, handoffs 1)

### g8-q8-8k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 8192 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 8 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.8,2.9,4.2`
- KV cache total: 920.8 MB; safe pool: 24117 MB; model need: 15663 MB
- Measured runs: [{"elapsed_s": 19.377, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.3, "text": ""}, {"elapsed_s": 19.331, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.31, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 19.377, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.3}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.8%, KV 850.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.6, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 28.3 MB, RTT 16.9 ms, 90 Mb/s, loss 0.0%, score 3.1, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.2%, KV 42.5 MB, RTT 12.5 ms, 111 Mb/s, loss 0.0%, score 4.3, handoffs 1)

### cpu-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 0 -dev none -t 8 --jinja --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 94.3,2.9,2.8`
- KV cache total: 460.4 MB; safe pool: 24566 MB; model need: 15202 MB
- Measured runs: [{"elapsed_s": 17.55, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.65, "text": ""}, {"elapsed_s": 17.555, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.65, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.591, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.64}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L60 (61L, 94.3%, KV 432.1 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 93.4, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 14.2 MB, RTT 15.5 ms, 105 Mb/s, loss 0.0%, score 3.2, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L61–L62 (2L, 2.8%, KV 14.2 MB, RTT 20.9 ms, 96 Mb/s, loss 0.0%, score 3.4, handoffs 1)

### g16-q8-16k

- CLI: `-m C:\Users\alojy\Downloads\Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf --host 127.0.0.1 --port 8080 -c 16384 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 92.8,2.9,4.3`
- KV cache total: 1841.7 MB; safe pool: 23914 MB; model need: 16584 MB
- Measured runs: [{"elapsed_s": 17.417, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.67, "text": ""}, {"elapsed_s": 17.395, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.68, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 17.4, "completion_tokens": 64, "prompt_tokens": 64, "tokens_per_s": 3.68}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 92.8%, KV 1700.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 92.9, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L63–L64 (2L, 2.9%, KV 56.7 MB, RTT 18.3 ms, 111 Mb/s, loss 0.0%, score 3.1, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L60–L62 (3L, 4.3%, KV 85.0 MB, RTT 15.1 ms, 116 Mb/s, loss 0.0%, score 4.0, handoffs 1)

## Src

Path: `C:\Users\alojy\Downloads\Inkling-2-Mini-Uncensored-AD-IQ4_XS.gguf`

| Config | Context | KV | NGL | Load (s) | TTFT (s) | Tok/s (measured) | Est. tok/s (planner) | Tier | Coverage | Handoff (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| g16-q8-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g16-q4-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g16-f16-4k | - | - | - | - | - | ERROR | - | - | - | - |
| g8-q8-8k | - | - | - | - | - | ERROR | - | - | - | - |
| cpu-q8-4k | 4096 | q8_0 | 0 | 13.06 | None | 7.92 | 53.3 | A | 88.6% | 45.3 |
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

- CLI: `-m C:\Users\alojy\Downloads\Inkling-2-Mini-Uncensored-AD-IQ4_XS.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 -ngl 0 -dev none -t 8 --jinja --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none -ot .ffn_.*_exps.=CPU --rpc 127.0.0.1:55002,127.0.0.1:55001 --tensor-split 86.8,4.4,8.8`
- KV cache total: 459.0 MB; safe pool: 18049 MB; model need: 15315 MB
- Measured runs: [{"elapsed_s": 8.053, "completion_tokens": 64, "prompt_tokens": 26, "tokens_per_s": 7.95, "text": ""}, {"elapsed_s": 8.102, "completion_tokens": 64, "prompt_tokens": 26, "tokens_per_s": 7.9, "text": ""}]
- Stream: {"ttft_s": null, "total_s": 8.067, "completion_tokens": 64, "prompt_tokens": 26, "tokens_per_s": 7.93}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L20 (21L, 86.8%, KV 401.6 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 88.3, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L23–L23 (1L, 4.4%, KV 19.1 MB, RTT 11.4 ms, 75 Mb/s, loss 0.0%, score 5.2, handoffs 1)
  - samsung SM-X216B (Android) (Worker): L21–L22 (2L, 8.8%, KV 38.3 MB, RTT 10.5 ms, 124 Mb/s, loss 0.0%, score 6.6, handoffs 1)

### g16-q8-16k

FAILED: llama-server did not become healthy: <urlopen error timed out>

## Notes

- Android workers in this configuration run the embedded handshake-only responder (`EXTRA_FORCE_EMBEDDED_RPC`); link RTT, bandwidth and loss are measured, but ggml RPC opcode dispatch/inference is not wired yet. Layer placement is computed by `clusterd`, while token generation executes on the host master.
- Context is not split into independent windows. Stock llama.cpp keeps one KV context; KV cache is resident on the node owning each layer and the planner sizes `-c` from the safe memory pool.
- Tokens/s is measured from three identical low-temperature prompts per config after one warmup; TTFT comes from a separate streaming run.
