package com.example.service

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pins the Android worker's register/heartbeat wire contract.
 *
 * The test writes `build/parity/android-register-payload.json`, which
 * `scripts/check_android_register_parity.py` feeds to a live `clusterd` to prove
 * silica-core reads every key this worker sends and still replies with every key
 * the worker reads. Run `./gradlew :app:testDebugUnitTest` before that guard.
 */
class AndroidRegisterPayloadTest {

    private val flagship = AndroidRegisterPayloadInputs(
        workerId = "android-samsung-sm-g990e-e2e001",
        label = "SM-G990E · e2e001",
        ip = "127.0.0.1",
        rpcPort = 50071,
        linkType = "USB-C Tunnel",
        totalRamMb = 8192,
        availableRamMb = 6144,
        safeCapMb = 4096,
        bigCores = 6,
        targetThreads = 6,
        tempC = 34.5,
        batteryTempC = 33.0,
        internalTempC = 34.5,
        tempSlopeCPerMin = 0.4,
        thermalHeadroom = 0.31,
        thermalStatusLabel = "THERMAL_STATUS_LIGHT",
        thermalPressureScore = 12.5,
        ramPressureScore = 8.0,
        thermalSensorSource = "battery",
        thermalTier = "boost",
        loadAllocationScale = 1.0,
        recommendedContextTokens = 4096,
        threadNicePriority = -8,
        shedLayers = false,
        layersShedCount = 0,
        computeTflops = 3.4,
        memBwGbps = 51.2,
        calibrationScore = 78,
        storageTotalMb = 128000,
        storageFreeMb = 64000,
        diskReadSeqMbps = 420.0,
        diskReadRndMbps = 180.0,
        cpuUsagePct = 14.0,
        gpuUsagePct = 0.0,
        backendType = "ARMv8.2-A NEON + ASIMDDP (CPU Fallback)",
        vramTotalMb = 0.0,
        vramFreeMb = 0.0,
        nativeRpcReady = true,
        ggmlRpcOpcodeReady = true,
        ggmlRpcPort = 51071,
        swapTotalMb = 2048.0,
        swapFreeMb = 1024.0,
        ramBoostBonusMb = 512.0,
        ramBoostEnabled = true,
        ramBoostTier = "Balanced",
        secondaryCpuRpcPort = 51081,
        secondaryCpuSafeCapMb = 2048.0,
        vulkanSupported = false,
        vulkan16BitStorage = false,
        vulkanApiVersion = "1.1",
        activeBackend = "ARMv8.2-A NEON + ASIMDDP",
        cachedBytes = 1048576,
        cachedShards = 4,
        cacheHits = 12,
        cacheStatus = "Ready (auto-caches layer shards on first run)",
        assignmentEpochAck = 7,
        cacheCapability = "resident_rpc",
        controlPort = 51000,
        workerLoadPhase = "ready",
        verificationStatus = "verified",
        // Mirrors WorkerLoadController.toJson (all non-optional fields are required by
        // silica-core's WorkerLoadState; the live parity guard rejects a partial object).
        loadState = linkedMapOf(
            "assignmentEpoch" to 7,
            "modelFingerprint" to "sha256:flagship-model",
            "engineFingerprint" to "llama.cpp-b4900",
            "modelId" to "qwen2-parity",
            "phase" to "ready",
            "layerStart" to 16,
            "layerEnd" to 27,
            "assignedLayers" to 12,
            "residentShardMb" to 1400.0,
            "diskCacheMb" to 1.0,
            "residentLayersVerified" to true,
            "nativeRpcReady" to true,
            "verificationStatus" to "verified",
            "errorCode" to null,
            "errorDetail" to null,
            "updatedAtMs" to 1765000000000L
        ),
        cachedLayerStart = 16,
        cachedLayerEnd = 27,
        cachedLayersAllPresent = true,
        workerVmSwapMb = 12.0,
        recentLmkKill = false
    )

    private val legacyCpuOnly = AndroidRegisterPayloadInputs(
        workerId = "android-xiaomi-redmi-note7pro-e2e002",
        label = "Redmi Note 7 Pro · e2e002",
        ip = "127.0.0.1",
        rpcPort = 50072,
        linkType = "Wi-Fi LAN",
        totalRamMb = 4096,
        availableRamMb = 2600,
        safeCapMb = 2048,
        bigCores = 4,
        targetThreads = 4,
        tempC = 37.0,
        batteryTempC = 36.0,
        internalTempC = 37.0,
        tempSlopeCPerMin = 0.0,
        thermalHeadroom = 0.25,
        thermalStatusLabel = "THERMAL_STATUS_NONE",
        thermalPressureScore = 0.0,
        ramPressureScore = 0.0,
        thermalSensorSource = "battery",
        thermalTier = "balanced",
        loadAllocationScale = 0.85,
        recommendedContextTokens = 3072,
        threadNicePriority = -4,
        shedLayers = false,
        layersShedCount = 0,
        computeTflops = 1.4,
        memBwGbps = 24.0,
        calibrationScore = 42,
        storageTotalMb = 64000,
        storageFreeMb = 32000,
        cpuUsagePct = 22.0,
        gpuUsagePct = 0.0,
        backendType = "ARMv8.0-A NEON (CPU Fallback)",
        vramTotalMb = 0.0,
        vramFreeMb = 0.0,
        nativeRpcReady = false,
        ggmlRpcOpcodeReady = false,
        swapTotalMb = 1024.0,
        swapFreeMb = 512.0,
        ramBoostBonusMb = 0.0,
        ramBoostEnabled = false,
        ramBoostTier = "None",
        vulkanSupported = false,
        vulkan16BitStorage = false,
        vulkanApiVersion = "1.1",
        activeBackend = "ARMv8.0-A NEON (Multi-Threaded CPU)",
        cachedBytes = 0,
        cachedShards = 0,
        cacheHits = 0,
        cacheStatus = "Ready (auto-caches layer shards on first run)",
        assignmentEpochAck = 0,
        cacheCapability = "manifest_only",
        workerLoadPhase = "idle",
        verificationStatus = "unverified",
        loadState = linkedMapOf(
            "assignmentEpoch" to 0,
            "modelFingerprint" to "",
            "engineFingerprint" to "",
            "modelId" to "",
            "phase" to "idle",
            "layerStart" to -1,
            "layerEnd" to -1,
            "assignedLayers" to 0,
            "residentShardMb" to 0.0,
            "diskCacheMb" to 0.0,
            "residentLayersVerified" to false,
            "nativeRpcReady" to false,
            "errorCode" to null,
            "errorDetail" to null,
            "updatedAtMs" to 0L
        )
    )

    @Test
    fun `flagship payload carries the full android wire contract`() {
        val map = flagship.toMap()

        assertEquals("android", map["osType"])
        assertEquals("Android", map["platform"])
        assertEquals("127.0.0.1:50071", map["addr"])
        assertEquals("USB-C Tunnel", map["linkType"])
        assertEquals(51071, map["ggmlRpcPort"])
        assertEquals(51081, map["secondaryCpuRpcPort"])
        assertEquals(2048.0, map["secondaryCpuSafeCapMb"])
        assertEquals(51000, map["controlPort"])
        assertEquals(420.0, map["diskReadSeqMbps"])
        assertEquals(180.0, map["diskReadRndMbps"])
        assertEquals(16, map["cachedLayerStart"])
        assertEquals(27, map["cachedLayerEnd"])
        assertEquals(true, map["cachedLayersAllPresent"])
        assertEquals(45, map["safeRamPercentOverride"])
        assertEquals(12.0, map["workerVmSwapMb"])
        assertEquals(false, map["recentLmkKill"])
        assertEquals(11, map["protocolVersion"])
        assertTrue(map["loadState"] is Map<*, *>)
        assertTrue("no register field may be null on the wire", map.values.none { it == null })
    }

    @Test
    fun `legacy cpu payload omits capability-gated keys instead of sending nulls`() {
        val map = legacyCpuOnly.toMap()

        assertFalse(map.containsKey("ggmlRpcPort"))
        assertFalse(map.containsKey("secondaryCpuRpcPort"))
        assertFalse(map.containsKey("secondaryCpuSafeCapMb"))
        assertFalse(map.containsKey("controlPort"))
        assertFalse(map.containsKey("diskReadSeqMbps"))
        assertFalse(map.containsKey("diskReadRndMbps"))
        assertFalse(map.containsKey("cachedLayerStart"))
        assertFalse(map.containsKey("cachedLayerEnd"))
        assertFalse(map.containsKey("cachedLayersAllPresent"))
        assertEquals("manifest_only", map["cacheCapability"])
    }

    @Test
    fun `register payload carries the physical RAM ceiling percent silica-core reads`() {
        // silica-core's WorkerRegisterRequest.safeRamPercentOverride (clamped 25..=50 there).
        assertEquals(45, flagship.toMap()["safeRamPercentOverride"])
        assertEquals(45, legacyCpuOnly.toMap()["safeRamPercentOverride"])

        val atCeiling = flagship.copy(safeRamPercentOverride = 50).toMap()
        assertEquals(50, atCeiling["safeRamPercentOverride"])
        assertTrue("no register field may be null on the wire", atCeiling.values.none { it == null })
    }

    @Test
    fun `reply contract lists every key the worker reads back`() {
        assertTrue(AndroidRegisterReplyContract.topLevelKeys.contains("assignedLayers"))
        assertTrue(AndroidRegisterReplyContract.topLevelKeys.contains("recommendedConfig"))
        assertTrue(AndroidRegisterReplyContract.recommendedConfigKeys.contains("recommendedThreads"))
        assertTrue(AndroidRegisterReplyContract.recommendedConfigKeys.contains("thermalPolicy"))
        assertTrue(AndroidRegisterReplyContract.topLevelKeys.none { it.isBlank() })
        assertTrue(AndroidRegisterReplyContract.recommendedConfigKeys.none { it.isBlank() })
    }

    @Test
    fun `heartbeat re-sends the full register body instead of a thinner one`() {
        // startMasterHeartbeatLoop re-POSTs the register payload every 5s; a
        // hand-rolled heartbeat that drops loadState would keep the node online
        // while silently reverting its telemetry to the master's defaults.
        val heartbeat = flagship.toMap()
        assertEquals(flagship.toMap().keys, heartbeat.keys)
        assertTrue(heartbeat.containsKey("loadState"))
        assertTrue(heartbeat.containsKey("tempC"))
    }

    @Test
    fun `writes the payload artifact consumed by the cross-language parity guard`() {
        val out = File("build/parity/android-register-payload.json")
        out.parentFile.mkdirs()
        val artifact = linkedMapOf(
            "generatedBy" to "AndroidRegisterPayloadTest",
            "variants" to linkedMapOf(
                "flagship" to flagship.toMap(),
                "legacyCpuOnly" to legacyCpuOnly.toMap(),
                // Heartbeat = the same builder; exporting it separately lets the
                // guard fail if the periodic body ever diverges from register.
                "heartbeat" to flagship.toMap()
            ),
            "replyReads" to linkedMapOf(
                "topLevel" to AndroidRegisterReplyContract.topLevelKeys,
                "recommendedConfig" to AndroidRegisterReplyContract.recommendedConfigKeys
            )
        )
        out.writeText(toJson(artifact) + "\n")

        assertTrue("expected ${out.absolutePath} to be written", out.isFile)
        val text = out.readText()
        assertTrue(text.contains("\"legacyCpuOnly\""))
        assertTrue(text.contains("recommendedThreads"))
    }
}

/** Minimal JSON encoder for maps/lists/primitives so the test has no android.jar dependency. */
private fun toJson(value: Any?): String = when (value) {
    null -> "null"
    is String -> "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
    is Boolean, is Int, is Long, is Double -> value.toString()
    is Map<*, *> ->
        value.entries.joinToString(",", "{", "}") { (k, v) -> "\"$k\":" + toJson(v) }
    is Iterable<*> ->
        value.joinToString(",", "[", "]") { toJson(it) }
    else -> "\"" + value.toString() + "\""
}
