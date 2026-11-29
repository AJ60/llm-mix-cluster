# Local GGUF Cluster Performance Report

Generated: 2026-11-29T11:36:10+05:30

## Environment

- Host: win32 ALOJYOTI
- CPU: AMD64 Family 25 Model 80 Stepping 0, AuthenticAMD (16 logical cores)
- RAM: 32094 MB total / 18636 MB available
- GPU: NVIDIA GeForce RTX 3050 Laptop GPU (4096 MB VRAM)
- llama-server: C:\Users\alojy\AppData\Local\Microsoft\WinGet\Packages\ggml.llamacpp_Microsoft.Winget.Source_8wekyb3d8bbwe\llama-server.EXE
- Registered workers: 2

## Models discovered

| Model | Size (MB) | Arch | Params (B) | Layers | Context | KV quant | mmproj |
| --- | ---: | --- | ---: | ---: | ---: | --- | --- |
| Hf | 7273 | Dense/qwen35 | 13.15 | 64 | 262144 | q8_0 | yes |

## Hf

Path: `C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf`

| Config | Context | KV | NGL | Load (s) | TTFT (s) | Tok/s (measured) | Est. tok/s (planner) | Tier | Coverage | Handoff (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| g16-q8-4k | 4096 | q8_0 | 16 | 12.49 | 8.8 | 3.73 | 21.4 | S | 100.0% | 60.9 |
| g16-q4-4k | 4096 | q4_0 | 16 | 7.28 | 8.842 | 3.71 | 21.6 | S | 100.0% | 79.9 |
| g16-f16-4k | 4096 | f16 | 16 | 6.84 | 8.45 | 3.9 | 21.4 | S | 100.0% | 83.1 |
| g8-q8-8k | 8192 | q8_0 | 8 | 7.31 | 9.925 | 3.31 | 21.6 | S | 100.0% | 84.8 |
| cpu-q8-4k | 4096 | q8_0 | 0 | 6.24 | 10.798 | 3.04 | 21.4 | S | 100.0% | 79.2 |
| g16-q8-16k | 16384 | q8_0 | 16 | 7.34 | 8.825 | 3.75 | 21.3 | S | 100.0% | 51.1 |

### g16-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53001,127.0.0.1:53002 --tensor-split 94.6,4.0,1.4`
- KV cache total: 453.3 MB; safe pool: 20460 MB; model need: 15810 MB
- Measured runs: [{"elapsed_s": 15.01, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.73, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 15.015, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.73, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 8.8, "total_s": 15.006, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.73}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 94.6%, KV 425.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 93.7, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L61–L63 (3L, 4.0%, KV 21.2 MB, RTT 16.0 ms, 71 Mb/s, loss 0.0%, score 4.4, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L60–L60 (1L, 1.4%, KV 7.1 MB, RTT 12.8 ms, 105 Mb/s, loss 0.0%, score 1.9, handoffs 1)

### g16-q4-4k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q4_0 -ctv q4_0 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53002,127.0.0.1:53001 --tensor-split 96.0,1.3,2.7`
- KV cache total: 240.0 MB; safe pool: 20472 MB; model need: 15597 MB
- Measured runs: [{"elapsed_s": 15.141, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.7, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 15.04, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.72, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 8.842, "total_s": 15.065, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.72}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L60 (61L, 96.0%, KV 228.8 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 94.5, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L63–L63 (1L, 1.3%, KV 3.8 MB, RTT 13.5 ms, 95 Mb/s, loss 0.0%, score 1.9, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L61–L62 (2L, 2.7%, KV 7.5 MB, RTT 25.1 ms, 105 Mb/s, loss 0.0%, score 3.6, handoffs 1)

### g16-f16-4k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk f16 -ctv f16 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53002,127.0.0.1:53001 --tensor-split 94.6,1.3,4.1`
- KV cache total: 853.3 MB; safe pool: 20282 MB; model need: 16210 MB
- Measured runs: [{"elapsed_s": 14.424, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.88, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 14.29, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.92, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 8.45, "total_s": 14.328, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.91}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 94.6%, KV 800.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 94.2, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L63–L63 (1L, 1.3%, KV 13.3 MB, RTT 22.3 ms, 100 Mb/s, loss 0.0%, score 1.5, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L60–L62 (3L, 4.1%, KV 40.0 MB, RTT 18.0 ms, 131 Mb/s, loss 0.0%, score 4.2, handoffs 1)

### g8-q8-8k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 8192 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 8 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53002,127.0.0.1:53001 --tensor-split 96.0,1.3,2.7`
- KV cache total: 906.7 MB; safe pool: 20249 MB; model need: 16264 MB
- Measured runs: [{"elapsed_s": 16.966, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.3, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 16.908, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.31, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 9.925, "total_s": 16.89, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.32}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L60 (61L, 96.0%, KV 864.2 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 94.5, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L63–L63 (1L, 1.3%, KV 14.2 MB, RTT 18.3 ms, 93 Mb/s, loss 0.0%, score 1.6, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L61–L62 (2L, 2.7%, KV 28.3 MB, RTT 22.8 ms, 114 Mb/s, loss 0.0%, score 3.8, handoffs 1)

### cpu-q8-4k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 4096 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 0 -t 8 --jinja --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53002,127.0.0.1:53001 --tensor-split 94.6,1.3,4.1`
- KV cache total: 453.3 MB; safe pool: 20375 MB; model need: 15810 MB
- Measured runs: [{"elapsed_s": 18.453, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.03, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 18.409, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.04, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 10.798, "total_s": 18.718, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 2.99}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 94.6%, KV 425.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 94.4, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L63–L63 (1L, 1.3%, KV 7.1 MB, RTT 19.0 ms, 100 Mb/s, loss 0.0%, score 1.6, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L60–L62 (3L, 4.1%, KV 21.2 MB, RTT 19.3 ms, 109 Mb/s, loss 0.0%, score 4.0, handoffs 1)

### g16-q8-16k

- CLI: `-m C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-Q2_0.gguf --host 127.0.0.1 --port 8080 -c 16384 -ctk q8_0 -ctv q8_0 -b 512 -ub 256 --mmproj C:\Users\alojy\Downloads\Models\prism-ml\Ternary-Bonsai-2-27B-gguf\Ternary-Bonsai-2-27B-mmproj-BF16.gguf -ngl 16 -t 8 --jinja -fa on --cont-batching --cache-reuse 256 --kv-unified --slot-save-path ./.silica-kv-cache -lm none --rpc 127.0.0.1:53001,127.0.0.1:53002 --tensor-split 94.6,4.1,1.4`
- KV cache total: 1813.3 MB; safe pool: 21082 MB; model need: 17170 MB
- Measured runs: [{"elapsed_s": 14.914, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.75, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}, {"elapsed_s": 14.981, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.74, "text": "Distributed inference is useful because it lets multiple devices or servers share the workload, improving speed, scalability, and reliability."}]
- Stream: {"ttft_s": 8.825, "total_s": 15.004, "completion_tokens": 56, "prompt_tokens": 64, "tokens_per_s": 3.73}
- Layer placement:
  - ALOJYOTI (Master) (Master): L0–L59 (60L, 94.6%, KV 1700.0 MB, RTT 0.2 ms, 10000 Mb/s, loss 0.0%, score 93.4, handoffs 1)
  - samsung SM-G990E (Android) (Worker): L61–L63 (3L, 4.1%, KV 85.0 MB, RTT 10.2 ms, 132 Mb/s, loss 0.0%, score 4.9, handoffs 1)
  - Xiaomi Redmi Note 7 Pro (Android) (Worker): L60–L60 (1L, 1.4%, KV 28.3 MB, RTT 14.1 ms, 105 Mb/s, loss 0.0%, score 1.7, handoffs 1)

## Notes

- Android workers in this configuration run the embedded handshake-only responder (`EXTRA_FORCE_EMBEDDED_RPC`); link RTT, bandwidth and loss are measured, but ggml RPC opcode dispatch/inference is not wired yet. Layer placement is computed by `clusterd`, while token generation executes on the host master.
- Context is not split into independent windows. Stock llama.cpp keeps one KV context; KV cache is resident on the node owning each layer and the planner sizes `-c` from the safe memory pool.
- Tokens/s is measured from three identical low-temperature prompts per config after one warmup; TTFT comes from a separate streaming run.
