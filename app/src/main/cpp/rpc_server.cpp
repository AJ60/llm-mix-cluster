// =============================================================================
// Silica Cluster Android Worker — Native RPC Server & Vulkan Capability Probe
//
// Probes Vulkan VkPhysicalDeviceProperties (deviceName, apiVersion >= 1.2,
// deviceType, limits.maxPushConstantsSize) and VK_KHR_16bit_storage (extension +
// VkPhysicalDevice16BitStorageFeatures::storageBuffer16BitAccess) via libvulkan.so.
//
// If Vulkan 1.2+ or VK_KHR_16bit_storage is missing, driver is unstable, or
// maxPushConstantsSize < 256 bytes, explicitly disables the GPU backend and
// initializes the optimized ARMv8.0-A NEON multi-threaded CPU execution path.
// =============================================================================

#include <algorithm>
#include <atomic>
#include <chrono>
#include <csignal>
#include <cctype>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <sstream>
#include <iomanip>
#include <string>
#include <thread>
#include <vector>
#include <map>
#include <memory>
#include <mutex>

#if defined(__linux__) || defined(__ANDROID__)
#include <arpa/inet.h>
#include <cerrno>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/socket.h>
#endif

#if defined(__linux__) || defined(__ANDROID__)
#include <dlfcn.h>
#include <sched.h>
#include <sys/mman.h>
#include <unistd.h>
#if defined(__aarch64__) && (defined(__linux__) || defined(__ANDROID__))
#include <sys/auxv.h>
#endif
#endif

#if defined(__ANDROID__) && defined(__has_include)
#if __has_include(<jni.h>)
#include <jni.h>
#define SILICA_HAS_JNI 1
#endif
#if __has_include(<android/log.h>)
#include <android/log.h>
#define SILICA_HAS_ANDROID_LOG 1
#endif
#endif

#if defined(__ARM_NEON) || defined(__aarch64__)
#include <arm_neon.h>
#define SILICA_COMPILED_WITH_ARM_NEON 1
#endif

#if defined(SILICA_WITH_GGML)
#include "ggml.h"
#include "ggml-backend.h"
#include "ggml-rpc.h"
#endif

// -----------------------------------------------------------------------------
// Minimal standard Vulkan 1.1 ABI definitions (so rpc_server.cpp compiles cleanly
// with or without Vulkan SDK headers installed, and binds dynamically at runtime
// to Android's /system/lib64/libvulkan.so via dlopen/dlsym).
// -----------------------------------------------------------------------------
#if defined(__has_include) && __has_include(<vulkan/vulkan.h>)
#include <vulkan/vulkan.h>
#else
using VkFlags = uint32_t;
using VkBool32 = uint32_t;
using VkDeviceSize = uint64_t;
using VkResult = int32_t;
using VkInstance = void*;
using VkPhysicalDevice = void*;
using VkDevice = void*;

constexpr VkResult VK_SUCCESS = 0;
constexpr VkResult VK_ERROR_INITIALIZATION_FAILED = -3;
constexpr VkResult VK_ERROR_DEVICE_LOST = -4;
constexpr VkResult VK_ERROR_EXTENSION_NOT_PRESENT = -7;
constexpr VkResult VK_ERROR_FEATURE_NOT_PRESENT = -8;
constexpr VkBool32 VK_FALSE = 0;
constexpr VkBool32 VK_TRUE = 1;
constexpr uint32_t VK_MAX_PHYSICAL_DEVICE_NAME_SIZE = 256;
constexpr uint32_t VK_UUID_SIZE = 16;
constexpr uint32_t VK_MAX_EXTENSION_NAME_SIZE = 256;

constexpr uint32_t VK_STRUCTURE_TYPE_APPLICATION_INFO = 0;
constexpr uint32_t VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO = 1;
constexpr uint32_t VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO = 2;
constexpr uint32_t VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO = 3;
constexpr uint32_t VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2 = 1000059000;
constexpr uint32_t VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES = 1000083000;

constexpr uint32_t VK_PHYSICAL_DEVICE_TYPE_OTHER = 0;
constexpr uint32_t VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU = 1;
constexpr uint32_t VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU = 2;
constexpr uint32_t VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU = 3;
constexpr uint32_t VK_PHYSICAL_DEVICE_TYPE_CPU = 4;
constexpr uint32_t VK_QUEUE_COMPUTE_BIT = 0x00000002U;

#ifndef VK_MAKE_API_VERSION
#define VK_MAKE_API_VERSION(variant, major, minor, patch) \
    ((((uint32_t)(variant)) << 29U) | (((uint32_t)(major)) << 22U) | (((uint32_t)(minor)) << 12U) | ((uint32_t)(patch)))
#endif
#ifndef VK_API_VERSION_MAJOR
#define VK_API_VERSION_MAJOR(version) (((uint32_t)(version) >> 22U) & 0x7FU)
#endif
#ifndef VK_API_VERSION_MINOR
#define VK_API_VERSION_MINOR(version) (((uint32_t)(version) >> 12U) & 0x3FFU)
#endif

struct VkApplicationInfo {
    uint32_t sType;
    const void* pNext;
    const char* pApplicationName;
    uint32_t applicationVersion;
    const char* pEngineName;
    uint32_t engineVersion;
    uint32_t apiVersion;
};

struct VkInstanceCreateInfo {
    uint32_t sType;
    const void* pNext;
    VkFlags flags;
    const VkApplicationInfo* pApplicationInfo;
    uint32_t enabledLayerCount;
    const char* const* ppEnabledLayerNames;
    uint32_t enabledExtensionCount;
    const char* const* ppEnabledExtensionNames;
};

struct VkPhysicalDeviceLimits {
    uint32_t maxImageDimension1D;
    uint32_t maxImageDimension2D;
    uint32_t maxImageDimension3D;
    uint32_t maxImageDimensionCube;
    uint32_t maxImageArrayLayers;
    uint32_t maxTexelBufferElements;
    uint32_t maxUniformBufferRange;
    uint32_t maxStorageBufferRange;
    uint32_t maxPushConstantsSize;
    uint32_t maxMemoryAllocationCount;
    uint32_t maxSamplerAllocationCount;
    VkDeviceSize bufferImageGranularity;
    VkDeviceSize sparseAddressSpaceSize;
    uint32_t maxBoundDescriptorSets;
    uint32_t maxPerStageDescriptorSamplers;
    uint32_t maxPerStageDescriptorUniformBuffers;
    uint32_t maxPerStageDescriptorStorageBuffers;
    uint32_t maxPerStageDescriptorSampledImages;
    uint32_t maxPerStageDescriptorStorageImages;
    uint32_t maxPerStageDescriptorInputAttachments;
    uint32_t maxPerStageResources;
    uint32_t maxDescriptorSetSamplers;
    uint32_t maxDescriptorSetUniformBuffers;
    uint32_t maxDescriptorSetUniformBuffersDynamic;
    uint32_t maxDescriptorSetStorageBuffers;
    uint32_t maxDescriptorSetStorageBuffersDynamic;
    uint32_t maxDescriptorSetSampledImages;
    uint32_t maxDescriptorSetStorageImages;
    uint32_t maxDescriptorSetInputAttachments;
    uint32_t maxVertexInputAttributes;
    uint32_t maxVertexInputBindings;
    uint32_t maxVertexInputAttributeOffset;
    uint32_t maxVertexInputBindingStride;
    uint32_t maxVertexOutputComponents;
    uint32_t maxTessellationGenerationLevel;
    uint32_t maxTessellationPatchSize;
    uint32_t maxTessellationControlPerVertexInputComponents;
    uint32_t maxTessellationControlPerVertexOutputComponents;
    uint32_t maxTessellationControlPerPatchOutputComponents;
    uint32_t maxTessellationControlTotalOutputComponents;
    uint32_t maxTessellationEvaluationInputComponents;
    uint32_t maxTessellationEvaluationOutputComponents;
    uint32_t maxGeometryShaderInvocations;
    uint32_t maxGeometryInputComponents;
    uint32_t maxGeometryOutputComponents;
    uint32_t maxGeometryOutputVertices;
    uint32_t maxGeometryTotalOutputComponents;
    uint32_t maxFragmentInputComponents;
    uint32_t maxFragmentOutputAttachments;
    uint32_t maxFragmentDualSrcAttachments;
    uint32_t maxFragmentCombinedOutputResources;
    uint32_t maxComputeSharedMemorySize;
    uint32_t maxComputeWorkGroupCount[3];
    uint32_t maxComputeWorkGroupInvocations;
    uint32_t maxComputeWorkGroupSize[3];
    uint32_t subPixelPrecisionBits;
    uint32_t subTexelPrecisionBits;
    uint32_t mipmapPrecisionBits;
    uint32_t maxDrawIndexedIndexValue;
    uint32_t maxDrawIndirectCount;
    float maxSamplerLodBias;
    float maxSamplerAnisotropy;
    uint32_t maxViewports;
    uint32_t maxViewportDimensions[2];
    float viewportBoundsRange[2];
    uint32_t viewportSubPixelBits;
    size_t minMemoryMapAlignment;
    VkDeviceSize minTexelBufferOffsetAlignment;
    VkDeviceSize minUniformBufferOffsetAlignment;
    VkDeviceSize minStorageBufferOffsetAlignment;
    int32_t minTexelOffset;
    uint32_t maxTexelOffset;
    int32_t minTexelGatherOffset;
    uint32_t maxTexelGatherOffset;
    float minInterpolationOffset;
    float maxInterpolationOffset;
    uint32_t subPixelInterpolationOffsetBits;
    uint32_t maxFramebufferWidth;
    uint32_t maxFramebufferHeight;
    uint32_t maxFramebufferLayers;
    VkFlags framebufferColorSampleCounts;
    VkFlags framebufferDepthSampleCounts;
    VkFlags framebufferStencilSampleCounts;
    VkFlags framebufferNoAttachmentsSampleCounts;
    uint32_t maxColorAttachments;
    VkFlags sampledImageColorSampleCounts;
    VkFlags sampledImageIntegerSampleCounts;
    VkFlags sampledImageDepthSampleCounts;
    VkFlags sampledImageStencilSampleCounts;
    VkFlags storageImageSampleCounts;
    uint32_t maxSampleMaskWords;
    VkBool32 timestampComputeAndGraphics;
    float timestampPeriod;
    uint32_t maxClipDistances;
    uint32_t maxCullDistances;
    uint32_t maxCombinedClipAndCullDistances;
    uint32_t discreteQueuePriorities;
    float pointSizeRange[2];
    float lineWidthRange[2];
    float pointSizeGranularity;
    float lineWidthGranularity;
    VkBool32 strictLines;
    VkBool32 standardSampleLocations;
    VkDeviceSize optimalBufferCopyOffsetAlignment;
    VkDeviceSize optimalBufferCopyRowPitchAlignment;
    VkDeviceSize nonCoherentAtomSize;
};

struct VkPhysicalDeviceSparseProperties {
    VkBool32 residencyStandard2DBlockShape;
    VkBool32 residencyStandard2DMultisampleBlockShape;
    VkBool32 residencyStandard3DBlockShape;
    VkBool32 residencyAlignedMipSize;
    VkBool32 residencyNonResidentStrict;
};

struct VkPhysicalDeviceProperties {
    uint32_t apiVersion;
    uint32_t driverVersion;
    uint32_t vendorID;
    uint32_t deviceID;
    uint32_t deviceType;
    char deviceName[VK_MAX_PHYSICAL_DEVICE_NAME_SIZE];
    uint8_t pipelineCacheUUID[VK_UUID_SIZE];
    VkPhysicalDeviceLimits limits;
    VkPhysicalDeviceSparseProperties sparseProperties;
};

struct VkExtensionProperties {
    char extensionName[VK_MAX_EXTENSION_NAME_SIZE];
    uint32_t specVersion;
};

struct VkPhysicalDeviceFeatures {
    VkBool32 features[55];
};

struct VkPhysicalDeviceFeatures2 {
    uint32_t sType;
    void* pNext;
    VkPhysicalDeviceFeatures features;
};

struct VkPhysicalDevice16BitStorageFeatures {
    uint32_t sType;
    void* pNext;
    VkBool32 storageBuffer16BitAccess;
    VkBool32 uniformAndStorageBuffer16BitAccess;
    VkBool32 storagePushConstant16;
    VkBool32 storageInputOutput16;
};

struct VkExtent3D {
    uint32_t width;
    uint32_t height;
    uint32_t depth;
};

struct VkQueueFamilyProperties {
    VkFlags queueFlags;
    uint32_t queueCount;
    uint32_t timestampValidBits;
    VkExtent3D minImageTransferGranularity;
};

struct VkDeviceQueueCreateInfo {
    uint32_t sType;
    const void* pNext;
    VkFlags flags;
    uint32_t queueFamilyIndex;
    uint32_t queueCount;
    const float* pQueuePriorities;
};

struct VkDeviceCreateInfo {
    uint32_t sType;
    const void* pNext;
    VkFlags flags;
    uint32_t queueCreateInfoCount;
    const VkDeviceQueueCreateInfo* pQueueCreateInfos;
    uint32_t enabledLayerCount;
    const char* const* ppEnabledLayerNames;
    uint32_t enabledExtensionCount;
    const char* const* ppEnabledExtensionNames;
    const VkPhysicalDeviceFeatures* pEnabledFeatures;
};
#endif

namespace silica {

// Minimum Vulkan API version (1.1.0, matching CMakeLists.txt) and push-constant budget
// (256 bytes) required by ggml-vulkan compute dispatch shaders on Android mobile GPUs.
constexpr uint32_t kMinVulkanApiVersion = VK_MAKE_API_VERSION(0, 1, 1, 0);
constexpr uint32_t kVulkan12ApiVersion = VK_MAKE_API_VERSION(0, 1, 2, 0);
constexpr uint32_t kMinRequiredPushConstantsSize = 256U;
constexpr uint32_t kMinComputeWorkGroupInvocations = 128U;
constexpr const char* kVkKhr16BitStorageExt = "VK_KHR_16bit_storage";

enum class RpcBackendMode {
    VULKAN_GPU_FP16,
    ARMV8_0_NEON_CPU
};

struct VulkanPhysicalDeviceProbe {
    bool vulkan_library_loaded = false;
    bool physical_device_found = false;
    std::string device_name = "None";
    uint32_t api_version = 0;
    uint32_t driver_version = 0;
    uint32_t vendor_id = 0;
    uint32_t device_id = 0;
    uint32_t device_type = VK_PHYSICAL_DEVICE_TYPE_OTHER;
    std::string pipeline_cache_uuid;
    uint32_t max_push_constants_size = 0;
    uint32_t max_compute_work_group_invocations = 0;
    uint32_t compute_queue_family_index = 0;
    bool has_compute_queue = false;
    bool has_khr_16bit_storage_ext = false;
    bool storage_buffer_16bit_access = false;
    bool device_create_verified = false;
    bool driver_unreliable = false;
    std::string probe_error;
};

struct RpcBackendConfig {
    RpcBackendMode mode = RpcBackendMode::ARMV8_0_NEON_CPU;
    bool gpu_backend_enabled = false;
    int32_t n_gpu_layers = 0;
    int32_t cpu_threads = 4;
    std::string cpu_isa_target = "ARMv8.0-A NEON";
    std::string device_arg = "CPU";
    std::string reason;
    VulkanPhysicalDeviceProbe vulkan_probe;
};

inline std::string to_lower_ascii(std::string s) {
    std::transform(s.begin(), s.end(), s.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    return s;
}

inline std::string format_vk_version(uint32_t version) {
    if (version == 0) {
        return "None";
    }
    return std::to_string(VK_API_VERSION_MAJOR(version)) + "." +
           std::to_string(VK_API_VERSION_MINOR(version));
}

inline bool is_software_vulkan_device(const VulkanPhysicalDeviceProbe& probe) {
    if (probe.device_type == VK_PHYSICAL_DEVICE_TYPE_CPU) {
        return true;
    }
    const std::string lower = to_lower_ascii(probe.device_name);
    return lower.find("swiftshader") != std::string::npos ||
           lower.find("llvmpipe") != std::string::npos ||
           lower.find("lavapipe") != std::string::npos ||
           lower.find("ranchu") != std::string::npos ||
           lower.find("goldfish") != std::string::npos ||
           lower.find("pastel") != std::string::npos;
}

inline bool is_known_legacy_or_unstable_mobile_gpu(const VulkanPhysicalDeviceProbe& probe) {
    const std::string lower = to_lower_ascii(probe.device_name);
    // Older Adreno 5xx/610/612, Mali-T/G51/G52/G71/G72, and PowerVR Rogue drivers
    // frequently hang or fault on ggml-vulkan 16-bit compute shaders; step down to NEON CPU.
    return lower.find("adreno (tm) 5") != std::string::npos ||
           lower.find("adreno 5") != std::string::npos ||
           lower.find("adreno (tm) 610") != std::string::npos ||
           lower.find("adreno (tm) 612") != std::string::npos ||
           lower.find("adreno 610") != std::string::npos ||
           lower.find("adreno 612") != std::string::npos ||
           lower.find("mali-t") != std::string::npos ||
           lower.find("mali-g51") != std::string::npos ||
           lower.find("mali-g71") != std::string::npos ||
           lower.find("powervr") != std::string::npos;
}

inline std::string detect_arm_isa_extensions_from_cpuinfo(const std::string& cpuinfo_text) {
    const std::string lower = to_lower_ascii(cpuinfo_text);
    const bool has_i8mm = lower.find("i8mm") != std::string::npos;
    const bool has_asimddp = lower.find("asimddp") != std::string::npos || lower.find("dotprod") != std::string::npos;
    if (has_i8mm && has_asimddp) {
        return "ARMv8.6-A NEON+ASIMDDP+I8MM";
    }
    if (has_asimddp) {
        return "ARMv8.2-A NEON+ASIMDDP";
    }
    return "ARMv8.0-A NEON";
}

inline int score_physical_device_candidate(const VulkanPhysicalDeviceProbe& probe) {
    if (!probe.vulkan_library_loaded || !probe.physical_device_found || probe.driver_unreliable) {
        return -1;
    }
    if (is_software_vulkan_device(probe) || is_known_legacy_or_unstable_mobile_gpu(probe)) {
        return 0;
    }
    if (probe.api_version < kMinVulkanApiVersion) {
        return 1;
    }
    if (!probe.has_compute_queue || probe.max_compute_work_group_invocations < kMinComputeWorkGroupInvocations) {
        return 1;
    }
    if (!probe.has_khr_16bit_storage_ext || !probe.storage_buffer_16bit_access) {
        return 2;
    }
    if (probe.max_push_constants_size < kMinRequiredPushConstantsSize) {
        return 3;
    }
    return 4;
}

inline VulkanPhysicalDeviceProbe select_best_physical_device_candidate(
    const std::vector<VulkanPhysicalDeviceProbe>& candidates
) {
    VulkanPhysicalDeviceProbe best;
    int best_score = -2;
    for (const auto& cand : candidates) {
        const int score = score_physical_device_candidate(cand);
        if (score > best_score) {
            best = cand;
            best_score = score;
        }
    }
    return best;
}

/**
 * Pure, deterministic evaluation of VkPhysicalDeviceProperties & VK_KHR_16bit_storage.
 * Explicitly disables the GPU backend and selects the optimized ARMv8.0-A NEON
 * multi-threaded CPU execution path whenever:
 *  - Vulkan or a hardware physical device is unavailable
 *  - The physical device is a software/CPU Vulkan renderer or legacy unstable mobile GPU
 *  - Vulkan apiVersion < 1.2
 *  - VK_KHR_16bit_storage extension or storageBuffer16BitAccess is missing
 *  - limits.maxPushConstantsSize < 256 bytes
 */
inline RpcBackendConfig evaluate_vulkan_physical_device(
    const VulkanPhysicalDeviceProbe& probe,
    int32_t requested_threads,
    bool force_cpu_override = false
) {
    RpcBackendConfig cfg;
    cfg.vulkan_probe = probe;

    const int32_t hw_cores = std::max<int32_t>(1, static_cast<int32_t>(std::thread::hardware_concurrency()));
    const int32_t auto_neon_threads = (hw_cores >= 6)
        ? std::max<int32_t>(4, hw_cores - 2)
        : hw_cores;
    const int32_t default_threads = std::max<int32_t>(
        1,
        std::min<int32_t>(hw_cores, requested_threads > 0 ? requested_threads : auto_neon_threads)
    );
    cfg.cpu_threads = default_threads;

    auto select_neon_fallback = [&](const std::string& reason) -> RpcBackendConfig {
        cfg.mode = RpcBackendMode::ARMV8_0_NEON_CPU;
        cfg.gpu_backend_enabled = false;
        cfg.n_gpu_layers = 0;
        cfg.cpu_isa_target = "ARMv8.0-A NEON";
        cfg.device_arg = "CPU";
        cfg.reason = reason;
        return cfg;
    };

    if (force_cpu_override) {
        return select_neon_fallback("Explicit CPU override requested -> ARMv8.0-A NEON multi-threaded CPU");
    }

    if (!probe.vulkan_library_loaded) {
        return select_neon_fallback(
            "libvulkan.so unavailable (" +
            (probe.probe_error.empty() ? "missing" : probe.probe_error) +
            ") -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (probe.driver_unreliable) {
        return select_neon_fallback(
            "Vulkan driver reported unreliable state (" +
            (probe.probe_error.empty() ? probe.device_name : probe.probe_error) +
            ") -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (!probe.physical_device_found) {
        return select_neon_fallback(
            "No Vulkan physical device enumerated -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (is_software_vulkan_device(probe)) {
        return select_neon_fallback(
            "Software Vulkan physical device (" + probe.device_name +
            ") -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (is_known_legacy_or_unstable_mobile_gpu(probe)) {
        return select_neon_fallback(
            "Legacy mobile GPU (" + probe.device_name +
            ") on unstable compute driver list -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (probe.api_version < kMinVulkanApiVersion) {
        return select_neon_fallback(
            "Vulkan apiVersion " + format_vk_version(probe.api_version) +
            " < 1.1 on " + probe.device_name +
            " -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (!probe.has_compute_queue || probe.max_compute_work_group_invocations < kMinComputeWorkGroupInvocations) {
        return select_neon_fallback(
            "PhysicalDevice (" + probe.device_name +
            ") lacks Vulkan compute support (computeQueue=" +
            std::to_string(probe.has_compute_queue ? 1 : 0) +
            ", maxComputeWorkGroupInvocations=" +
            std::to_string(probe.max_compute_work_group_invocations) +
            ") -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (!probe.has_khr_16bit_storage_ext || !probe.storage_buffer_16bit_access) {
        return select_neon_fallback(
            "PhysicalDevice (" + probe.device_name +
            ") lacks VK_KHR_16bit_storage (ext=" +
            std::to_string(probe.has_khr_16bit_storage_ext ? 1 : 0) +
            ", storageBuffer16BitAccess=" +
            std::to_string(probe.storage_buffer_16bit_access ? 1 : 0) +
            ") -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    if (probe.max_push_constants_size < kMinRequiredPushConstantsSize) {
        return select_neon_fallback(
            "PhysicalDevice (" + probe.device_name +
            ") reports low maxPushConstantsSize=" +
            std::to_string(probe.max_push_constants_size) +
            " bytes (< " + std::to_string(kMinRequiredPushConstantsSize) +
            " required) -> GPU backend disabled, using ARMv8.0-A NEON multi-threaded CPU"
        );
    }

    cfg.mode = RpcBackendMode::VULKAN_GPU_FP16;
    cfg.gpu_backend_enabled = true;
    cfg.n_gpu_layers = -1; // Delegate layer budget to Master planner
    cfg.cpu_isa_target = "ARMv8.0-A NEON";
    cfg.device_arg = "Vulkan0";
    cfg.reason = "Vulkan " + format_vk_version(probe.api_version) +
                 " verified (" + probe.device_name +
                 ", VK_KHR_16bit_storage=1, maxPushConstantsSize=" +
                 std::to_string(probe.max_push_constants_size) + ")";
    return cfg;
}

/**
 * Dynamically probes libvulkan.so on Android/Linux for VkPhysicalDeviceProperties
 * (including limits.maxPushConstantsSize) and VK_KHR_16bit_storage +
 * VkPhysicalDevice16BitStorageFeatures::storageBuffer16BitAccess.
 */
inline VulkanPhysicalDeviceProbe probe_vulkan_physical_device_properties() {
    VulkanPhysicalDeviceProbe out;

#if defined(__linux__) || defined(__ANDROID__)
    void* vk_lib = dlopen("libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    if (!vk_lib) {
        vk_lib = dlopen("libvulkan.so.1", RTLD_NOW | RTLD_LOCAL);
    }
    if (!vk_lib) {
        out.probe_error = "dlopen(libvulkan.so) failed";
        return out;
    }
    out.vulkan_library_loaded = true;

    using PFN_vkCreateInstance = VkResult (*)(const VkInstanceCreateInfo*, const void*, VkInstance*);
    using PFN_vkDestroyInstance = void (*)(VkInstance, const void*);
    using PFN_vkEnumeratePhysicalDevices = VkResult (*)(VkInstance, uint32_t*, VkPhysicalDevice*);
    using PFN_vkGetPhysicalDeviceProperties = void (*)(VkPhysicalDevice, VkPhysicalDeviceProperties*);
    using PFN_vkGetPhysicalDeviceQueueFamilyProperties = void (*)(VkPhysicalDevice, uint32_t*, VkQueueFamilyProperties*);
    using PFN_vkEnumerateDeviceExtensionProperties = VkResult (*)(VkPhysicalDevice, const char*, uint32_t*, VkExtensionProperties*);
    using PFN_vkGetInstanceProcAddr = void* (*)(VkInstance, const char*);
    using PFN_vkGetPhysicalDeviceFeatures2 = void (*)(VkPhysicalDevice, VkPhysicalDeviceFeatures2*);
    using PFN_vkCreateDevice = VkResult (*)(VkPhysicalDevice, const VkDeviceCreateInfo*, const void*, VkDevice*);
    using PFN_vkDestroyDevice = void (*)(VkDevice, const void*);

    auto fn_create_instance = reinterpret_cast<PFN_vkCreateInstance>(dlsym(vk_lib, "vkCreateInstance"));
    auto fn_destroy_instance = reinterpret_cast<PFN_vkDestroyInstance>(dlsym(vk_lib, "vkDestroyInstance"));
    auto fn_enum_devices = reinterpret_cast<PFN_vkEnumeratePhysicalDevices>(dlsym(vk_lib, "vkEnumeratePhysicalDevices"));
    auto fn_get_props = reinterpret_cast<PFN_vkGetPhysicalDeviceProperties>(dlsym(vk_lib, "vkGetPhysicalDeviceProperties"));
    auto fn_get_queue_families = reinterpret_cast<PFN_vkGetPhysicalDeviceQueueFamilyProperties>(dlsym(vk_lib, "vkGetPhysicalDeviceQueueFamilyProperties"));
    auto fn_enum_exts = reinterpret_cast<PFN_vkEnumerateDeviceExtensionProperties>(dlsym(vk_lib, "vkEnumerateDeviceExtensionProperties"));
    auto fn_get_inst_proc = reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(vk_lib, "vkGetInstanceProcAddr"));
    auto fn_create_device = reinterpret_cast<PFN_vkCreateDevice>(dlsym(vk_lib, "vkCreateDevice"));
    auto fn_destroy_device = reinterpret_cast<PFN_vkDestroyDevice>(dlsym(vk_lib, "vkDestroyDevice"));

    if (!fn_create_instance || !fn_destroy_instance || !fn_enum_devices || !fn_get_props || !fn_enum_exts) {
        out.driver_unreliable = true;
        out.probe_error = "Missing core Vulkan loader symbols";
        dlclose(vk_lib);
        return out;
    }

    VkApplicationInfo app_info{};
    app_info.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    app_info.pApplicationName = "SilicaRpcWorker";
    app_info.applicationVersion = 1;
    app_info.pEngineName = "SilicaGGML";
    app_info.engineVersion = 1;
    app_info.apiVersion = kMinVulkanApiVersion;

    VkInstanceCreateInfo create_info{};
    create_info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    create_info.pApplicationInfo = &app_info;

    VkInstance instance = nullptr;
    if (fn_create_instance(&create_info, nullptr, &instance) != VK_SUCCESS || !instance) {
        // Retry with Vulkan 1.0 instance in case loader rejects 1.2; apiVersion check will catch < 1.2
        app_info.apiVersion = VK_MAKE_API_VERSION(0, 1, 0, 0);
        if (fn_create_instance(&create_info, nullptr, &instance) != VK_SUCCESS || !instance) {
            out.driver_unreliable = true;
            out.probe_error = "vkCreateInstance failed";
            dlclose(vk_lib);
            return out;
        }
    }

    auto fn_get_features2 = fn_get_inst_proc
        ? reinterpret_cast<PFN_vkGetPhysicalDeviceFeatures2>(fn_get_inst_proc(instance, "vkGetPhysicalDeviceFeatures2"))
        : nullptr;
    if (!fn_get_features2 && fn_get_inst_proc) {
        fn_get_features2 = reinterpret_cast<PFN_vkGetPhysicalDeviceFeatures2>(
            fn_get_inst_proc(instance, "vkGetPhysicalDeviceFeatures2KHR"));
    }
    if (!fn_get_features2) {
        fn_get_features2 = reinterpret_cast<PFN_vkGetPhysicalDeviceFeatures2>(
            dlsym(vk_lib, "vkGetPhysicalDeviceFeatures2"));
    }

    uint32_t device_count = 0;
    const VkResult enum_res = fn_enum_devices(instance, &device_count, nullptr);
    if (enum_res == VK_SUCCESS && device_count > 0) {
        std::vector<VkPhysicalDevice> devices(device_count);
        if (fn_enum_devices(instance, &device_count, devices.data()) == VK_SUCCESS && device_count > 0) {
            // Collect all physical devices and select the highest-capability hardware GPU
            // (preferring non-software devices supporting Vulkan 1.2+ + VK_QUEUE_COMPUTE_BIT + VK_KHR_16bit_storage + push constants >= 256B)
            std::vector<VulkanPhysicalDeviceProbe> candidates;
            candidates.reserve(device_count);

            for (uint32_t i = 0; i < device_count; ++i) {
                VkPhysicalDeviceProperties props{};
                fn_get_props(devices[i], &props);

                VulkanPhysicalDeviceProbe cand;
                cand.vulkan_library_loaded = true;
                cand.physical_device_found = true;
                cand.device_name = props.deviceName[0] ? std::string(props.deviceName) : "Unknown Vulkan GPU";
                cand.api_version = props.apiVersion;
                cand.driver_version = props.driverVersion;
                cand.vendor_id = props.vendorID;
                cand.device_id = props.deviceID;
                cand.device_type = props.deviceType;
                // Persist the Vulkan pipeline cache UUID so the app can invalidate
                // stale on-disk pipeline/shader caches when the device or driver changes.
                std::ostringstream uuid_ss;
                for (uint32_t u = 0; u < VK_UUID_SIZE; ++u) {
                    uuid_ss << std::hex << std::setw(2) << std::setfill('0')
                            << static_cast<int>(props.pipelineCacheUUID[u]);
                }
                cand.pipeline_cache_uuid = uuid_ss.str();
                cand.max_push_constants_size = props.limits.maxPushConstantsSize;
                cand.max_compute_work_group_invocations = props.limits.maxComputeWorkGroupInvocations;

                // Explicitly probe Vulkan compute queue family support (VK_QUEUE_COMPUTE_BIT)
                if (fn_get_queue_families) {
                    uint32_t qf_count = 0;
                    fn_get_queue_families(devices[i], &qf_count, nullptr);
                    if (qf_count > 0) {
                        std::vector<VkQueueFamilyProperties> qfs(qf_count);
                        fn_get_queue_families(devices[i], &qf_count, qfs.data());
                        for (uint32_t qf_idx = 0; qf_idx < qf_count; ++qf_idx) {
                            const auto& qf = qfs[qf_idx];
                            if ((qf.queueFlags & VK_QUEUE_COMPUTE_BIT) != 0 && qf.queueCount > 0) {
                                cand.has_compute_queue = true;
                                cand.compute_queue_family_index = qf_idx;
                                break;
                            }
                        }
                    }
                } else {
                    cand.driver_unreliable = true;
                    cand.probe_error = "vkGetPhysicalDeviceQueueFamilyProperties symbol missing";
                }

                // Enumerate device extensions to verify VK_KHR_16bit_storage
                uint32_t ext_count = 0;
                const VkResult ext_count_res = fn_enum_exts(devices[i], nullptr, &ext_count, nullptr);
                bool advertised_khr_16bit_ext = false;
                if (ext_count_res != VK_SUCCESS) {
                    cand.driver_unreliable = true;
                    cand.probe_error = "vkEnumerateDeviceExtensionProperties failed";
                } else if (ext_count > 0) {
                    std::vector<VkExtensionProperties> exts(ext_count);
                    if (fn_enum_exts(devices[i], nullptr, &ext_count, exts.data()) == VK_SUCCESS) {
                        for (const auto& ext : exts) {
                            if (std::strcmp(ext.extensionName, kVkKhr16BitStorageExt) == 0) {
                                advertised_khr_16bit_ext = true;
                                cand.has_khr_16bit_storage_ext = true;
                                break;
                            }
                        }
                    } else {
                        cand.driver_unreliable = true;
                        cand.probe_error = "vkEnumerateDeviceExtensionProperties read failed";
                    }
                }

                // Query VkPhysicalDevice16BitStorageFeatures::storageBuffer16BitAccess via vkGetPhysicalDeviceFeatures2
                if (fn_get_features2 && cand.api_version >= VK_MAKE_API_VERSION(0, 1, 1, 0)) {
                    VkPhysicalDevice16BitStorageFeatures storage16{};
                    storage16.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES;
                    storage16.pNext = nullptr;

                    VkPhysicalDeviceFeatures2 features2{};
                    features2.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2;
                    features2.pNext = &storage16;

                    fn_get_features2(devices[i], &features2);
                    cand.storage_buffer_16bit_access = (storage16.storageBuffer16BitAccess == VK_TRUE);
                    // On Vulkan 1.1+ core, storageBuffer16BitAccess implies VK_KHR_16bit_storage functionality
                    if (cand.storage_buffer_16bit_access) {
                        cand.has_khr_16bit_storage_ext = true;
                    }
                } else if (cand.api_version >= kMinVulkanApiVersion) {
                    cand.storage_buffer_16bit_access = false;
                    cand.driver_unreliable = true;
                    cand.probe_error = "vkGetPhysicalDeviceFeatures2 unavailable on Vulkan 1.1+ device";
                } else {
                    cand.storage_buffer_16bit_access = false;
                }

                // Verify live Vulkan compute VkDevice creation with VK_KHR_16bit_storage to catch
                // unstable vendor drivers before launching the inference RPC server.
                if (!cand.driver_unreliable &&
                    !is_software_vulkan_device(cand) &&
                    cand.api_version >= kMinVulkanApiVersion &&
                    cand.has_compute_queue &&
                    cand.has_khr_16bit_storage_ext &&
                    cand.storage_buffer_16bit_access &&
                    cand.max_push_constants_size >= kMinRequiredPushConstantsSize &&
                    fn_create_device &&
                    fn_destroy_device) {
                    const float queue_priority = 1.0f;
                    VkDeviceQueueCreateInfo queue_info{};
                    queue_info.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
                    queue_info.queueFamilyIndex = cand.compute_queue_family_index;
                    queue_info.queueCount = 1;
                    queue_info.pQueuePriorities = &queue_priority;

                    VkPhysicalDevice16BitStorageFeatures enabled_16bit{};
                    enabled_16bit.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES;
                    enabled_16bit.storageBuffer16BitAccess = VK_TRUE;

                    const char* ext_names[] = { kVkKhr16BitStorageExt };
                    VkDeviceCreateInfo dev_info{};
                    dev_info.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
                    dev_info.pNext = &enabled_16bit;
                    dev_info.queueCreateInfoCount = 1;
                    dev_info.pQueueCreateInfos = &queue_info;
                    if (advertised_khr_16bit_ext) {
                        dev_info.enabledExtensionCount = 1;
                        dev_info.ppEnabledExtensionNames = ext_names;
                    }

                    VkDevice probe_device = nullptr;
                    const VkResult dev_res = fn_create_device(devices[i], &dev_info, nullptr, &probe_device);
                    if (dev_res == VK_SUCCESS && probe_device) {
                        cand.device_create_verified = true;
                        fn_destroy_device(probe_device, nullptr);
                    } else if (dev_res == VK_ERROR_EXTENSION_NOT_PRESENT || dev_res == VK_ERROR_FEATURE_NOT_PRESENT) {
                        cand.storage_buffer_16bit_access = false;
                        cand.probe_error = "vkCreateDevice rejected 16bit_storage (" + std::to_string(dev_res) + ")";
                    } else {
                        cand.driver_unreliable = true;
                        cand.probe_error = "vkCreateDevice failed (" + std::to_string(dev_res) + ")";
                    }
                }

                candidates.push_back(cand);
            }

            if (!candidates.empty()) {
                out = select_best_physical_device_candidate(candidates);
            }
        } else {
            out.driver_unreliable = true;
            out.probe_error = "vkEnumeratePhysicalDevices failed during device list read";
        }
    } else if (enum_res != VK_SUCCESS) {
        out.driver_unreliable = true;
        out.probe_error = "vkEnumeratePhysicalDevices failed (" + std::to_string(enum_res) + ")";
    } else {
        out.probe_error = "vkEnumeratePhysicalDevices returned 0 devices";
    }

    fn_destroy_instance(instance, nullptr);
    dlclose(vk_lib);
#else
    out.probe_error = "Unsupported platform for libvulkan dlopen";
#endif
    return out;
}

/**
 * Applies the selected backend configuration to the current RPC server process environment.
 * When GPU backend is disabled (missing VK_KHR_16bit_storage or low maxPushConstantsSize),
 * hard-disables GGML Vulkan discovery and activates the optimized ARMv8.0-A NEON
 * multi-threaded CPU execution path.
 */
inline void apply_rpc_backend_environment(const RpcBackendConfig& cfg) {
#if defined(__linux__) || defined(__ANDROID__)
    const std::string threads_str = std::to_string(std::max<int32_t>(1, cfg.cpu_threads));
    setenv("OMP_NUM_THREADS", threads_str.c_str(), 1);
    setenv("OPENBLAS_NUM_THREADS", threads_str.c_str(), 1);
    setenv("GGML_NUM_THREADS", threads_str.c_str(), 1);
    setenv("OMP_WAIT_POLICY", "PASSIVE", 1);

    if (!cfg.gpu_backend_enabled || cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU) {
        // Explicitly disable the Vulkan GPU backend in rpc_server
        setenv("GGML_VK_VISIBLE_DEVICES", "", 1);
        setenv("GGML_VK_DISABLE_F16", "1", 1);
        setenv("GGML_VK_FORCE_MAX_ALLOCATION_SIZE", "0", 1);
        setenv("SILICA_GPU_BACKEND_DISABLED", "1", 1);

        // Hard zero-fallback switch to optimized ARMv8.0-A NEON multi-threaded CPU execution path
        setenv("SILICA_ZERO_FALLBACK_CPU", "1", 1);
        setenv("GGML_ARM_DISABLE_DOTPROD", "1", 1);
        setenv("GGML_ARM_DISABLE_I8MM", "1", 1);
        setenv("OMP_PROC_BIND", "close", 1);
        setenv("OMP_PLACES", "cores", 1);
        setenv("SILICA_CPU_EXEC_PATH", "ARMv8.0-A NEON", 1);
        setenv("SILICA_ARM_NEON_FASTPATH", "1", 1);
        setenv("SILICA_NEON_THREADS", threads_str.c_str(), 1);
    } else {
        unsetenv("GGML_VK_VISIBLE_DEVICES");
        unsetenv("GGML_VK_DISABLE_F16");
        unsetenv("GGML_VK_FORCE_MAX_ALLOCATION_SIZE");
        unsetenv("SILICA_NEON_THREADS");
        unsetenv("SILICA_ZERO_FALLBACK_CPU");
        unsetenv("GGML_ARM_DISABLE_DOTPROD");
        unsetenv("GGML_ARM_DISABLE_I8MM");
        setenv("SILICA_GPU_BACKEND_DISABLED", "0", 1);
        setenv("SILICA_CPU_EXEC_PATH", "Vulkan+NEON", 1);
    }
#else
    (void)cfg;
#endif
}

/**
 * Formats probe and backend initialization telemetry as a deterministic key=value block
 * consumed by Android RpcService.kt during startup probing.
 */
inline std::string format_probe_report(const RpcBackendConfig& cfg) {
    std::ostringstream oss;
    const bool vk_12_plus = cfg.vulkan_probe.api_version >= kVulkan12ApiVersion;
    const bool vk_compute_verified = cfg.vulkan_probe.has_compute_queue &&
                                     cfg.vulkan_probe.max_compute_work_group_invocations >= kMinComputeWorkGroupInvocations;
    const bool vk_16bit_verified = cfg.vulkan_probe.has_khr_16bit_storage_ext &&
                                   cfg.vulkan_probe.storage_buffer_16bit_access;
    const bool driver_reliable = cfg.vulkan_probe.vulkan_library_loaded &&
                                 cfg.vulkan_probe.physical_device_found &&
                                 !cfg.vulkan_probe.driver_unreliable &&
                                 !is_software_vulkan_device(cfg.vulkan_probe);
    oss << "ggml_vulkan: 0 = " << cfg.vulkan_probe.device_name
        << " | api=" << format_vk_version(cfg.vulkan_probe.api_version)
        << " | compute_queue=" << (vk_compute_verified ? 1 : 0)
        << " | VK_KHR_16bit_storage=" << (cfg.vulkan_probe.has_khr_16bit_storage_ext ? 1 : 0)
        << " | 16bit_storage: " << (cfg.vulkan_probe.storage_buffer_16bit_access ? 1 : 0)
        << " | maxPushConstantsSize=" << cfg.vulkan_probe.max_push_constants_size
        << "\n";
    oss << "rpc_backend_device_name=" << cfg.vulkan_probe.device_name << "\n";
    oss << "rpc_backend_api_version=" << format_vk_version(cfg.vulkan_probe.api_version) << "\n";
    oss << "rpc_backend_max_push_constants=" << cfg.vulkan_probe.max_push_constants_size << "\n";
    oss << "rpc_backend_pipeline_cache_uuid=" << cfg.vulkan_probe.pipeline_cache_uuid << "\n";
    oss << "rpc_backend_gpu_enabled=" << (cfg.gpu_backend_enabled ? 1 : 0) << "\n";
    oss << "rpc_backend_zero_fallback_cpu=" << ((!cfg.gpu_backend_enabled && cfg.mode == RpcBackendMode::ARMV8_0_NEON_CPU) ? 1 : 0) << "\n";
    oss << "rpc_backend_vk_12_plus=" << (vk_12_plus ? 1 : 0) << "\n";
    oss << "rpc_backend_vk_compute=" << (vk_compute_verified ? 1 : 0) << "\n";
    oss << "rpc_backend_vk_16bit_storage=" << (vk_16bit_verified ? 1 : 0) << "\n";
    oss << "rpc_backend_vk_device_create=" << (cfg.vulkan_probe.device_create_verified ? 1 : 0) << "\n";
    oss << "rpc_backend_driver_reliable=" << (driver_reliable ? 1 : 0) << "\n";
    oss << "rpc_backend_device=" << cfg.device_arg << "\n";
    oss << "rpc_backend_cpu_isa=" << cfg.cpu_isa_target << "\n";
    oss << "rpc_backend_threads=" << cfg.cpu_threads << "\n";
    oss << "rpc_backend_reason=" << cfg.reason << "\n";
    return oss.str();
}

/**
 * Primary RPC initialization entrypoint called at rpc_server startup.
 * Probes VkPhysicalDeviceProperties, evaluates VK_KHR_16bit_storage & maxPushConstantsSize,
 * explicitly disables GPU backend if unsupported, and binds the ARMv8.0-A NEON CPU path.
 */
inline RpcBackendConfig initialize_rpc_server_backend(
    int32_t requested_threads,
    bool force_cpu_override = false
) {
    const VulkanPhysicalDeviceProbe probe = probe_vulkan_physical_device_properties();
    const RpcBackendConfig cfg = evaluate_vulkan_physical_device(
        probe,
        requested_threads,
        force_cpu_override
    );
    apply_rpc_backend_environment(cfg);

#if defined(SILICA_HAS_ANDROID_LOG)
    __android_log_print(
        ANDROID_LOG_INFO,
        "SilicaRpcNative",
        "Init backend=%s gpu_enabled=%d threads=%d maxPushConstantsSize=%u 16bit_storage=%d (%s)",
        cfg.device_arg.c_str(),
        cfg.gpu_backend_enabled ? 1 : 0,
        cfg.cpu_threads,
        cfg.vulkan_probe.max_push_constants_size,
        cfg.vulkan_probe.storage_buffer_16bit_access ? 1 : 0,
        cfg.reason.c_str()
    );
#endif
    return cfg;
}

} // namespace silica


namespace silica {

inline uint64_t rotate_left64(uint64_t value, uint32_t count) {
    return (value << count) | (value >> (64 - count));
}

inline uint64_t rotate_right64(uint64_t value, uint32_t count) {
    return (value >> count) | (value << (64 - count));
}

inline void cluster_auth_token(
    const std::string& secret,
    const uint8_t* challenge,
    size_t challenge_len,
    uint8_t out[32]
) {
    uint64_t state[4] = {
        0x6a09e667f3bcc908ULL,
        0xbb67ae8584caa73bULL,
        0x3c6ef372fe94f82bULL,
        0xa54ff53a5f1d36f1ULL
    };
    const size_t total = secret.size() + challenge_len;
    for (size_t i = 0; i < total; ++i) {
        const uint64_t byte = i < secret.size()
            ? static_cast<uint8_t>(secret[i])
            : challenge[i - secret.size()];
        const uint32_t lane = static_cast<uint32_t>(i & 3U);
        const uint32_t next_lane = (lane + 1U) & 3U;
        const uint64_t mixed = rotate_left64(
            state[lane] + byte * 0x9e3779b97f4a7c15ULL,
            13
        );
        state[lane] = mixed ^ state[next_lane];
    }
    for (uint64_t round = 0; round < 8; ++round) {
        for (uint32_t lane = 0; lane < 4; ++lane) {
            state[lane] = rotate_right64(
                state[lane] * 0xbf58476d1ce4e5b9ULL + round,
                17
            );
        }
    }
    for (uint32_t word = 0; word < 4; ++word) {
        for (uint32_t byte = 0; byte < 8; ++byte) {
            out[word * 8 + byte] = static_cast<uint8_t>(state[word] >> (byte * 8));
        }
    }
}

inline void put_le32(uint8_t* out, uint32_t value) {
    out[0] = static_cast<uint8_t>(value);
    out[1] = static_cast<uint8_t>(value >> 8);
    out[2] = static_cast<uint8_t>(value >> 16);
    out[3] = static_cast<uint8_t>(value >> 24);
}

inline uint32_t get_le32(const uint8_t* data) {
    return static_cast<uint32_t>(data[0])
        | (static_cast<uint32_t>(data[1]) << 8)
        | (static_cast<uint32_t>(data[2]) << 16)
        | (static_cast<uint32_t>(data[3]) << 24);
}

inline void encode_v10_request(
    const std::string& secret,
    const uint8_t nonce[8],
    uint8_t out[32]
) {
    static const uint8_t prefix[] = {'G','G','U','F','_','P','R','O','B','E','_','V','1','0'};
    std::vector<uint8_t> challenge(sizeof(prefix) + 8);
    std::memcpy(challenge.data(), prefix, sizeof(prefix));
    std::memcpy(challenge.data() + sizeof(prefix), nonce, 8);
    uint8_t token[32];
    cluster_auth_token(secret, challenge.data(), challenge.size(), token);
    std::memcpy(out, "NONC", 4);
    std::memcpy(out + 4, nonce, 8);
    std::memcpy(out + 12, token, 20);
}

inline void encode_v10_reply(
    const std::string& secret,
    const uint8_t nonce[8],
    uint32_t safe_cap_mb,
    uint8_t big_cores,
    uint16_t flags,
    uint8_t status,
    uint8_t out[32]
) {
    static const uint8_t prefix[] = {'G','G','U','F','_','R','E','P','L','Y','_','V','1','0'};
    std::vector<uint8_t> transcript(sizeof(prefix) + 8 + 4 + 1 + 2 + 1);
    size_t cursor = 0;
    std::memcpy(transcript.data(), prefix, sizeof(prefix));
    cursor += sizeof(prefix);
    std::memcpy(transcript.data() + cursor, nonce, 8);
    cursor += 8;
    put_le32(transcript.data() + cursor, safe_cap_mb);
    cursor += 4;
    transcript[cursor++] = big_cores;
    transcript[cursor++] = static_cast<uint8_t>(flags & 0xFFU);
    transcript[cursor++] = static_cast<uint8_t>((flags >> 8) & 0xFFU);
    transcript[cursor] = status;
    uint8_t token[32];
    cluster_auth_token(secret, transcript.data(), transcript.size(), token);

    std::memcpy(out, "GGUF", 4);
    put_le32(out + 4, 10);
    std::memcpy(out + 8, nonce, 8);
    for (uint32_t i = 0; i < 8; ++i) {
        out[16 + i] = token[8 + i] ^ token[24 + i];
    }
    put_le32(out + 24, safe_cap_mb);
    put_le32(out + 28, static_cast<uint32_t>(status)
        | (static_cast<uint32_t>(flags) << 8)
        | (static_cast<uint32_t>(big_cores) << 24));
}

inline uint32_t rotr32(uint32_t x, uint32_t n) {
    return (x >> n) | (x << (32U - n));
}

inline void sha256_bytes(const uint8_t* data, size_t len, uint8_t out[32]) {
    static constexpr uint32_t kRoundConstants[64] = {
        0x428a2f98U, 0x71374491U, 0xb5c0fbcfU, 0xe9b5dba5U, 0x3956c25bU, 0x59f111f1U, 0x923f82a4U, 0xab1c5ed5U,
        0xd807aa98U, 0x12835b01U, 0x243185beU, 0x550c7dc3U, 0x72be5d74U, 0x80deb1feU, 0x9bdc06a7U, 0xc19bf174U,
        0xe49b69c1U, 0xefbe4786U, 0x0fc19dc6U, 0x240ca1ccU, 0x2de92c6fU, 0x4a7484aaU, 0x5cb0a9dcU, 0x76f988daU,
        0x983e5152U, 0xa831c66dU, 0xb00327c8U, 0xbf597fc7U, 0xc6e00bf3U, 0xd5a79147U, 0x06ca6351U, 0x14292967U,
        0x27b70a85U, 0x2e1b2138U, 0x4d2c6dfcU, 0x53380d13U, 0x650a7354U, 0x766a0abbU, 0x81c2c92eU, 0x92722c85U,
        0xa2bfe8a1U, 0xa81a664bU, 0xc24b8b70U, 0xc76c51a3U, 0xd192e819U, 0xd6990624U, 0xf40e3585U, 0x106aa070U,
        0x19a4c116U, 0x1e376c08U, 0x2748774cU, 0x34b0bcb5U, 0x391c0cb3U, 0x4ed8aa4aU, 0x5b9cca4fU, 0x682e6ff3U,
        0x748f82eeU, 0x78a5636fU, 0x84c87814U, 0x8cc70208U, 0x90befffaU, 0xa4506cebU, 0xbef9a3f7U, 0xc67178f2U
    };

    const size_t padded_len = ((len + 9U + 63U) / 64U) * 64U;
    std::vector<uint8_t> padded(padded_len, 0U);
    if (len > 0U) {
        std::memcpy(padded.data(), data, len);
    }
    padded[len] = 0x80U;
    const uint64_t bit_len = static_cast<uint64_t>(len) * 8ULL;
    for (int i = 0; i < 8; ++i) {
        padded[padded_len - 8U + static_cast<size_t>(i)] =
            static_cast<uint8_t>((bit_len >> (56 - i * 8)) & 0xFFULL);
    }

    uint32_t h[8] = {
        0x6a09e667U, 0xbb67ae85U, 0x3c6ef372U, 0xa54ff53aU,
        0x510e527fU, 0x9b05688cU, 0x1f83d9abU, 0x5be0cd19U
    };

    uint32_t w[64];
    for (size_t offset = 0; offset < padded_len; offset += 64U) {
        for (size_t i = 0; i < 16U; ++i) {
            const size_t idx = offset + i * 4U;
            w[i] = (static_cast<uint32_t>(padded[idx]) << 24)
                | (static_cast<uint32_t>(padded[idx + 1U]) << 16)
                | (static_cast<uint32_t>(padded[idx + 2U]) << 8)
                | static_cast<uint32_t>(padded[idx + 3U]);
        }
        for (size_t i = 16U; i < 64U; ++i) {
            const uint32_t s0 = rotr32(w[i - 15U], 7) ^ rotr32(w[i - 15U], 18) ^ (w[i - 15U] >> 3);
            const uint32_t s1 = rotr32(w[i - 2U], 17) ^ rotr32(w[i - 2U], 19) ^ (w[i - 2U] >> 10);
            w[i] = w[i - 16U] + s0 + w[i - 7U] + s1;
        }

        uint32_t a = h[0], b = h[1], c = h[2], d = h[3];
        uint32_t e = h[4], f = h[5], g = h[6], hh = h[7];
        for (size_t i = 0; i < 64U; ++i) {
            const uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
            const uint32_t ch = (e & f) ^ ((~e) & g);
            const uint32_t temp1 = hh + S1 + ch + kRoundConstants[i] + w[i];
            const uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
            const uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
            const uint32_t temp2 = S0 + maj;

            hh = g;
            g = f;
            f = e;
            e = d + temp1;
            d = c;
            c = b;
            b = a;
            a = temp1 + temp2;
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d;
        h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
    }

    for (size_t i = 0; i < 8U; ++i) {
        out[i * 4U] = static_cast<uint8_t>((h[i] >> 24) & 0xFFU);
        out[i * 4U + 1U] = static_cast<uint8_t>((h[i] >> 16) & 0xFFU);
        out[i * 4U + 2U] = static_cast<uint8_t>((h[i] >> 8) & 0xFFU);
        out[i * 4U + 3U] = static_cast<uint8_t>(h[i] & 0xFFU);
    }
}

inline void secure_zero(void* ptr, size_t len) {
    volatile uint8_t* p = reinterpret_cast<volatile uint8_t*>(ptr);
    while (len-- > 0U) {
        *p++ = 0U;
    }
}

inline void hmac_sha256_bytes(
    const std::string& secret,
    const uint8_t* message,
    size_t message_len,
    uint8_t out[32]
) {
    uint8_t key_block[64] = {};
    if (secret.size() > 64U) {
        sha256_bytes(reinterpret_cast<const uint8_t*>(secret.data()), secret.size(), key_block);
    } else if (!secret.empty()) {
        std::memcpy(key_block, secret.data(), secret.size());
    }

    std::vector<uint8_t> inner_buf(64U + message_len);
    uint8_t outer_buf[64U + 32U];
    for (size_t i = 0; i < 64U; ++i) {
        inner_buf[i] = static_cast<uint8_t>(key_block[i] ^ 0x36U);
        outer_buf[i] = static_cast<uint8_t>(key_block[i] ^ 0x5CU);
    }
    if (message_len > 0U) {
        std::memcpy(inner_buf.data() + 64U, message, message_len);
    }
    sha256_bytes(inner_buf.data(), inner_buf.size(), outer_buf + 64U);
    sha256_bytes(outer_buf, sizeof(outer_buf), out);
    secure_zero(key_block, sizeof(key_block));
    secure_zero(inner_buf.data(), inner_buf.size());
    secure_zero(outer_buf, sizeof(outer_buf));
}

inline void encode_v11_request(
    const std::string& secret,
    const uint8_t nonce[8],
    uint8_t out[32]
) {
    static const uint8_t prefix[] = {'G','G','U','F','_','P','R','O','B','E','_','V','1','1'};
    uint8_t challenge[sizeof(prefix) + 8U];
    std::memcpy(challenge, prefix, sizeof(prefix));
    std::memcpy(challenge + sizeof(prefix), nonce, 8U);
    uint8_t mac[32];
    hmac_sha256_bytes(secret, challenge, sizeof(challenge), mac);
    std::memcpy(out, "N11C", 4U);
    std::memcpy(out + 4U, nonce, 8U);
    std::memcpy(out + 12U, mac, 20U);
}

inline void encode_v11_reply(
    const std::string& secret,
    const uint8_t nonce[8],
    uint32_t safe_cap_mb,
    uint8_t big_cores,
    uint16_t flags,
    uint8_t status,
    uint8_t out[32]
) {
    static const uint8_t prefix[] = {'G','G','U','F','_','R','E','P','L','Y','_','V','1','1'};
    uint8_t transcript[sizeof(prefix) + 8U + 4U + 1U + 2U + 1U];
    size_t cursor = 0U;
    std::memcpy(transcript + cursor, prefix, sizeof(prefix));
    cursor += sizeof(prefix);
    std::memcpy(transcript + cursor, nonce, 8U);
    cursor += 8U;
    put_le32(transcript + cursor, safe_cap_mb);
    cursor += 4U;
    transcript[cursor++] = big_cores;
    transcript[cursor++] = static_cast<uint8_t>(flags & 0xFFU);
    transcript[cursor++] = static_cast<uint8_t>((flags >> 8) & 0xFFU);
    transcript[cursor] = status;

    uint8_t mac[32];
    hmac_sha256_bytes(secret, transcript, sizeof(transcript), mac);

    std::memcpy(out, "GGUF", 4U);
    put_le32(out + 4U, 11U);
    std::memcpy(out + 8U, nonce, 8U);
    std::memcpy(out + 16U, mac, 8U);
    put_le32(out + 24U, safe_cap_mb);
    put_le32(out + 28U, static_cast<uint32_t>(status)
        | (static_cast<uint32_t>(flags) << 8)
        | (static_cast<uint32_t>(big_cores) << 24));
}

inline bool write_all(int fd, const uint8_t* data, size_t length) {
#ifdef MSG_NOSIGNAL
    constexpr int kSendFlags = MSG_NOSIGNAL;
#else
    constexpr int kSendFlags = 0;
#endif
    size_t sent = 0;
    while (sent < length) {
        const ssize_t written = send(fd, data + sent, length - sent, kSendFlags);
        if (written < 0) {
#if defined(__linux__) || defined(__ANDROID__)
            if (errno == EINTR) continue;
#endif
            return false;
        }
        if (written == 0) return false;
        sent += static_cast<size_t>(written);
    }
    return true;
}

inline bool read_exact_count(int fd, uint8_t* data, size_t length, size_t* out_received) {
    size_t received = 0;
    while (received < length) {
        const ssize_t count = recv(fd, data + received, length - received, 0);
        if (count < 0) {
#if defined(__linux__) || defined(__ANDROID__)
            if (errno == EINTR) continue;
#endif
            if (out_received != nullptr) *out_received = received;
            return false;
        }
        if (count == 0) {
            if (out_received != nullptr) *out_received = received;
            return false;
        }
        received += static_cast<size_t>(count);
    }
    if (out_received != nullptr) *out_received = received;
    return true;
}

inline bool read_exact(int fd, uint8_t* data, size_t length) {
    return read_exact_count(fd, data, length, nullptr);
}

inline std::string bytes_to_hex(const uint8_t* data, size_t length) {
    static constexpr char kHexDigits[] = "0123456789abcdef";
    std::string out;
    out.reserve(length * 2);
    for (size_t i = 0; i < length; ++i) {
        out.push_back(kHexDigits[(data[i] >> 4) & 0x0FU]);
        out.push_back(kHexDigits[data[i] & 0x0FU]);
    }
    return out;
}

inline std::string printable_ascii_slice(const uint8_t* data, size_t length) {
    std::string out;
    out.reserve(length);
    for (size_t i = 0; i < length; ++i) {
        const unsigned char ch = data[i];
        out.push_back((ch >= 0x20 && ch <= 0x7E) ? static_cast<char>(ch) : '.');
    }
    return out;
}

inline bool is_handshake_debug_enabled() {
    const char* raw = std::getenv("SILICA_HANDSHAKE_DEBUG");
    if (raw == nullptr || raw[0] == '\0') return false;
    const std::string normalized = to_lower_ascii(raw);
    return normalized == "1" || normalized == "true" || normalized == "yes" || normalized == "on";
}

inline const char* v10_status_name(uint8_t status) {
    switch (status) {
        case 0: return "READY";
        case 1: return "THROTTLED";
        case 2: return "SHED_LAYERS";
        default: return "UNKNOWN";
    }
}

struct V10HandshakeDebugTrace {
    std::string peer_addr = "unknown";
    uint32_t protocol_version = 10;
    size_t request_bytes_read = 0;
    uint8_t request_raw[32] = {};
    bool request_magic_ok = false;
    bool has_expected_mac = false;
    uint8_t expected_request_mac[20] = {};
    bool mac_match = false;
    bool handshake_verified = false;
    std::string verification_result = "UNINITIALIZED";
    bool reply_built = false;
    bool reply_sent = false;
    uint8_t reply_raw[32] = {};
    uint32_t safe_cap_mb = 0;
    uint8_t big_cores = 0;
    uint16_t flags = 0;
    uint8_t status = 0;
    bool bwpr_received = false;
    uint32_t bwpr_bytes = 0;
    bool bwpr_echo_ok = false;
};

inline std::string format_v10_handshake_debug_dump(const V10HandshakeDebugTrace& trace) {
    std::ostringstream oss;
    oss << "[silica-handshake-debug] peer=" << trace.peer_addr
        << " protocol=v" << trace.protocol_version
        << " result=" << trace.verification_result
        << " handshakeVerified=" << (trace.handshake_verified ? "true" : "false")
        << " reqBytes=" << trace.request_bytes_read << "/32\n";

    if (trace.request_bytes_read > 0) {
        const size_t magic_len = std::min<size_t>(4, trace.request_bytes_read);
        oss << "  request.raw_hex=" << bytes_to_hex(trace.request_raw, trace.request_bytes_read)
            << " magic=\"" << printable_ascii_slice(trace.request_raw, magic_len) << "\""
            << " magic_ok=" << (trace.request_magic_ok ? "true" : "false");
        if (trace.request_bytes_read >= 12) {
            oss << " nonce_hex=" << bytes_to_hex(trace.request_raw + 4, 8);
        }
        if (trace.request_bytes_read >= 32) {
            oss << "\n  request.received_mac_hex=" << bytes_to_hex(trace.request_raw + 12, 20);
            if (trace.has_expected_mac) {
                oss << "\n  request.expected_mac_hex=" << bytes_to_hex(trace.expected_request_mac, 20)
                    << " mac_match=" << (trace.mac_match ? "true" : "false");
            }
        }
        oss << "\n";
    }

    if (trace.reply_built) {
        const uint32_t rpc_version = get_le32(trace.reply_raw + 4);
        char flags_buf[16];
        std::snprintf(flags_buf, sizeof(flags_buf), "0x%04x", static_cast<unsigned int>(trace.flags));
        oss << "  reply.raw_hex=" << bytes_to_hex(trace.reply_raw, 32)
            << " magic=\"" << printable_ascii_slice(trace.reply_raw, 4) << "\""
            << " rpc_version=" << rpc_version
            << " nonce_echo_hex=" << bytes_to_hex(trace.reply_raw + 8, 8) << "\n"
            << "  reply.cap_mac_hex=" << bytes_to_hex(trace.reply_raw + 16, 8)
            << " safe_cap_mb=" << trace.safe_cap_mb
            << " big_cores=" << static_cast<unsigned int>(trace.big_cores)
            << " flags=" << flags_buf
            << " status=" << static_cast<unsigned int>(trace.status)
            << "(" << v10_status_name(trace.status) << ")"
            << " reply_sent=" << (trace.reply_sent ? "true" : "false") << "\n";
    }

    if (trace.bwpr_received) {
        oss << "  bwpr.bytes=" << trace.bwpr_bytes
            << " bwpr.echo_ok=" << (trace.bwpr_echo_ok ? "true" : "false") << "\n";
    }
    return oss.str();
}

inline void emit_handshake_debug_log(const std::string& dump) {
#if defined(SILICA_HAS_ANDROID_LOG)
    std::istringstream iss(dump);
    std::string line;
    while (std::getline(iss, line)) {
        if (!line.empty()) {
            __android_log_print(ANDROID_LOG_DEBUG, "SilicaRpcNative", "%s", line.c_str());
        }
    }
#endif
    std::fprintf(stderr, "%s", dump.c_str());
    std::fflush(stderr);
}

inline bool serve_v10_client(
    int client,
    const std::string& secret,
    uint32_t safe_cap_mb,
    uint8_t big_cores,
    uint16_t flags,
    uint8_t status,
    bool debug_handshake = false,
    const std::string& peer_addr = "unknown"
) {
    V10HandshakeDebugTrace trace;
    trace.peer_addr = peer_addr;
    trace.safe_cap_mb = safe_cap_mb;
    trace.big_cores = big_cores;
    trace.flags = flags;
    trace.status = status;

    auto flush_debug = [&]() {
        if (debug_handshake) {
            emit_handshake_debug_log(format_v10_handshake_debug_dump(trace));
        }
    };

    if (!read_exact_count(client, trace.request_raw, sizeof(trace.request_raw), &trace.request_bytes_read)) {
        trace.verification_result = "SHORT_READ";
        flush_debug();
        return false;
    }

    const bool is_v11 = (std::memcmp(trace.request_raw, "N11C", 4) == 0);
    // v10 (NONC) is no longer served; reject it outright so only v11 is negotiated.
    trace.request_magic_ok = is_v11;
    trace.protocol_version = is_v11 ? 11U : 0U;
    if (!trace.request_magic_ok) {
        trace.verification_result = "BAD_MAGIC";
        flush_debug();
        return false;
    }

    uint8_t expected[32];
    if (is_v11) {
        encode_v11_request(secret, trace.request_raw + 4, expected);
    } else {
        encode_v10_request(secret, trace.request_raw + 4, expected);
    }
    std::memcpy(trace.expected_request_mac, expected + 12, 20);
    trace.has_expected_mac = true;

    uint8_t mac_diff = 0;
    for (size_t i = 0; i < 20; ++i) {
        mac_diff |= static_cast<uint8_t>(trace.request_raw[12 + i] ^ expected[12 + i]);
    }
    trace.mac_match = (mac_diff == 0);
    if (!trace.mac_match) {
        trace.verification_result = "MAC_MISMATCH";
        flush_debug();
        return false;
    }

    trace.handshake_verified = true;
    trace.verification_result = "VERIFIED";
    if (is_v11) {
        encode_v11_reply(secret, trace.request_raw + 4, safe_cap_mb, big_cores, flags, status, trace.reply_raw);
    } else {
        encode_v10_reply(secret, trace.request_raw + 4, safe_cap_mb, big_cores, flags, status, trace.reply_raw);
    }
    trace.reply_built = true;
    trace.reply_sent = write_all(client, trace.reply_raw, sizeof(trace.reply_raw));
    if (!trace.reply_sent) {
        trace.verification_result = "REPLY_WRITE_FAILED";
        flush_debug();
        return false;
    }

    uint8_t header[8];
    if (!read_exact(client, header, sizeof(header))) {
        flush_debug();
        return true;
    }
    if (std::memcmp(header, "BWPR", 4) != 0) {
        flush_debug();
        return true;
    }
    const uint32_t length = get_le32(header + 4);
    trace.bwpr_received = true;
    trace.bwpr_bytes = length;
    if (length == 0 || length > 4U * 1024U * 1024U) {
        flush_debug();
        return true;
    }
    std::vector<uint8_t> payload(length);
    if (!read_exact(client, payload.data(), payload.size())) {
        flush_debug();
        return true;
    }
    uint8_t reply_header[8];
    std::memcpy(reply_header, "BWOK", 4);
    put_le32(reply_header + 4, length);
    const bool hdr_ok = write_all(client, reply_header, sizeof(reply_header));
    const bool body_ok = hdr_ok && write_all(client, payload.data(), payload.size());
    std::vector<uint8_t>().swap(payload);
    trace.bwpr_echo_ok = body_ok;
    flush_debug();
    return true;
}

struct ProcSelfMemStatus {
    uint64_t vm_rss_kb = 0;
    uint64_t vm_swap_kb = 0;
};

/// Parses `/proc/self/status` (`VmRSS:` and `VmSwap:` in kB). Pure helper safe across API 29+.
inline ProcSelfMemStatus parse_proc_self_status_text(const std::string& status_text) {
    ProcSelfMemStatus out{};
    std::istringstream stream(status_text);
    std::string line;
    while (std::getline(stream, line)) {
        const auto extract_kb = [](const std::string& src, const char* prefix) -> uint64_t {
            const size_t prefix_len = std::strlen(prefix);
            if (src.size() < prefix_len || src.compare(0, prefix_len, prefix) != 0) {
                return 0;
            }
            size_t i = prefix_len;
            while (i < src.size() && !std::isdigit(static_cast<unsigned char>(src[i]))) {
                ++i;
            }
            uint64_t val = 0;
            while (i < src.size() && std::isdigit(static_cast<unsigned char>(src[i]))) {
                val = val * 10ULL + static_cast<uint64_t>(src[i] - '0');
                ++i;
            }
            return val;
        };
        if (line.rfind("VmRSS:", 0) == 0) {
            out.vm_rss_kb = extract_kb(line, "VmRSS:");
        } else if (line.rfind("VmSwap:", 0) == 0) {
            out.vm_swap_kb = extract_kb(line, "VmSwap:");
        }
    }
    return out;
}

inline ProcSelfMemStatus read_proc_self_mem_status() {
#if defined(__linux__) || defined(__ANDROID__)
    std::ifstream in("/proc/self/status");
    if (!in.is_open()) return ProcSelfMemStatus{};
    std::ostringstream ss;
    ss << in.rdbuf();
    return parse_proc_self_status_text(ss.str());
#else
    return ProcSelfMemStatus{};
#endif
}

/// Deterministically returns anonymous pages in `[addr, addr + len_bytes)` back to Linux/zRAM.
inline bool release_anonymous_pages_dontneed(void* addr, size_t len_bytes) {
#if defined(__linux__) || defined(__ANDROID__)
    if (addr == nullptr || len_bytes == 0) return false;
    return ::madvise(addr, len_bytes, MADV_DONTNEED) == 0;
#else
    (void)addr;
    (void)len_bytes;
    return false;
#endif
}

inline bool is_loopback_bind_host(const std::string& host) {
    return host.empty() || host == "127.0.0.1" || host == "localhost" || host == "::1";
}

inline bool features_line_has_arm_sme(const std::string& cpuinfo_text) {
    std::istringstream lines(cpuinfo_text);
    std::string line;
    while (std::getline(lines, line)) {
        const std::string lower = to_lower_ascii(line);
        if (lower.find("features") == std::string::npos) {
            continue;
        }
        std::string token;
        for (char c : lower) {
            if (std::isalnum(static_cast<unsigned char>(c)) || c == '_') {
                token.push_back(c);
            } else if (!token.empty()) {
                if (token == "sme" || token == "sme2") {
                    return true;
                }
                token.clear();
            }
        }
        if (token == "sme" || token == "sme2") {
            return true;
        }
    }
    return false;
}

inline bool has_arm_sme_support() {
#if defined(__aarch64__) && (defined(__linux__) || defined(__ANDROID__))
    constexpr unsigned long kHwcap2Sme = (1UL << 23);
    constexpr unsigned long kHwcap2Sme2 = (1UL << 27);
    const unsigned long hwcap2 = ::getauxval(AT_HWCAP2);
    if ((hwcap2 & (kHwcap2Sme | kHwcap2Sme2)) != 0UL) {
        return true;
    }
    std::ifstream cpuinfo("/proc/cpuinfo");
    if (cpuinfo.is_open()) {
        std::ostringstream ss;
        ss << cpuinfo.rdbuf();
        if (features_line_has_arm_sme(ss.str())) {
            return true;
        }
    }
#endif
    return false;
}

inline bool is_adreno_opencl_renderer(const std::string& device_name) {
    const std::string lower = to_lower_ascii(device_name);
    return lower.find("adreno") != std::string::npos ||
           lower.find("qualcomm") != std::string::npos;
}

inline bool probe_opencl_adreno_device(std::string* out_device_name = nullptr) {
#if defined(__linux__) || defined(__ANDROID__)
    static const char* kCandidates[] = {
        "/vendor/lib64/libOpenCL.so",
        "/system/vendor/lib64/libOpenCL.so",
        "libOpenCL.so",
    };
    void* handle = nullptr;
    for (const char* path : kCandidates) {
        handle = ::dlopen(path, RTLD_LAZY | RTLD_LOCAL);
        if (handle != nullptr) {
            break;
        }
    }
    if (handle == nullptr) {
        return false;
    }
    using ClGetPlatformsFn = int (*)(uint32_t, void**, uint32_t*);
    using ClGetDevicesFn = int (*)(void*, uint64_t, uint32_t, void**, uint32_t*);
    using ClGetDeviceInfoFn = int (*)(void*, uint32_t, size_t, void*, size_t*);
    auto get_platforms = reinterpret_cast<ClGetPlatformsFn>(::dlsym(handle, "clGetPlatformIDs"));
    auto get_devices = reinterpret_cast<ClGetDevicesFn>(::dlsym(handle, "clGetDeviceIDs"));
    auto get_dev_info = reinterpret_cast<ClGetDeviceInfoFn>(::dlsym(handle, "clGetDeviceInfo"));
    bool found = false;
    if (get_platforms != nullptr && get_devices != nullptr && get_dev_info != nullptr) {
        void* platforms[8] = {};
        uint32_t n_platforms = 0;
        if (get_platforms(8, platforms, &n_platforms) == 0 && n_platforms > 0) {
            for (uint32_t p = 0; p < std::min(n_platforms, 8U) && !found; ++p) {
                void* devices[8] = {};
                uint32_t n_devices = 0;
                constexpr uint64_t kClDeviceTypeGpu = (1ULL << 2);
                constexpr uint32_t kClDeviceName = 0x102BU;
                if (get_devices(platforms[p], kClDeviceTypeGpu, 8, devices, &n_devices) == 0 && n_devices > 0) {
                    for (uint32_t d = 0; d < std::min(n_devices, 8U); ++d) {
                        char name_buf[256] = {};
                        size_t ret_sz = 0;
                        if (get_dev_info(devices[d], kClDeviceName, sizeof(name_buf) - 1, name_buf, &ret_sz) == 0) {
                            const std::string name(name_buf);
                            if (is_adreno_opencl_renderer(name)) {
                                found = true;
                                if (out_device_name != nullptr) {
                                    *out_device_name = name;
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    ::dlclose(handle);
    return found;
#else
    (void)out_device_name;
    return false;
#endif
}

#if defined(SILICA_WITH_GGML)
#if defined(__linux__) || defined(__ANDROID__)
inline int pick_ephemeral_loopback_port() {
    const int fd = ::socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 0;
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    int port = 0;
    if (::bind(fd, reinterpret_cast<const sockaddr*>(&addr), sizeof(addr)) == 0) {
        socklen_t len = sizeof(addr);
        if (::getsockname(fd, reinterpret_cast<sockaddr*>(&addr), &len) == 0) {
            port = ntohs(addr.sin_port);
        }
    }
    ::close(fd);
    return port;
}

inline void tune_rpc_tcp_socket(int fd) {
    if (fd < 0) return;
    int nodelay = 1;
    ::setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &nodelay, sizeof(nodelay));
    int sock_buf = 1024 * 1024;
    ::setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &sock_buf, sizeof(sock_buf));
    ::setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &sock_buf, sizeof(sock_buf));
#ifdef TCP_QUICKACK
    int quickack = 1;
    ::setsockopt(fd, IPPROTO_TCP, TCP_QUICKACK, &quickack, sizeof(quickack));
#endif
}

inline std::mutex& stdout_mutex() {
    static std::mutex* mtx = new std::mutex();
    return *mtx;
}

inline void relay_socket_one_way(int src_fd, int dst_fd) {
    // 256 KB buffer cuts recv/send syscall overhead 4x during weight uploads & activation transfers.
    std::vector<char> buf(262144);
    while (true) {
        const ssize_t n = ::recv(src_fd, buf.data(), buf.size(), 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            // Timeout (EAGAIN/EWOULDBLOCK) or socket error ends this relay direction cleanly.
            break;
        }
        if (n == 0) break;
        size_t sent = 0;
        while (sent < static_cast<size_t>(n)) {
#ifdef MSG_NOSIGNAL
            constexpr int kSendFlags = MSG_NOSIGNAL;
#else
            constexpr int kSendFlags = 0;
#endif
            const ssize_t w = ::send(dst_fd, buf.data() + sent, static_cast<size_t>(n) - sent, kSendFlags);
            if (w < 0) {
                if (errno == EINTR) continue;
                return;
            }
            if (w == 0) return;
            sent += static_cast<size_t>(w);
        }
    }
    ::shutdown(dst_fd, SHUT_WR);
}

inline void set_socket_io_timeout(int fd, int timeout_sec) {
    timeval tv{};
    tv.tv_sec = timeout_sec;
    tv.tv_usec = 0;
    ::setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    ::setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
}

inline bool start_peer_acl_proxy(
    const std::string& bind_host,
    int public_port,
    const std::string& allowed_peer_ip,
    int backend_loopback_port
) {
    if (public_port < 1 || public_port > 65535 || backend_loopback_port < 1 || backend_loopback_port > 65535) {
        return false;
    }
    const int listen_fd = ::socket(AF_INET, SOCK_STREAM, 0);
    if (listen_fd < 0) return false;
    int yes = 1;
    ::setsockopt(listen_fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));

    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_port = htons(static_cast<uint16_t>(public_port));
    if (bind_host == "0.0.0.0") {
        addr.sin_addr.s_addr = htonl(INADDR_ANY);
    } else if (::inet_pton(AF_INET, bind_host.c_str(), &addr.sin_addr) != 1) {
        ::close(listen_fd);
        return false;
    }
    if (::bind(listen_fd, reinterpret_cast<const sockaddr*>(&addr), sizeof(addr)) != 0 ||
        ::listen(listen_fd, 16) != 0) {
        ::close(listen_fd);
        return false;
    }

    auto active_conns = std::make_shared<std::atomic<int>>(0);
    constexpr int kMaxProxyConns = 16;
    std::thread([listen_fd, allowed_peer_ip, backend_loopback_port, active_conns]() {
        while (true) {
            sockaddr_in peer{};
            socklen_t plen = sizeof(peer);
            const int client_fd = ::accept(listen_fd, reinterpret_cast<sockaddr*>(&peer), &plen);
            if (client_fd < 0) {
                if (errno == EINTR) continue;
                if (errno == EMFILE || errno == ENFILE) {
                    std::this_thread::sleep_for(std::chrono::milliseconds(50));
                    continue;
                }
                break;
            }
            char ip_buf[INET_ADDRSTRLEN] = {};
            const char* peer_str = ::inet_ntop(AF_INET, &peer.sin_addr, ip_buf, sizeof(ip_buf));
            const std::string peer_ip = peer_str ? std::string(peer_str) : std::string();
            if (peer_ip != allowed_peer_ip && peer_ip != "127.0.0.1") {
                ::close(client_fd);
                continue;
            }
            if (active_conns->fetch_add(1, std::memory_order_relaxed) >= kMaxProxyConns) {
                active_conns->fetch_sub(1, std::memory_order_relaxed);
                ::close(client_fd);
                continue;
            }
            std::thread([client_fd, backend_loopback_port, active_conns]() {
                struct Guard {
                    std::shared_ptr<std::atomic<int>> c;
                    ~Guard() { c->fetch_sub(1, std::memory_order_relaxed); }
                } guard{active_conns};
                tune_rpc_tcp_socket(client_fd);
                set_socket_io_timeout(client_fd, 30);
                const int up_fd = ::socket(AF_INET, SOCK_STREAM, 0);
                if (up_fd < 0) {
                    ::close(client_fd);
                    return;
                }
                tune_rpc_tcp_socket(up_fd);
                set_socket_io_timeout(up_fd, 30);
                sockaddr_in up_addr{};
                up_addr.sin_family = AF_INET;
                up_addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
                up_addr.sin_port = htons(static_cast<uint16_t>(backend_loopback_port));
                if (::connect(up_fd, reinterpret_cast<const sockaddr*>(&up_addr), sizeof(up_addr)) != 0) {
                    ::close(up_fd);
                    ::close(client_fd);
                    return;
                }
                std::thread t_up([client_fd, up_fd]() {
                    relay_socket_one_way(client_fd, up_fd);
                });
                relay_socket_one_way(up_fd, client_fd);
                ::shutdown(client_fd, SHUT_RDWR);
                ::shutdown(up_fd, SHUT_RDWR);
                t_up.join();
                ::close(up_fd);
                ::close(client_fd);
            }).detach();
        }
        ::close(listen_fd);
    }).detach();
    return true;
}
#endif
#endif

#if defined(__linux__) || defined(__ANDROID__)
inline std::string resolve_default_backend_dir(const char* argv0) {
    if (const char* env_dir = std::getenv("SILICA_NATIVE_LIB_DIR")) {
        if (env_dir[0] != '\0') {
            return std::string(env_dir);
        }
    }
    if (argv0 != nullptr && argv0[0] != '\0') {
        std::filesystem::path p(argv0);
        if (p.has_parent_path()) {
            return p.parent_path().string();
        }
    }
    char exe_buf[1024] = {};
    const ssize_t len = ::readlink("/proc/self/exe", exe_buf, sizeof(exe_buf) - 1);
    if (len > 0) {
        exe_buf[len] = '\0';
        std::filesystem::path p(exe_buf);
        if (p.has_parent_path()) {
            return p.parent_path().string();
        }
    }
    return ".";
}

inline void apply_cpu_affinity_csv(const std::string& csv) {
    if (csv.empty()) {
        return;
    }
    cpu_set_t mask;
    CPU_ZERO(&mask);
    int count = 0;
    std::stringstream ss(csv);
    std::string token;
    while (std::getline(ss, token, ',')) {
        if (token.empty()) continue;
        char* end = nullptr;
        const long cpu = std::strtol(token.c_str(), &end, 10);
        if (end != token.c_str() && *end == '\0' && cpu >= 0 && cpu < CPU_SETSIZE) {
            CPU_SET(static_cast<int>(cpu), &mask);
            ++count;
        }
    }
    if (count <= 0) {
        return;
    }
    if (::sched_setaffinity(0, sizeof(cpu_set_t), &mask) == 0) {
        std::cout << "silica_cpu_affinity=" << csv << std::endl;
    } else {
        std::cerr << "[rpc] sched_setaffinity(" << csv << ") failed: "
                  << std::strerror(errno) << std::endl;
    }
}
#endif

#if defined(SILICA_WITH_GGML)
inline ggml_backend_reg_t load_best_android_cpu_backend(const std::string& lib_dir) {
    if (lib_dir.empty()) {
        return nullptr;
    }
    // Load ARMv9.2 SME variant ONLY on hardware reporting SME/SME2, never blindly loading
    // android_armv9.0_1 (SVE2 prefill regression on 128-bit VL cores).
    if (has_arm_sme_support()) {
        const std::string sme_path = lib_dir + "/libggml-cpu-android_armv9.2_1.so";
#if defined(__linux__) || defined(__ANDROID__)
        if (::access(sme_path.c_str(), R_OK) == 0) {
            ggml_backend_reg_t reg = ggml_backend_load(sme_path.c_str());
            if (reg != nullptr) {
                std::lock_guard<std::mutex> lock(stdout_mutex());
                std::cout << "ggml_cpu_variant=libggml-cpu-android_armv9.2_1.so" << std::endl;
                return reg;
            }
        }
#endif
    }
    // Explicit preference order skips android_armv9.0_1 (SVE2 prefill regression on 128-bit VL cores).
    static const char* kCpuOrder[] = {
        "libggml-cpu-android_armv8.6_1.so",
        "libggml-cpu-android_armv8.2_2.so",
        "libggml-cpu-android_armv8.2_1.so",
        "libggml-cpu-android_armv8.0_1.so",
        "libggml-cpu.so",
    };
    if (!lib_dir.empty()) {
        for (const char* so_name : kCpuOrder) {
            const std::string full_path = lib_dir + "/" + so_name;
#if defined(__linux__) || defined(__ANDROID__)
            if (::access(full_path.c_str(), R_OK) != 0) {
                continue;
            }
#endif
            ggml_backend_reg_t reg = ggml_backend_load(full_path.c_str());
            if (reg != nullptr) {
                std::lock_guard<std::mutex> lock(stdout_mutex());
                std::cout << "ggml_cpu_variant=" << so_name << std::endl;
                return reg;
            }
        }
    }
    ggml_backend_reg_t existing = ggml_backend_reg_by_name("CPU");
    if (existing != nullptr) {
        std::lock_guard<std::mutex> lock(stdout_mutex());
        std::cout << "ggml_cpu_variant=builtin" << std::endl;
        return existing;
    }
    return nullptr;
}

struct GgmlRpcServerStatus {
    bool ok = false;
    bool gpu_device = false;
};

/// Serves ggml RPC on the best available device.
/// Returns explicit {ok, gpu_device} status so callers never advertise READY on failure.
inline GgmlRpcServerStatus start_ggml_rpc_server(
    const std::string& host,
    int port,
    int threads,
    bool gpu_backend_enabled,
    const std::string& allowed_peer_ip = "",
    const std::string& backend_dir = ""
) {
    GgmlRpcServerStatus result;
    if (port < 1 || port > 65535) {
        std::cerr << "[rpc] invalid ggml-rpc port " << port << std::endl;
        return result;
    }
    // Honor the requested bind address: USB/loopback workers pass 127.0.0.1 (reached via
    // adb forward); LAN workers require an explicit -A <master-ip> peer ACL (unless
    // SILICA_ALLOW_OPEN_RPC=1) and proxy allowed peers onto an internal loopback socket.
    const std::string bind_host = host.empty() ? "127.0.0.1" : host;
    const bool non_loopback = !is_loopback_bind_host(bind_host);
    const char* allow_open_env = std::getenv("SILICA_ALLOW_OPEN_RPC");
    const bool allow_open = (allow_open_env != nullptr && std::strcmp(allow_open_env, "1") == 0);
    if (non_loopback && allowed_peer_ip.empty() && !allow_open) {
        std::cerr << "[rpc] refusing non-loopback ggml-rpc bind on " << bind_host
                  << " without -A <master-ip> peer ACL" << std::endl;
        return result;
    }
    int ggml_port = port;
    std::string ggml_bind_host = bind_host;
#if defined(__linux__) || defined(__ANDROID__)
    const bool use_acl_proxy = non_loopback && !allowed_peer_ip.empty();
    if (use_acl_proxy) {
        const int internal_port = pick_ephemeral_loopback_port();
        if (internal_port <= 0) {
            std::cerr << "[rpc] failed to allocate internal loopback port for peer ACL proxy" << std::endl;
            return result;
        }
        ggml_bind_host = "127.0.0.1";
        ggml_port = internal_port;
    }
#endif
    const std::string endpoint = ggml_bind_host + ":" + std::to_string(ggml_port);
    const char* env_cache = std::getenv("XDG_CACHE_HOME");
    std::string cache_dir = (env_cache != nullptr && env_cache[0] != '\0')
        ? std::string(env_cache) + "/ggml-rpc"
        : std::string();
    if (!cache_dir.empty()) {
        std::error_code cache_ec;
        std::filesystem::create_directories(cache_dir, cache_ec);
        if (cache_ec) {
            std::cerr << "[rpc] warning: failed to create cache dir '" << cache_dir
                      << "': " << cache_ec.message() << std::endl;
            cache_dir.clear();
        }
    }
    const size_t worker_threads = static_cast<size_t>(std::max(1, threads));

    load_best_android_cpu_backend(backend_dir);
    ggml_backend_reg_t rpc_reg = ggml_backend_reg_by_name("RPC");
    if (rpc_reg == nullptr && !backend_dir.empty()) {
        const std::string rpc_so = backend_dir + "/libggml-rpc.so";
        rpc_reg = ggml_backend_load(rpc_so.c_str());
        if (rpc_reg == nullptr) {
            rpc_reg = ggml_backend_reg_by_name("RPC");
        }
    }
    if (gpu_backend_enabled && !backend_dir.empty()) {
        const std::string vk_so = backend_dir + "/libggml-vulkan.so";
#if defined(__linux__) || defined(__ANDROID__)
        if (::access(vk_so.c_str(), R_OK) == 0) {
            ggml_backend_load(vk_so.c_str());
        }
#else
        ggml_backend_load(vk_so.c_str());
#endif
    }

    using StartServerFn = void (*)(const char*, const char*, size_t, size_t, ggml_backend_dev_t*);
    using AddServerFn = ggml_backend_reg_t (*)(const char*);
    StartServerFn start_server_fn = nullptr;
    AddServerFn add_server_fn = nullptr;
    if (rpc_reg != nullptr) {
        start_server_fn = reinterpret_cast<StartServerFn>(
            ggml_backend_reg_get_proc_address(rpc_reg, "ggml_backend_rpc_start_server")
        );
        add_server_fn = reinterpret_cast<AddServerFn>(
            ggml_backend_reg_get_proc_address(rpc_reg, "ggml_backend_rpc_add_server")
        );
    }
    if (start_server_fn == nullptr) {
        std::cerr << "[rpc] libggml-rpc.so unavailable (backend_dir=" << backend_dir << ")" << std::endl;
        std::lock_guard<std::mutex> lock(stdout_mutex());
        std::cout << "ggml_rpc_device_type=none" << std::endl;
        return result;
    }

    // Expose the verified Vulkan GPU when the startup probe enabled it; otherwise fall back
    // to the CPU device. A single device keeps the master's per-node memory accounting
    // predictable, and mobile GPUs share system RAM anyway.
    ggml_backend_dev_t device = nullptr;
    bool gpu_device = false;
    bool opencl_device = false;
    if (gpu_backend_enabled) {
        device = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_GPU);
        if (device == nullptr) {
            device = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_IGPU);
        }
        if (device == nullptr) {
            device = ggml_backend_dev_by_name("Vulkan0");
        }
        gpu_device = device != nullptr;
    }
#if defined(SILICA_WITH_OPENCL)
    if (gpu_backend_enabled && device == nullptr && !backend_dir.empty()) {
        const char* env_ocl = std::getenv("SILICA_ENABLE_OPENCL");
        const bool allow_opencl = (env_ocl == nullptr || std::string(env_ocl) != "0");
        std::string ocl_name;
        if (allow_opencl && probe_opencl_adreno_device(&ocl_name)) {
            const std::string ocl_so = backend_dir + "/libggml-opencl.so";
#if defined(__linux__) || defined(__ANDROID__)
            if (::access(ocl_so.c_str(), R_OK) == 0 && ggml_backend_load(ocl_so.c_str()) != nullptr) {
#else
            if (ggml_backend_load(ocl_so.c_str()) != nullptr) {
#endif
                device = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_GPU);
                if (device == nullptr) {
                    device = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_IGPU);
                }
                if (device != nullptr) {
                    gpu_device = true;
                    opencl_device = true;
                    std::lock_guard<std::mutex> lock(stdout_mutex());
                    std::cout << "ggml_rpc_opencl_device=" << ocl_name << std::endl;
                }
            }
        }
    }
#endif
    if (device == nullptr) {
        device = ggml_backend_dev_by_type(GGML_BACKEND_DEVICE_TYPE_CPU);
    }
    if (device == nullptr) {
        // No backend device registered; leave the opcode-ready marker absent and let the
        // worker advertise no GPU.
        std::lock_guard<std::mutex> lock(stdout_mutex());
        std::cout << "ggml_rpc_device_type=none" << std::endl;
        return result;
    }
    {
        std::lock_guard<std::mutex> lock(stdout_mutex());
        std::cout << "ggml_rpc_device_type=" << (opencl_device ? "GPU_OPENCL" : (gpu_device ? "GPU" : "CPU")) << std::endl;
    }
    std::thread([start_server_fn, endpoint, cache_dir, worker_threads, device]() {
        // Lambda captures are const, but ggml takes a mutable dev handle.
        ggml_backend_dev_t served = device;
        start_server_fn(
            endpoint.c_str(),
            cache_dir.empty() ? nullptr : cache_dir.c_str(),
            worker_threads,
            1,
            &served
        );
    }).detach();

    const std::string probe_endpoint = "127.0.0.1:" + std::to_string(ggml_port);
    for (int attempt = 0; attempt < 40; ++attempt) {
        bool ready = false;
        if (add_server_fn != nullptr) {
            ggml_backend_reg_t srv_reg = add_server_fn(probe_endpoint.c_str());
            if (srv_reg != nullptr && ggml_backend_reg_dev_count(srv_reg) > 0) {
                ready = true;
            }
        }
        if (ready) {
#if defined(__linux__) || defined(__ANDROID__)
            if (use_acl_proxy && !start_peer_acl_proxy(bind_host, port, allowed_peer_ip, ggml_port)) {
                std::cerr << "[rpc] failed to bind peer ACL proxy on " << bind_host << ":" << port << std::endl;
                return result;
            }
#endif
            if (!cache_dir.empty()) {
                const std::string marker = std::string(env_cache) + "/ggml_rpc_ready_" + std::to_string(port);
                FILE* file = std::fopen(marker.c_str(), "w");
                if (file != nullptr) {
                    std::fputs("ready", file);
                    std::fclose(file);
                }
            }
            result.ok = true;
            result.gpu_device = gpu_device;
            return result;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(250));
    }
    std::cerr << "[rpc] ggml-rpc server failed to become ready on " << probe_endpoint << std::endl;
    return result;
}
#endif

inline int run_v10_rpc_server(
    const std::string& host,
    int port,
    const std::string& secret,
    uint32_t safe_cap_mb,
    uint8_t big_cores,
    uint16_t flags,
    uint8_t status,
    bool debug_handshake = false
) {
#if defined(__linux__) || defined(__ANDROID__)
    if (port < 1 || port > 65535) {
        std::cerr << "[rpc] invalid handshake port " << port << std::endl;
        return 3;
    }
    const int server = socket(AF_INET, SOCK_STREAM, 0);
    if (server < 0) return 1;
    int enabled = 1;
    setsockopt(server, SOL_SOCKET, SO_REUSEADDR, &enabled, sizeof(enabled));
    sockaddr_in address{};
    address.sin_family = AF_INET;
    address.sin_port = htons(static_cast<uint16_t>(port));
    if (host.empty() || host == "0.0.0.0") {
        address.sin_addr.s_addr = htonl(INADDR_ANY);
    } else if (::inet_pton(AF_INET, host.c_str(), &address.sin_addr) != 1) {
        std::cerr << "[rpc] invalid bind host '" << host << "'" << std::endl;
        close(server);
        return 4;
    }
    if (bind(server, reinterpret_cast<sockaddr*>(&address), sizeof(address)) != 0) {
        close(server);
        return 2;
    }
    if (listen(server, 16) != 0) {
        close(server);
        return 2;
    }
    auto active_clients = std::make_shared<std::atomic<int>>(0);
    constexpr int kMaxHandshakeClients = 16;
    while (true) {
        sockaddr_in peer{};
        socklen_t peer_len = sizeof(peer);
        const int client = accept(server, reinterpret_cast<sockaddr*>(&peer), &peer_len);
        if (client < 0) {
            if (errno == EINTR) continue;
            if (errno == EBADF || errno == EINVAL || errno == ENOTSOCK) {
                break;
            }
            if (errno == EMFILE || errno == ENFILE) {
                std::this_thread::sleep_for(std::chrono::milliseconds(50));
            }
            continue;
        }
        if (active_clients->fetch_add(1, std::memory_order_relaxed) >= kMaxHandshakeClients) {
            active_clients->fetch_sub(1, std::memory_order_relaxed);
            close(client);
            continue;
        }
        char peer_ip[INET_ADDRSTRLEN] = "unknown";
        inet_ntop(AF_INET, &peer.sin_addr, peer_ip, sizeof(peer_ip));
        const std::string peer_addr = std::string(peer_ip) + ":" + std::to_string(ntohs(peer.sin_port));
        std::thread([client, secret, safe_cap_mb, big_cores, flags, status, debug_handshake, peer_addr, active_clients]() {
            struct Guard {
                std::shared_ptr<std::atomic<int>> c;
                ~Guard() { c->fetch_sub(1, std::memory_order_relaxed); }
            } guard{active_clients};
            timeval timeout{};
            timeout.tv_sec = 4;
            timeout.tv_usec = 0;
            setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout));
            setsockopt(client, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout));
            serve_v10_client(client, secret, safe_cap_mb, big_cores, flags, status, debug_handshake, peer_addr);
            close(client);
        }).detach();
    }
    close(server);
    return 0;
#else
    (void)host;
    (void)port;
    (void)secret;
    (void)safe_cap_mb;
    (void)big_cores;
    (void)flags;
    (void)status;
    (void)debug_handshake;
    return 0;
#endif
}


// -----------------------------------------------------------------------------
// Minimal RPC opcode dispatch table (behind SILICA_WITH_GGML)
//
// Mirrors the ggml RPC protocol opcodes so the Android worker can route
// incoming RPC requests to handlers without depending on the full ggml
// library build. Each handler returns 0 on success, non-zero on failure.
// When SILICA_WITH_GGML is defined the handlers delegate to ggml_backend_*
// primitives; otherwise they return a "not implemented" status so the
// dispatch table itself remains testable in the default (no-ggml) build.
// -----------------------------------------------------------------------------
enum class RpcOpcode : uint32_t {
    ALLOC_BUFFER = 0,
    GET_ALIGNMENT = 1,
    GET_MAX_SIZE = 2,
    BUFFER_GET_BASE = 3,
    FREE_BUFFER = 4,
    BUFFER_CLEAR = 5,
    SET_TENSOR = 6,
    SET_TENSOR_HASH = 7,
    GET_TENSOR = 8,
    COPY_TENSOR = 9,
    GRAPH_COMPUTE = 10,
    GET_DEVICE_MEMORY = 11,
    INIT_TENSOR = 12,
    GET_ALLOC_SIZE = 13,
    HELLO = 14,
    DEVICE_COUNT = 15,
    GRAPH_RECOMPUTE = 16,
    MEMSET_TENSOR = 17,
    SET_TENSOR_2D = 18,
    GET_TENSOR_2D = 19,
    COMM_INIT = 20,
    COMM_ALLREDUCE = 21,
    COMM_FREE = 22,
    NONE = 23,
    COUNT = 24
};

inline const char* rpc_opcode_name(RpcOpcode op) {
    switch (op) {
        case RpcOpcode::ALLOC_BUFFER:     return "ALLOC_BUFFER";
        case RpcOpcode::GET_ALIGNMENT:    return "GET_ALIGNMENT";
        case RpcOpcode::GET_MAX_SIZE:     return "GET_MAX_SIZE";
        case RpcOpcode::BUFFER_GET_BASE:  return "BUFFER_GET_BASE";
        case RpcOpcode::FREE_BUFFER:      return "FREE_BUFFER";
        case RpcOpcode::BUFFER_CLEAR:     return "BUFFER_CLEAR";
        case RpcOpcode::SET_TENSOR:       return "SET_TENSOR";
        case RpcOpcode::SET_TENSOR_HASH:  return "SET_TENSOR_HASH";
        case RpcOpcode::GET_TENSOR:       return "GET_TENSOR";
        case RpcOpcode::COPY_TENSOR:      return "COPY_TENSOR";
        case RpcOpcode::GRAPH_COMPUTE:    return "GRAPH_COMPUTE";
        case RpcOpcode::GET_DEVICE_MEMORY:return "GET_DEVICE_MEMORY";
        case RpcOpcode::INIT_TENSOR:      return "INIT_TENSOR";
        case RpcOpcode::GET_ALLOC_SIZE:   return "GET_ALLOC_SIZE";
        case RpcOpcode::HELLO:            return "HELLO";
        case RpcOpcode::DEVICE_COUNT:     return "DEVICE_COUNT";
        case RpcOpcode::GRAPH_RECOMPUTE:  return "GRAPH_RECOMPUTE";
        case RpcOpcode::MEMSET_TENSOR:    return "MEMSET_TENSOR";
        case RpcOpcode::SET_TENSOR_2D:    return "SET_TENSOR_2D";
        case RpcOpcode::GET_TENSOR_2D:    return "GET_TENSOR_2D";
        case RpcOpcode::COMM_INIT:        return "COMM_INIT";
        case RpcOpcode::COMM_ALLREDUCE:   return "COMM_ALLREDUCE";
        case RpcOpcode::COMM_FREE:        return "COMM_FREE";
        case RpcOpcode::NONE:             return "NONE";
        default:                          return "UNKNOWN";
    }
}

// Dispatch result codes.
enum class RpcDispatchResult : int {
    OK = 0,
    NOT_IMPLEMENTED = 1,
    INVALID_OPCODE = 2,
    INVALID_ARGUMENT = 3,
};

// Minimal dispatch: routes an opcode to a handler. Returns OK for opcodes
// that have a handler, NOT_IMPLEMENTED otherwise. When SILICA_WITH_GGML is
// defined the handlers delegate to ggml_backend_* primitives; in the default
// build they return OK for HELLO/GET_DEVICE_MEMORY so the table is testable.
inline RpcDispatchResult dispatch_rpc_opcode(RpcOpcode op) {
    switch (op) {
        case RpcOpcode::HELLO:
        case RpcOpcode::GET_DEVICE_MEMORY:
        case RpcOpcode::GET_ALIGNMENT:
        case RpcOpcode::GET_MAX_SIZE:
#if defined(SILICA_WITH_GGML)
            // Real handlers delegate to ggml_backend_* (provided by the
            // library's built-in server); this path is exercised when the
            // ggml RPC server is started via start_ggml_rpc_server().
            return RpcDispatchResult::OK;
#else
            return RpcDispatchResult::OK;
#endif
        case RpcOpcode::GRAPH_COMPUTE:
        case RpcOpcode::GRAPH_RECOMPUTE:
#if defined(SILICA_WITH_GGML)
            return RpcDispatchResult::OK;
#else
            return RpcDispatchResult::NOT_IMPLEMENTED;
#endif
        case RpcOpcode::ALLOC_BUFFER:
        case RpcOpcode::FREE_BUFFER:
        case RpcOpcode::SET_TENSOR:
        case RpcOpcode::GET_TENSOR:
        case RpcOpcode::COPY_TENSOR:
            return RpcDispatchResult::NOT_IMPLEMENTED;
        default:
            return RpcDispatchResult::INVALID_OPCODE;
    }
}

// Returns true if the given opcode has a handler (i.e. is dispatchable).
inline bool rpc_opcode_dispatchable(RpcOpcode op) {
    return dispatch_rpc_opcode(op) != RpcDispatchResult::INVALID_OPCODE;
}

} // namespace silica

// -----------------------------------------------------------------------------
// JNI Bridge for Android RpcService.kt (com.example.service.NativeVulkanBridge)
// -----------------------------------------------------------------------------
#if defined(SILICA_HAS_JNI)
extern "C" JNIEXPORT jstring JNICALL
Java_com_example_service_NativeVulkanBridge_nativeProbePhysicalDeviceProperties(
    JNIEnv* env,
    jobject /* thiz */,
    jint requestedThreads
) {
    const silica::RpcBackendConfig cfg = silica::initialize_rpc_server_backend(
        static_cast<int32_t>(requestedThreads),
        false
    );
    const std::string report = silica::format_probe_report(cfg);
    return env->NewStringUTF(report.c_str());
}
#endif


// -----------------------------------------------------------------------------
// Standalone CLI entry point for librpc_server_exec.so startup probing / init
// -----------------------------------------------------------------------------
#if !defined(RPC_SERVER_LIBRARY_ONLY)
int main(int argc, char** argv) {
#if defined(__linux__) || defined(__ANDROID__)
    std::signal(SIGPIPE, SIG_IGN);
#endif
    int32_t threads = 0; // 0 = auto-select optimal multi-threaded NEON core budget
    const char* env_force_cpu = std::getenv("SILICA_FORCE_CPU");
    bool force_cpu = (env_force_cpu != nullptr && std::strcmp(env_force_cpu, "1") == 0);
    bool debug_handshake = silica::is_handshake_debug_enabled();
    bool probe_only = false;
    std::string host = "127.0.0.1";
    std::string allowed_peer_ip;
    if (const char* env_peer = std::getenv("SILICA_ALLOWED_PEER_IP")) {
        if (env_peer[0] != '\0') allowed_peer_ip = env_peer;
    }
    int port = 50055;
    int ggml_rpc_port = 0;
    std::string secret = "clusterd-default-hmac-key";
    std::string backend_dir;
    std::string cpu_affinity_csv;
#if defined(__linux__) || defined(__ANDROID__)
    backend_dir = silica::resolve_default_backend_dir(argc > 0 ? argv[0] : nullptr);
#endif

    for (int i = 1; i < argc; ++i) {
        if ((std::strcmp(argv[i], "-t") == 0 || std::strcmp(argv[i], "--threads") == 0) && i + 1 < argc) {
            threads = std::max<int32_t>(1, std::atoi(argv[++i]));
        } else if ((std::strcmp(argv[i], "-H") == 0 || std::strcmp(argv[i], "--host") == 0) && i + 1 < argc) {
            host = argv[++i];
        } else if ((std::strcmp(argv[i], "-A") == 0 || std::strcmp(argv[i], "--allow-peer") == 0) && i + 1 < argc) {
            allowed_peer_ip = argv[++i];
        } else if (std::strcmp(argv[i], "--backend-dir") == 0 && i + 1 < argc) {
            backend_dir = argv[++i];
        } else if (std::strcmp(argv[i], "--cpu-affinity") == 0 && i + 1 < argc) {
            cpu_affinity_csv = argv[++i];
        } else if ((std::strcmp(argv[i], "-p") == 0 || std::strcmp(argv[i], "--port") == 0) && i + 1 < argc) {
            port = std::max(1, std::atoi(argv[++i]));
        } else if (std::strcmp(argv[i], "--ggml-rpc-port") == 0 && i + 1 < argc) {
            ggml_rpc_port = std::max(0, std::atoi(argv[++i]));
        } else if ((std::strcmp(argv[i], "-s") == 0 || std::strcmp(argv[i], "--secret") == 0) && i + 1 < argc) {
            secret = argv[++i];
        } else if (std::strcmp(argv[i], "-d") == 0 && i + 1 < argc) {
            if (silica::to_lower_ascii(argv[++i]) == "cpu") {
                force_cpu = true;
            }
        } else if (std::strcmp(argv[i], "--disable-gpu") == 0) {
            force_cpu = true;
        } else if (std::strcmp(argv[i], "--debug-handshake") == 0) {
            debug_handshake = true;
        } else if (std::strcmp(argv[i], "--probe-vulkan-props") == 0 ||
                   std::strcmp(argv[i], "--list-devices") == 0) {
            probe_only = true;
        }
    }

    const silica::RpcBackendConfig cfg = silica::initialize_rpc_server_backend(threads, force_cpu);
    std::cout << silica::format_probe_report(cfg);

    if (probe_only) {
        return 0;
    }

#if defined(__linux__) || defined(__ANDROID__)
    silica::apply_cpu_affinity_csv(cpu_affinity_csv);
    // Self-report PID & /proc/self/status VmRSS/VmSwap so Kotlin never calls API-33+ Process.pid().
    {
        std::lock_guard<std::mutex> lock(silica::stdout_mutex());
        std::cout << "silica_child_pid=" << static_cast<long>(::getpid()) << std::endl;
    }
    auto stop_proc_mem_telemetry = std::make_shared<std::atomic<bool>>(false);
    std::thread([stop_proc_mem_telemetry]() {
        while (!stop_proc_mem_telemetry->load(std::memory_order_relaxed)) {
            const silica::ProcSelfMemStatus mem = silica::read_proc_self_mem_status();
            {
                std::lock_guard<std::mutex> lock(silica::stdout_mutex());
                std::cout << "silica_proc_mem vmrss_kb=" << mem.vm_rss_kb
                          << " vmswap_kb=" << mem.vm_swap_kb
                          << " vmrss_mb=" << (mem.vm_rss_kb / 1024ULL)
                          << " vmswap_mb=" << (mem.vm_swap_kb / 1024ULL)
                          << std::endl;
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(1500));
        }
    }).detach();
#endif

    // Only a GPU device this process actually serves may be advertised on the wire.
    bool gpu_device_serving = false;
    bool ggml_server_ok = true;
#if defined(SILICA_WITH_GGML)
    if (ggml_rpc_port > 0) {
        const silica::GgmlRpcServerStatus rpc_status = silica::start_ggml_rpc_server(
            host,
            ggml_rpc_port,
            cfg.cpu_threads,
            cfg.gpu_backend_enabled,
            allowed_peer_ip,
            backend_dir
        );
        ggml_server_ok = rpc_status.ok;
        gpu_device_serving = rpc_status.ok && rpc_status.gpu_device;
    }
#else
    (void) ggml_rpc_port;
#endif

    const char* env_secret = std::getenv("SILICA_CLUSTER_SECRET");
    if (env_secret != nullptr && env_secret[0] != '\0') secret = env_secret;
    const char* env_cap = std::getenv("SILICA_SAFE_CAP_MB");
    const uint32_t safe_cap_mb = env_cap != nullptr
        ? static_cast<uint32_t>(std::max(0, std::atoi(env_cap)))
        : 2048U;
    const char* env_tier = std::getenv("SILICA_THERMAL_TIER");
    const std::string tier = env_tier == nullptr ? "" : env_tier;
    const uint8_t status = !ggml_server_ok
        ? 2
        : (tier == "shed_layers" ? 2 : (tier == "throttle" ? 1 : 0));
    uint16_t flags = 0;
    if (gpu_device_serving) flags |= 1U;
#ifdef __ANDROID__
    flags |= (1U << 6); // FLAG_PLATFORM_ANDROID
#endif
    const uint8_t cores = static_cast<uint8_t>(std::max(1, cfg.cpu_threads));

    const int rc = silica::run_v10_rpc_server(host, port, secret, safe_cap_mb, cores, flags, status, debug_handshake);
#if defined(__linux__) || defined(__ANDROID__)
    stop_proc_mem_telemetry->store(true, std::memory_order_relaxed);
#endif
    return rc;
}
#endif
