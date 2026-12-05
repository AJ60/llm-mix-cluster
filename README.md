# Silica Cluster — Android Distributed Local AI Engine

Silica Cluster is a decentralized mobile AI cluster console for Android built with Kotlin and Jetpack Compose. It coordinates distributed local GGUF inference across mobile devices and cluster nodes with hardware-probed RPC engine controls, auto-discovery, live LAN/USB shard topology, first-run tensor caching, and streaming OpenAI-compatible local LLM chat.

---

## Core Features

### 1. Decentralized Node & Cluster Management (`Node` & `Cluster`)
- **Silica Node Engine:** Toggle node execution, switch between Worker Node and Master Bridge roles, and run auto-calibration.
- **Hardware Telemetry & Probing:** Live monitoring of RAM, CPU usage, VRAM pools, thermal state, and link bandwidth.
- **Star Cluster Topology:** Interactive cluster view displaying active peers, layer sharding spans, and tensor split configurations.
- **First-Run Tensor Cache:** Persists streamed layer weights on local flash storage to avoid slow-Wi-Fi re-downloads.
- **QR Pairing & Discovery:** Scan master QR codes or broadcast local discovery to pair cluster nodes instantly.

### 2. Streaming Local LLM Chat (`Chat`)
- **OpenAI-Compatible Chat:** Streaming chat interface wired to local or remote cluster endpoints.
- **Cluster Brain Inspector:** Live inspection of active parameters per token, KV cache allocation, layer span distribution, and thermal guard state.
- **Session Management:** Local persistence of chat sessions and chat history.

### 3. Native Architecture & Performance
- **Jetpack Compose UI:** Modern Material Design 3 (M3) interface with dark/light theme support and responsive layouts.
- **C++ Native RPC Daemon:** High-performance JNI/CMake C++ RPC workers (`rpc_server_exec.so`, `rpc_server_probe.so`) for low-latency cluster communication.
- **Coroutines & Flow:** Asynchronous state management using Kotlin Coroutines and Flows.

---

## Development & Build

```bash
# Build debug APK
./gradlew :app:assembleDebug

# Run unit and Robolectric tests
./gradlew :app:testDebugUnitTest
```

## License
MIT License
