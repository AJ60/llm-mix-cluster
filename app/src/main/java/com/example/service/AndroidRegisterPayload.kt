package com.example.service

/**
 * Keys the worker reads back out of the `POST /api/cluster/nodes/register` reply.
 *
 * Used by the parse path in `RpcService` and exported by
 * `AndroidRegisterPayloadTest` so `scripts/check_android_register_parity.py` can
 * prove the master still emits every key the worker consumes.
 */
internal object AndroidRegisterReplyContract {
    const val ASSIGNMENT_EPOCH = "assignmentEpoch"
    const val ASSIGNED_LAYERS = "assignedLayers"
    const val LAYER_START = "layerStart"
    const val LAYER_END = "layerEnd"
    const val ALLOCATED_MB = "allocatedMb"
    const val RECOMMENDED_CONFIG = "recommendedConfig"
    const val RECOMMENDED_THREADS = "recommendedThreads"
    const val RECOMMENDED_SAFE_RAM_PCT = "recommendedSafeRamPct"
    const val RECOMMENDED_CONTEXT_TOKENS = "recommendedContextTokens"
    const val CONCURRENCY_CAPPED = "concurrencyCapped"
    const val CONCURRENCY_CAP = "concurrencyCap"
    const val ADAPTIVE_LOAD_FACTOR = "adaptiveLoadFactor"
    const val THERMAL_POLICY = "thermalPolicy"

    val topLevelKeys: List<String> = listOf(
        ASSIGNMENT_EPOCH,
        ASSIGNED_LAYERS,
        LAYER_START,
        LAYER_END,
        ALLOCATED_MB,
        RECOMMENDED_CONFIG
    )

    val recommendedConfigKeys: List<String> = listOf(
        RECOMMENDED_THREADS,
        RECOMMENDED_SAFE_RAM_PCT,
        RECOMMENDED_CONTEXT_TOKENS,
        CONCURRENCY_CAPPED,
        CONCURRENCY_CAP,
        ADAPTIVE_LOAD_FACTOR,
        THERMAL_POLICY
    )
}

/**
 * Wire DTO emitted by the Android worker on `POST /api/cluster/nodes/register`.
 *
 * Extracted from `RpcService.notifyMasterViaUdpOrHttp` so the exact set of keys the
 * worker puts on the wire is observable without a live `Service`/`Context`: the
 * inputs are plain values and [toMap] only uses Kotlin/Java collections, so
 * `app/src/test/.../AndroidRegisterPayloadTest.kt` can build a payload on a plain JVM.
 *
 * `scripts/check_android_register_parity.py` diffs the keys this produces against
 * `silica-core`'s `WorkerRegisterRequest` and the register reply.
 *
 * Keys are intentionally conditional where the underlying capability is absent
 * (native ggml RPC port, secondary CPU port, control port, cached layer residency);
 * the master must treat every field as optional.
 */
internal data class AndroidRegisterPayloadInputs(
    val workerId: String,
    val label: String,
    val ip: String,
    val rpcPort: Int,
    val linkType: String,
    val totalRamMb: Long,
    val availableRamMb: Long,
    val safeCapMb: Long,
    val safeRamPercentOverride: Int = 45,
    val bigCores: Int,
    val targetThreads: Int,
    val tempC: Double,
    val batteryTempC: Double,
    val internalTempC: Double,
    val tempSlopeCPerMin: Double,
    val thermalHeadroom: Double,
    val thermalStatusLabel: String,
    val thermalPressureScore: Double,
    val ramPressureScore: Double,
    val thermalSensorSource: String,
    val thermalTier: String,
    val loadAllocationScale: Double,
    val recommendedContextTokens: Int,
    val threadNicePriority: Int,
    val shedLayers: Boolean,
    val layersShedCount: Int,
    val computeTflops: Double,
    val memBwGbps: Double,
    val calibrationScore: Int,
    val storageTotalMb: Long,
    val storageFreeMb: Long,
    val diskReadSeqMbps: Double? = null,
    val diskReadRndMbps: Double? = null,
    val cpuUsagePct: Double,
    val gpuUsagePct: Double,
    val backendType: String,
    val vramTotalMb: Double,
    val vramFreeMb: Double,
    val nativeRpcReady: Boolean,
    val ggmlRpcOpcodeReady: Boolean,
    val ggmlRpcPort: Int? = null,
    val swapTotalMb: Double,
    val swapFreeMb: Double,
    val ramBoostBonusMb: Double,
    val ramBoostEnabled: Boolean,
    val ramBoostTier: String,
    val secondaryCpuRpcPort: Int? = null,
    val secondaryCpuSafeCapMb: Double? = null,
    val vulkanSupported: Boolean,
    val vulkan16BitStorage: Boolean,
    val vulkanApiVersion: String,
    val activeBackend: String,
    val allowHttpRegistration: Boolean = true,
    val cachedBytes: Long,
    val cachedShards: Int,
    val cacheHits: Long,
    val cacheStatus: String,
    val assignmentEpochAck: Long,
    val cacheCapability: String,
    val controlPort: Int? = null,
    val workerLoadPhase: String,
    val verificationStatus: String,
    /** `WorkerLoadController.toJson(...)` — left as an opaque JSON value. */
    val loadState: Any? = null,
    val cachedLayerStart: Int? = null,
    val cachedLayerEnd: Int? = null,
    val cachedLayersAllPresent: Boolean? = null,
    val workerVmSwapMb: Double = 0.0,
    val recentLmkKill: Boolean = false,
    val protocolVersion: Int = 11
) {
    fun toMap(): LinkedHashMap<String, Any?> = LinkedHashMap<String, Any?>().apply {
        put("id", workerId)
        put("label", label)
        put("platform", "Android")
        put("osType", "android")
        put("addr", "$ip:$rpcPort")
        put("ip", ip)
        put("rpcPort", rpcPort)
        put("totalRamMb", totalRamMb)
        put("availableRamMb", availableRamMb)
        put("safeCapMb", safeCapMb)
        put("safeRamPercentOverride", safeRamPercentOverride)
        put("bigCores", bigCores)
        put("targetThreads", targetThreads)
        put("tempC", tempC)
        put("batteryTempC", batteryTempC)
        put("internalTempC", internalTempC)
        put("tempSlopeCPerMin", tempSlopeCPerMin)
        put("thermalHeadroom", thermalHeadroom)
        put("thermalStatusLabel", thermalStatusLabel)
        put("thermalPressureScore", thermalPressureScore)
        put("ramPressureScore", ramPressureScore)
        put("thermalSensorSource", thermalSensorSource)
        put("thermalTier", thermalTier)
        put("loadAllocationScale", loadAllocationScale)
        put("recommendedContextTokens", recommendedContextTokens)
        put("threadNicePriority", threadNicePriority)
        put("shedLayers", shedLayers)
        put("layersShedCount", layersShedCount)
        put("computeTflops", computeTflops)
        put("memBwGbps", memBwGbps)
        put("calibrationScore", calibrationScore)
        put("storageTotalMb", storageTotalMb)
        put("storageFreeMb", storageFreeMb)
        diskReadSeqMbps?.let { put("diskReadSeqMbps", it) }
        diskReadRndMbps?.let { put("diskReadRndMbps", it) }
        put("cpuUsagePct", cpuUsagePct)
        put("gpuUsagePct", gpuUsagePct)
        put("backendType", backendType)
        put("vramTotalMb", vramTotalMb)
        put("vramFreeMb", vramFreeMb)
        put("linkType", linkType)
        put("nativeRpcReady", nativeRpcReady)
        put("ggmlRpcOpcodeReady", ggmlRpcOpcodeReady)
        ggmlRpcPort?.takeIf { it in 1..65535 }?.let { put("ggmlRpcPort", it) }
        put("swapTotalMb", swapTotalMb)
        put("swapFreeMb", swapFreeMb)
        put("ramBoostBonusMb", ramBoostBonusMb)
        put("ramBoostEnabled", ramBoostEnabled)
        put("ramBoostTier", ramBoostTier)
        secondaryCpuRpcPort?.takeIf { it in 1..65535 }?.let { port ->
            put("secondaryCpuRpcPort", port)
            put("secondaryCpuSafeCapMb", secondaryCpuSafeCapMb ?: 0.0)
        }
        put("vulkanSupported", vulkanSupported)
        put("vulkan16BitStorage", vulkan16BitStorage)
        put("vulkanApiVersion", vulkanApiVersion)
        put("activeBackend", activeBackend)
        put("allowHttpRegistration", allowHttpRegistration)
        put("cachedBytes", cachedBytes)
        put("cachedShards", cachedShards)
        put("cacheHits", cacheHits)
        put("cacheStatus", cacheStatus)
        put("assignmentEpochAck", assignmentEpochAck)
        put("cacheCapability", cacheCapability)
        controlPort?.takeIf { it in 1..65535 }?.let { put("controlPort", it) }
        put("workerLoadPhase", workerLoadPhase)
        put("verificationStatus", verificationStatus)
        put("workerVmSwapMb", workerVmSwapMb)
        put("recentLmkKill", recentLmkKill)
        put("protocolVersion", protocolVersion)
        loadState?.let { put("loadState", it) }
        cachedLayerStart?.let { put("cachedLayerStart", it) }
        cachedLayerEnd?.let { put("cachedLayerEnd", it) }
        cachedLayersAllPresent?.let { put("cachedLayersAllPresent", it) }
    }
}
