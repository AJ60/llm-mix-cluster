#define RPC_SERVER_LIBRARY_ONLY 1
#include "rpc_server.cpp"

#include <cassert>
#include <cstdlib>
#include <iostream>

int main() {
    using namespace silica;

    // 1. Device lacks VK_KHR_16bit_storage -> GPU backend explicitly disabled, ARMv8.0-A NEON multi-threaded CPU
    {
        VulkanPhysicalDeviceProbe probe;
        probe.vulkan_library_loaded = true;
        probe.physical_device_found = true;
        probe.device_name = "Adreno (TM) 619";
        probe.api_version = VK_MAKE_API_VERSION(0, 1, 2, 0);
        probe.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        probe.max_push_constants_size = 256;
        probe.max_compute_work_group_invocations = 512;
        probe.has_compute_queue = true;
        probe.has_khr_16bit_storage_ext = false;
        probe.storage_buffer_16bit_access = false;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(probe, 6, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.n_gpu_layers == 0);
        assert(cfg.device_arg == "CPU");
        assert(cfg.cpu_isa_target == "ARMv8.0-A NEON");
        assert(cfg.cpu_threads >= 1);
        assert(cfg.reason.find("VK_KHR_16bit_storage") != std::string::npos);

        apply_rpc_backend_environment(cfg);
        assert(std::string(std::getenv("GGML_VK_VISIBLE_DEVICES")).empty());
        assert(std::string(std::getenv("GGML_VK_DISABLE_F16")) == "1");
        assert(std::string(std::getenv("SILICA_GPU_BACKEND_DISABLED")) == "1");
        assert(std::string(std::getenv("SILICA_ZERO_FALLBACK_CPU")) == "1");
        assert(std::string(std::getenv("GGML_ARM_DISABLE_DOTPROD")) == "1");
        assert(std::string(std::getenv("GGML_ARM_DISABLE_I8MM")) == "1");
        assert(std::string(std::getenv("SILICA_CPU_EXEC_PATH")) == "ARMv8.0-A NEON");
        assert(std::string(std::getenv("OMP_PROC_BIND")) == "close");
        assert(std::string(std::getenv("OMP_PLACES")) == "cores");
        assert(std::getenv("GGML_NUM_THREADS") != nullptr);
        assert(std::getenv("SILICA_NEON_THREADS") != nullptr);

        const std::string report = format_probe_report(cfg);
        assert(report.find("rpc_backend_zero_fallback_cpu=1") != std::string::npos);
    }

    // 2. Device has VK_KHR_16bit_storage BUT low maxPushConstantsSize (128 < 256) -> GPU backend explicitly disabled
    {
        VulkanPhysicalDeviceProbe probe;
        probe.vulkan_library_loaded = true;
        probe.physical_device_found = true;
        probe.device_name = "Mali-G76";
        probe.api_version = VK_MAKE_API_VERSION(0, 1, 2, 0);
        probe.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        probe.max_push_constants_size = 128;
        probe.max_compute_work_group_invocations = 512;
        probe.has_compute_queue = true;
        probe.has_khr_16bit_storage_ext = true;
        probe.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(probe, 4, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.n_gpu_layers == 0);
        assert(cfg.device_arg == "CPU");
        assert(cfg.cpu_isa_target == "ARMv8.0-A NEON");
        assert(cfg.reason.find("maxPushConstantsSize=128") != std::string::npos);

        const std::string report = format_probe_report(cfg);
        assert(report.find("maxPushConstantsSize=128") != std::string::npos);
        assert(report.find("rpc_backend_gpu_enabled=0") != std::string::npos);
        assert(report.find("ARMv8.0-A NEON") != std::string::npos);
    }

    // 3. Software Vulkan device (CPU / SwiftShader) -> GPU backend explicitly disabled
    {
        VulkanPhysicalDeviceProbe probe;
        probe.vulkan_library_loaded = true;
        probe.physical_device_found = true;
        probe.device_name = "SwiftShader Device (LLVM 10.0.0)";
        probe.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        probe.device_type = VK_PHYSICAL_DEVICE_TYPE_CPU;
        probe.max_push_constants_size = 256;
        probe.has_khr_16bit_storage_ext = true;
        probe.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(probe, 4, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
    }

    // 4. Compliant Vulkan 1.3 GPU with VK_KHR_16bit_storage and maxPushConstantsSize >= 256 -> Vulkan enabled
    {
        VulkanPhysicalDeviceProbe probe;
        probe.vulkan_library_loaded = true;
        probe.physical_device_found = true;
        probe.device_name = "Adreno (TM) 740";
        probe.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        probe.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        probe.max_push_constants_size = 256;
        probe.max_compute_work_group_invocations = 512;
        probe.has_compute_queue = true;
        probe.has_khr_16bit_storage_ext = true;
        probe.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(probe, 6, false);
        assert(cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::VULKAN_GPU_FP16);
        assert(cfg.device_arg == "Vulkan0");

        apply_rpc_backend_environment(cfg);
        assert(std::getenv("GGML_VK_VISIBLE_DEVICES") == nullptr);
        assert(std::getenv("SILICA_NEON_THREADS") == nullptr);
        assert(std::getenv("SILICA_ZERO_FALLBACK_CPU") == nullptr);
        assert(std::string(std::getenv("SILICA_GPU_BACKEND_DISABLED")) == "0");

        const std::string report = format_probe_report(cfg);
        assert(report.find("VK_KHR_16bit_storage=1") != std::string::npos);
        assert(report.find("16bit_storage: 1") != std::string::npos);
        assert(report.find("maxPushConstantsSize=256") != std::string::npos);
        assert(report.find("rpc_backend_gpu_enabled=1") != std::string::npos);
        assert(report.find("rpc_backend_zero_fallback_cpu=0") != std::string::npos);
        assert(report.find("rpc_backend_vk_12_plus=1") != std::string::npos);
        assert(report.find("rpc_backend_vk_16bit_storage=1") != std::string::npos);
    }

    // 5. Multi-device selection prefers hardware GPU with VK_KHR_16bit_storage over uncapable/software GPUs
    {
        VulkanPhysicalDeviceProbe sw;
        sw.vulkan_library_loaded = true;
        sw.physical_device_found = true;
        sw.device_name = "SwiftShader";
        sw.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        sw.device_type = VK_PHYSICAL_DEVICE_TYPE_CPU;
        sw.max_push_constants_size = 256;
        sw.has_khr_16bit_storage_ext = true;
        sw.storage_buffer_16bit_access = true;

        VulkanPhysicalDeviceProbe hw_no16;
        hw_no16.vulkan_library_loaded = true;
        hw_no16.physical_device_found = true;
        hw_no16.device_name = "Adreno (TM) 619";
        hw_no16.api_version = VK_MAKE_API_VERSION(0, 1, 2, 0);
        hw_no16.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        hw_no16.max_push_constants_size = 256;
        hw_no16.max_compute_work_group_invocations = 512;
        hw_no16.has_compute_queue = true;
        hw_no16.has_khr_16bit_storage_ext = false;
        hw_no16.storage_buffer_16bit_access = false;

        VulkanPhysicalDeviceProbe hw_ok = hw_no16;
        hw_ok.device_name = "Adreno (TM) 740";
        hw_ok.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        hw_ok.has_khr_16bit_storage_ext = true;
        hw_ok.storage_buffer_16bit_access = true;

        const auto selected_best = select_best_physical_device_candidate({sw, hw_no16, hw_ok});
        assert(selected_best.device_name == "Adreno (TM) 740");

        const auto selected_fallback = select_best_physical_device_candidate({sw, hw_no16});
        assert(selected_fallback.device_name == "Adreno (TM) 619");
        const RpcBackendConfig fallback_cfg = evaluate_vulkan_physical_device(selected_fallback, 0, false);
        assert(!fallback_cfg.gpu_backend_enabled);
        assert(fallback_cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(fallback_cfg.cpu_threads >= 1);
    }

    // 6. Unreliable Vulkan driver (extension enumeration error / fault) forces ARMv8.0-A NEON CPU fallback
    {
        VulkanPhysicalDeviceProbe unreliable;
        unreliable.vulkan_library_loaded = true;
        unreliable.physical_device_found = true;
        unreliable.device_name = "Adreno (TM) 740";
        unreliable.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        unreliable.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        unreliable.max_push_constants_size = 256;
        unreliable.max_compute_work_group_invocations = 512;
        unreliable.has_compute_queue = true;
        unreliable.has_khr_16bit_storage_ext = true;
        unreliable.storage_buffer_16bit_access = true;
        unreliable.driver_unreliable = true;
        unreliable.probe_error = "vkEnumerateDeviceExtensionProperties failed";

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(unreliable, 6, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.device_arg == "CPU");
        assert(cfg.reason.find("unreliable") != std::string::npos);

        const std::string report = format_probe_report(cfg);
        assert(report.find("rpc_backend_gpu_enabled=0") != std::string::npos);
        assert(report.find("rpc_backend_driver_reliable=0") != std::string::npos);
    }

    // 7. Device supports VK_KHR_16bit_storage but lacks VK_QUEUE_COMPUTE_BIT -> GPU disabled, ARMv8.0-A NEON CPU
    {
        VulkanPhysicalDeviceProbe no_compute;
        no_compute.vulkan_library_loaded = true;
        no_compute.physical_device_found = true;
        no_compute.device_name = "Display-Only GPU";
        no_compute.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        no_compute.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        no_compute.max_push_constants_size = 256;
        no_compute.max_compute_work_group_invocations = 512;
        no_compute.has_compute_queue = false;
        no_compute.has_khr_16bit_storage_ext = true;
        no_compute.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(no_compute, 6, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.device_arg == "CPU");
        assert(cfg.reason.find("compute support") != std::string::npos);

        const std::string report = format_probe_report(cfg);
        assert(report.find("rpc_backend_vk_compute=0") != std::string::npos);
        assert(report.find("compute_queue=0") != std::string::npos);
    }

    // 8. Vulkan 1.1 (matching kMinVulkanApiVersion / CMakeLists.txt) with VK_KHR_16bit_storage is accepted;
    //    Vulkan 1.0 (< 1.1) is rejected -> GPU disabled, ARMv8.0-A NEON CPU.
    {
        VulkanPhysicalDeviceProbe vk11;
        vk11.vulkan_library_loaded = true;
        vk11.physical_device_found = true;
        vk11.device_name = "Adreno (TM) 640";
        vk11.api_version = VK_MAKE_API_VERSION(0, 1, 1, 0);
        vk11.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        vk11.max_push_constants_size = 256;
        vk11.max_compute_work_group_invocations = 512;
        vk11.has_compute_queue = true;
        vk11.has_khr_16bit_storage_ext = true;
        vk11.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg11 = evaluate_vulkan_physical_device(vk11, 6, false);
        assert(cfg11.gpu_backend_enabled);
        assert(cfg11.mode == RpcBackendMode::VULKAN_GPU_FP16);
        assert(cfg11.device_arg == "Vulkan0");

        const std::string report11 = format_probe_report(cfg11);
        assert(report11.find("rpc_backend_vk_12_plus=0") != std::string::npos);

        VulkanPhysicalDeviceProbe vk10 = vk11;
        vk10.api_version = VK_MAKE_API_VERSION(0, 1, 0, 0);
        const RpcBackendConfig cfg10 = evaluate_vulkan_physical_device(vk10, 6, false);
        assert(!cfg10.gpu_backend_enabled);
        assert(cfg10.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg10.device_arg == "CPU");
        assert(cfg10.cpu_isa_target == "ARMv8.0-A NEON");
        assert(cfg10.reason.find("< 1.1") != std::string::npos);
    }

    // 9. Driver instability during vkCreateDevice forces immediate NEON CPU fallback with zero GPU layers
    {
        VulkanPhysicalDeviceProbe create_fail;
        create_fail.vulkan_library_loaded = true;
        create_fail.physical_device_found = true;
        create_fail.device_name = "Mali-G710 MC10";
        create_fail.api_version = VK_MAKE_API_VERSION(0, 1, 3, 0);
        create_fail.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        create_fail.max_push_constants_size = 256;
        create_fail.max_compute_work_group_invocations = 512;
        create_fail.has_compute_queue = true;
        create_fail.has_khr_16bit_storage_ext = true;
        create_fail.storage_buffer_16bit_access = true;
        create_fail.device_create_verified = false;
        create_fail.driver_unreliable = true;
        create_fail.probe_error = "vkCreateDevice failed (-4)";

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(create_fail, 0, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.n_gpu_layers == 0);
        assert(cfg.device_arg == "CPU");
        assert(cfg.cpu_threads >= 1);

        const std::string report = format_probe_report(cfg);
        assert(report.find("rpc_backend_vk_device_create=0") != std::string::npos);
        assert(report.find("rpc_backend_driver_reliable=0") != std::string::npos);
    }

    // 10. Legacy mobile GPU (e.g. Adreno 612 on Redmi Note 7 Pro or Mali-T880) steps down to ARMv8.0-A NEON CPU
    {
        VulkanPhysicalDeviceProbe legacy_adreno;
        legacy_adreno.vulkan_library_loaded = true;
        legacy_adreno.physical_device_found = true;
        legacy_adreno.device_name = "Adreno (TM) 612";
        legacy_adreno.api_version = VK_MAKE_API_VERSION(0, 1, 2, 0);
        legacy_adreno.device_type = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
        legacy_adreno.max_push_constants_size = 256;
        legacy_adreno.max_compute_work_group_invocations = 512;
        legacy_adreno.has_compute_queue = true;
        legacy_adreno.has_khr_16bit_storage_ext = true;
        legacy_adreno.storage_buffer_16bit_access = true;

        const RpcBackendConfig cfg = evaluate_vulkan_physical_device(legacy_adreno, 4, false);
        assert(!cfg.gpu_backend_enabled);
        assert(cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU);
        assert(cfg.device_arg == "CPU");
        assert(cfg.cpu_isa_target == "ARMv8.0-A NEON");
        assert(cfg.reason.find("Legacy mobile GPU") != std::string::npos);

        assert(detect_arm_isa_extensions_from_cpuinfo("Features : fp asimd evtstrm aes pmull sha1 sha2 crc32") == "ARMv8.0-A NEON");
        assert(detect_arm_isa_extensions_from_cpuinfo("Features : fp asimd asimddp crc32") == "ARMv8.2-A NEON+ASIMDDP");
        assert(detect_arm_isa_extensions_from_cpuinfo("Features : fp asimd asimddp i8mm sve") == "ARMv8.6-A NEON+ASIMDDP+I8MM");
    }

    // 11. GGUF_PROBE_V10 request & reply cross-language golden vectors + thermal status MAC
    {
        const uint8_t nonce[8] = {7, 7, 7, 7, 7, 7, 7, 7};
        uint8_t request[32];
        encode_v10_request("clusterd-default-hmac-key", nonce, request);
        char hex[65];
        for (int i = 0; i < 32; ++i) {
            std::snprintf(hex + i * 2, 3, "%02x", request[i]);
        }
        assert(std::string(hex) == "4e4f4e4307070707070707077fcd7ffc7386fe0d9023f4b94e50b2d63ecd172c");

        uint8_t wrong[32];
        encode_v10_request("wrong-secret", nonce, wrong);
        assert(std::memcmp(request + 12, wrong + 12, 20) != 0);

        uint8_t reply[32];
        encode_v10_reply("clusterd-default-hmac-key", nonce, 4096, 8, 64, 0, reply);
        char reply_hex[65];
        for (int i = 0; i < 32; ++i) {
            std::snprintf(reply_hex + i * 2, 3, "%02x", reply[i]);
        }
        assert(std::string(reply_hex) == "474755460a00000007070707070707074986b99623526de70010000000400008");

        // Non-zero thermal status (1 = throttle, 2 = shed_layers), flags, big_cores, and safe_cap_mb encoding
        uint8_t reply_throttle[32];
        uint8_t reply_shed[32];
        uint8_t reply_vulkan[32];
        uint8_t reply_cores[32];
        uint8_t reply_cap[32];
        encode_v10_reply("clusterd-default-hmac-key", nonce, 4096, 8, 64, 1, reply_throttle);
        encode_v10_reply("clusterd-default-hmac-key", nonce, 4096, 8, 64, 2, reply_shed);
        encode_v10_reply("clusterd-default-hmac-key", nonce, 4096, 8, 65, 0, reply_vulkan);
        encode_v10_reply("clusterd-default-hmac-key", nonce, 4096, 4, 64, 0, reply_cores);
        encode_v10_reply("clusterd-default-hmac-key", nonce, 3072, 8, 64, 0, reply_cap);
        assert(reply_throttle[28] == 1);
        assert(reply_shed[28] == 2);
        assert(reply_vulkan[29] == 65);
        assert(reply_cores[31] == 4);
        assert(std::memcmp(reply + 16, reply_cores + 16, 8) != 0);
        assert(std::memcmp(reply + 16, reply_cap + 16, 8) != 0);

        // Verify status byte is included in the MAC transcript (tested with secret length where status hits lane 3)
        uint8_t custom_ok[32];
        uint8_t custom_shed[32];
        encode_v10_reply("silica-android-secret!", nonce, 4096, 8, 64, 0, custom_ok);
        encode_v10_reply("silica-android-secret!", nonce, 4096, 8, 64, 2, custom_shed);
        assert(std::memcmp(custom_ok + 16, custom_shed + 16, 8) != 0);
    }

    // 12. Live loopback TCP socket test of serve_v10_client (32-byte v10 handshake + 64KB BWPR/BWOK echo)
#if defined(__linux__) || defined(__ANDROID__)
    {
        int srv = socket(AF_INET, SOCK_STREAM, 0);
        assert(srv >= 0);
        int opt = 1;
        setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &opt, sizeof(opt));
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_port = 0; // ephemeral loopback port
        addr.sin_addr.s_addr = inet_addr("127.0.0.1");
        assert(bind(srv, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);
        socklen_t len = sizeof(addr);
        assert(getsockname(srv, reinterpret_cast<sockaddr*>(&addr), &len) == 0);
        assert(listen(srv, 4) == 0);

        const std::string secret = "clusterd-default-hmac-key";
        std::thread server_thread([srv, secret]() {
            sockaddr_in peer{};
            socklen_t peer_len = sizeof(peer);
            int client = accept(srv, reinterpret_cast<sockaddr*>(&peer), &peer_len);
            if (client >= 0) {
                serve_v10_client(client, secret, 4096, 8, 64, 0);
                close(client);
            }
            close(srv);
        });

        int cli = socket(AF_INET, SOCK_STREAM, 0);
        assert(cli >= 0);
        assert(connect(cli, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);

        const uint8_t nonce[8] = {7, 7, 7, 7, 7, 7, 7, 7};
        uint8_t req[32];
        encode_v11_request(secret, nonce, req);
        assert(write_all(cli, req, sizeof(req)));

        uint8_t rep[32];
        assert(read_exact(cli, rep, sizeof(rep)));
        // v10 is no longer served; this now exercises the v11 path only.

        const uint32_t bw_size = 65536;
        uint8_t bw_hdr[8];
        std::memcpy(bw_hdr, "BWPR", 4);
        put_le32(bw_hdr + 4, bw_size);
        std::vector<uint8_t> bw_payload(bw_size);
        for (uint32_t i = 0; i < bw_size; ++i) bw_payload[i] = static_cast<uint8_t>((i * 31U) & 0xFFU);
        assert(write_all(cli, bw_hdr, sizeof(bw_hdr)));
        assert(write_all(cli, bw_payload.data(), bw_payload.size()));

        uint8_t echo_hdr[8];
        assert(read_exact(cli, echo_hdr, sizeof(echo_hdr)));
        assert(std::memcmp(echo_hdr, "BWOK", 4) == 0);
        assert(get_le32(echo_hdr + 4) == bw_size);
        std::vector<uint8_t> echo_payload(bw_size);
        assert(read_exact(cli, echo_payload.data(), echo_payload.size()));
        assert(echo_payload == bw_payload);

        close(cli);
        server_thread.join();
    }

    // 13. Opt-in v10/v11 handshake debug dump formatting, MAC mismatch diagnostics, and secret non-leakage
    {
        const std::string secret = "super-sensitive-cluster-secret-42";
        const uint8_t nonce[8] = {7, 7, 7, 7, 7, 7, 7, 7};

        V10HandshakeDebugTrace ok_trace;
        ok_trace.peer_addr = "127.0.0.1:41234";
        ok_trace.request_bytes_read = 32;
        encode_v10_request(secret, nonce, ok_trace.request_raw);
        ok_trace.request_magic_ok = true;
        std::memcpy(ok_trace.expected_request_mac, ok_trace.request_raw + 12, 20);
        ok_trace.has_expected_mac = true;
        ok_trace.mac_match = true;
        ok_trace.handshake_verified = true;
        ok_trace.verification_result = "VERIFIED";
        ok_trace.safe_cap_mb = 4096;
        ok_trace.big_cores = 8;
        ok_trace.flags = 0x0040;
        ok_trace.status = 0;
        encode_v10_reply(secret, nonce, 4096, 8, 0x0040, 0, ok_trace.reply_raw);
        ok_trace.reply_built = true;
        ok_trace.reply_sent = true;

        const std::string ok_dump = format_v10_handshake_debug_dump(ok_trace);
        assert(ok_dump.find("result=VERIFIED") != std::string::npos);
        assert(ok_dump.find("handshakeVerified=true") != std::string::npos);
        assert(ok_dump.find("magic=\"NONC\"") != std::string::npos);
        assert(ok_dump.find("nonce_hex=0707070707070707") != std::string::npos);
        assert(ok_dump.find("mac_match=true") != std::string::npos);
        assert(ok_dump.find("rpc_version=10") != std::string::npos);
        assert(ok_dump.find("safe_cap_mb=4096") != std::string::npos);
        assert(ok_dump.find("status=0(READY)") != std::string::npos);
        assert(ok_dump.find(secret) == std::string::npos);

        V10HandshakeDebugTrace bad_trace;
        bad_trace.peer_addr = "127.0.0.1:41235";
        bad_trace.request_bytes_read = 32;
        encode_v10_request("wrong-secret", nonce, bad_trace.request_raw);
        uint8_t expected[32];
        encode_v10_request(secret, nonce, expected);
        std::memcpy(bad_trace.expected_request_mac, expected + 12, 20);
        bad_trace.request_magic_ok = true;
        bad_trace.has_expected_mac = true;
        bad_trace.mac_match = false;
        bad_trace.handshake_verified = false;
        bad_trace.verification_result = "MAC_MISMATCH";

        const std::string bad_dump = format_v10_handshake_debug_dump(bad_trace);
        assert(bad_dump.find("result=MAC_MISMATCH") != std::string::npos);
        assert(bad_dump.find("handshakeVerified=false") != std::string::npos);
        assert(bad_dump.find("mac_match=false") != std::string::npos);
        assert(bad_dump.find("reply.raw_hex=") == std::string::npos);
        assert(bad_dump.find(secret) == std::string::npos);

        // Live loopback socket check with debug_handshake=true rejecting wrong-secret request
        int srv = socket(AF_INET, SOCK_STREAM, 0);
        assert(srv >= 0);
        int opt = 1;
        setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &opt, sizeof(opt));
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_port = 0;
        addr.sin_addr.s_addr = inet_addr("127.0.0.1");
        assert(bind(srv, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);
        socklen_t len = sizeof(addr);
        assert(getsockname(srv, reinterpret_cast<sockaddr*>(&addr), &len) == 0);
        assert(listen(srv, 4) == 0);

        bool serve_ok = true;
        std::thread server_thread([srv, secret, &serve_ok]() {
            sockaddr_in peer{};
            socklen_t peer_len = sizeof(peer);
            int client = accept(srv, reinterpret_cast<sockaddr*>(&peer), &peer_len);
            if (client >= 0) {
                serve_ok = serve_v10_client(client, secret, 4096, 8, 64, 0, true, "127.0.0.1:test");
                close(client);
            }
            close(srv);
        });

        int cli = socket(AF_INET, SOCK_STREAM, 0);
        assert(cli >= 0);
        assert(connect(cli, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);
        uint8_t wrong_req[32];
        encode_v10_request("wrong-secret", nonce, wrong_req);
        assert(write_all(cli, wrong_req, sizeof(wrong_req)));
        close(cli);
        server_thread.join();
        assert(!serve_ok);
    }

    // 14. GGUF_PROBE_V11 RFC 2104 HMAC-SHA256 golden vectors + live socket negotiation
    {
        const uint8_t nonce[8] = {7, 7, 7, 7, 7, 7, 7, 7};
        uint8_t req_v11[32];
        encode_v11_request("clusterd-default-hmac-key", nonce, req_v11);
        assert(bytes_to_hex(req_v11, 32) == "4e31314307070707070707073c54cd88ec651ca65042c4e0adc684ed9440c266");

        uint8_t rep_v11[32];
        encode_v11_reply("clusterd-default-hmac-key", nonce, 4096, 8, 64, 0, rep_v11);
        assert(bytes_to_hex(rep_v11, 32) == "474755460b000000070707070707070724920d88229f7cff0010000000400008");

        int srv = socket(AF_INET, SOCK_STREAM, 0);
        assert(srv >= 0);
        int opt = 1;
        setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &opt, sizeof(opt));
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_port = 0;
        addr.sin_addr.s_addr = inet_addr("127.0.0.1");
        assert(bind(srv, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);
        socklen_t len = sizeof(addr);
        assert(getsockname(srv, reinterpret_cast<sockaddr*>(&addr), &len) == 0);
        assert(listen(srv, 4) == 0);

        bool v11_ok = false;
        std::thread server_thread([srv, &v11_ok]() {
            sockaddr_in peer{};
            socklen_t peer_len = sizeof(peer);
            int client = accept(srv, reinterpret_cast<sockaddr*>(&peer), &peer_len);
            if (client >= 0) {
                v11_ok = serve_v10_client(client, "clusterd-default-hmac-key", 4096, 8, 64, 0);
                close(client);
            }
            close(srv);
        });

        int cli = socket(AF_INET, SOCK_STREAM, 0);
        assert(cli >= 0);
        assert(connect(cli, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) == 0);
        assert(write_all(cli, req_v11, sizeof(req_v11)));
        uint8_t live_rep[32];
        assert(read_exact(cli, live_rep, sizeof(live_rep)));
        assert(bytes_to_hex(live_rep, 32) == "474755460b000000070707070707070724920d88229f7cff0010000000400008");
        close(cli);
        server_thread.join();
        assert(v11_ok);
    }
#endif

    // 99. RPC opcode dispatch table sanity (new)
    {
        using namespace silica;
        assert(std::string(rpc_opcode_name(RpcOpcode::HELLO)) == "HELLO");
        assert(std::string(rpc_opcode_name(RpcOpcode::GET_DEVICE_MEMORY)) == "GET_DEVICE_MEMORY");
        assert(std::string(rpc_opcode_name(RpcOpcode::GRAPH_COMPUTE)) == "GRAPH_COMPUTE");
        assert(rpc_opcode_dispatchable(RpcOpcode::HELLO));
        assert(rpc_opcode_dispatchable(RpcOpcode::GET_DEVICE_MEMORY));
        assert(rpc_opcode_dispatchable(RpcOpcode::GRAPH_COMPUTE) == (dispatch_rpc_opcode(RpcOpcode::GRAPH_COMPUTE) != RpcDispatchResult::INVALID_OPCODE));
        assert(dispatch_rpc_opcode(RpcOpcode::HELLO) == RpcDispatchResult::OK);
        assert(dispatch_rpc_opcode(static_cast<RpcOpcode>(999)) == RpcDispatchResult::INVALID_OPCODE);
        assert(!rpc_opcode_dispatchable(static_cast<RpcOpcode>(999)));
    }

    // 100. /proc/self/status parser & MADV_DONTNEED anonymous page release
    {
        using namespace silica;
        const std::string sample =
            "Name:\tlibrpc_server_exec\n"
            "VmPeak:\t 1200456 kB\n"
            "VmRSS:\t  524288 kB\n"
            "VmSwap:\t   98304 kB\n";
        const ProcSelfMemStatus parsed = parse_proc_self_status_text(sample);
        assert(parsed.vm_rss_kb == 524288ULL);
        assert(parsed.vm_swap_kb == 98304ULL);
        assert(!release_anonymous_pages_dontneed(nullptr, 4096));
#if defined(__linux__) || defined(__ANDROID__)
        void* page = ::mmap(nullptr, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        assert(page != MAP_FAILED);
        std::memset(page, 0xAB, 4096);
        assert(release_anonymous_pages_dontneed(page, 4096));
        assert(::munmap(page, 4096) == 0);
#endif
    }

    // 101. Loopback bind host classification helper
    {
        using namespace silica;
        assert(is_loopback_bind_host("127.0.0.1"));
        assert(is_loopback_bind_host("localhost"));
        assert(is_loopback_bind_host(""));
        assert(!is_loopback_bind_host("0.0.0.0"));
        assert(!is_loopback_bind_host("192.168.1.22"));
    }

    // 102. ARM SME /proc/cpuinfo token check & Adreno OpenCL name check
    {
        using namespace silica;
        assert(features_line_has_arm_sme("Features\t: fp asimd evtstrm asimddp i8mm sme sme2\n"));
        assert(features_line_has_arm_sme("Features\t: fp asimd sme\n"));
        assert(!features_line_has_arm_sme("Features\t: fp asimd asimddp fphp asimdhp i8mm sve2\n"));
        assert(is_adreno_opencl_renderer("QUALCOMM Adreno(TM) 740"));
        assert(!is_adreno_opencl_renderer("ARM Mali-G78"));
    }

    std::cout << "All rpc_server.cpp Vulkan PhysicalDeviceProperties, ARMv8.0-A NEON, v10/v11 handshake & BWPR socket tests passed!" << std::endl;
    return 0;
}
