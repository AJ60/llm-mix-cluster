package com.example.data

import com.example.service.connect.RawHttpGet
import com.example.service.connect.RawHttpResponse
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.util.Collections

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaMasterApiClientTest {
    @Test
    fun `cluster snapshot merges plan placement with connected worker link telemetry`() {
        val root = JSONObject(
            """
            {
              "activeModel": {"id": "qwen-test", "name": "Qwen Test"},
              "engineStatus": {"running": true, "hasMmproj": false},
              "plan": {
                "totalSafePoolMb": 4096,
                "neededMb": 3000,
                "fitVerdict": "Best Fit",
                "estimatedClusterTokPerSec": 12.5,
                "nodes": [
                  {
                    "nodeId": "master-node",
                    "label": "Desktop",
                    "role": "Master",
                    "isMaster": true,
                    "allocatedLayers": 0,
                    "linkType": "Local",
                    "rpcNativeReady": true
                  },
                  {
                    "nodeId": "phone-node",
                    "label": "Phone",
                    "role": "Worker",
                    "allocatedLayers": 12,
                    "layerStart": 10,
                    "layerEnd": 21,
                    "allocatedMb": 1200,
                    "estimatedTokPerSec": 8.25
                  }
                ]
              },
              "connectedWorkers": [
                {
                  "nodeId": "phone-node",
                  "label": "Phone",
                  "linkType": "Wifi",
                  "connectionStatus": "reconnecting",
                  "rttMs": 12.5,
                  "pktLossPct": 0.2,
                  "bandwidthMbps": 84.0,
                  "bandwidthMeasured": true,
                  "nativeRpcReady": false,
                  "heartbeatAgeS": 3,
                  "backendType": "ARM v8.2 NEON"
                },
                {
                  "nodeId": "pruned-worker",
                  "label": "Pruned",
                  "connectionStatus": "reconnecting"
                }
              ]
            }
            """.trimIndent()
        )

        val snapshot = SilicaMasterApiClient.parseClusterSnapshot(root)

        assertTrue(snapshot != null)
        assertEquals("qwen-test", snapshot!!.activeModelId)
        assertEquals(2, snapshot.nodes.size)
        assertEquals("Wifi", snapshot.nodes[1].linkType)
        assertEquals("reconnecting", snapshot.nodes[1].connectionStatus)
        assertEquals(12.5, snapshot.nodes[1].rttMs, 0.001)
        assertEquals(0.2, snapshot.nodes[1].pktLossPct, 0.001)
        assertEquals(84.0, snapshot.nodes[1].bandwidthMbps, 0.001)
        assertTrue(snapshot.nodes[1].bandwidthMeasured)
        assertEquals(false, snapshot.nodes[1].nativeRpcReady)
        assertEquals(3L, snapshot.nodes[1].heartbeatAgeS)
        assertEquals("ARM v8.2 NEON", snapshot.workers["phone-node"]?.backendType)
        assertEquals("pruned-worker", snapshot.workers.keys.last())
    }

    @Test
    fun `unreachable health probe stays within bounded concurrent timeout`() = runBlocking {
        val started = System.currentTimeMillis()
        val health = SilicaMasterApiClient.probeHealth("http://127.0.0.1")
        val elapsed = System.currentTimeMillis() - started

        assertFalse(health.reachable)
        assertTrue("probe took ${elapsed}ms", elapsed < 4_000L)
    }

    @Test
    fun `probeHealth classifies a 401 on the protected route as authRejected without port fan-out`() = runBlocking {
        val get = FakeGet { url, _ ->
            when {
                url.endsWith("/health") -> RawHttpResponse(200, """{"activeModel":"qwen","engineRunning":true}""")
                url.endsWith("/v1/models") -> RawHttpResponse(401, """{"error":"token required"}""")
                else -> null
            }
        }

        val health = SilicaMasterApiClient.probeHealthWith("http://192.168.1.7:3000", get)

        assertTrue(health.authRejected)
        assertFalse(health.reachable)
        assertTrue(health.detail.contains("Token required"))
        // Single host only: no :8080 fallback once the primary answered.
        assertEquals(2, get.calls.size)
        assertTrue(get.calls.all { it.first.startsWith("http://192.168.1.7:3000") })
    }

    @Test
    fun `probeHealth single healthy host costs two requests and parses the active model`() = runBlocking {
        val get = FakeGet { url, _ ->
            when {
                url.endsWith("/health") ->
                    RawHttpResponse(200, """{"activeModel":"qwen","activeModelId":"qwen-id","engineRunning":true,"activeNodes":2}""")
                url.endsWith("/v1/models") -> RawHttpResponse(200, """{"data":[{"id":"qwen"}]}""")
                else -> null
            }
        }

        val health = SilicaMasterApiClient.probeHealthWith("http://192.168.1.7:3000", get)

        assertTrue(health.reachable)
        assertFalse(health.authRejected)
        assertEquals("qwen", health.activeModel)
        assertEquals("qwen-id", health.activeModelId)
        assertEquals(2, health.activeNodes)
        // The old 4-way :3000/:8080 fan-out is gone for a healthy primary.
        assertEquals(2, get.calls.size)
    }

    @Test
    fun `probeHealth falls back to the alternate port only when the primary is dead`() = runBlocking {
        val get = FakeGet { url, _ ->
            if (url == "http://192.168.1.7:8080/health") {
                RawHttpResponse(200, """{"activeModel":"alt","engineRunning":true}""")
            } else {
                null
            }
        }

        val health = SilicaMasterApiClient.probeHealthWith("http://192.168.1.7:3000", get)

        assertTrue(health.reachable)
        assertEquals("alt", health.activeModel)
        assertTrue(get.calls.any { it.first == "http://192.168.1.7:8080/health" })
    }

    @Test
    fun `probeHealth returns unreachable when no port answers`() = runBlocking {
        val get = FakeGet { _, _ -> null }

        val health = SilicaMasterApiClient.probeHealthWith("http://192.168.1.7:3000", get)

        assertFalse(health.reachable)
        assertFalse(health.authRejected)
        assertTrue(health.detail.contains("Unreachable"))
        // primary (/health + /v1/models) then alternate (/health + /v1/models), all dead.
        assertEquals(4, get.calls.size)
    }

    @Test
    fun `conditional cluster state fetch treats 304 as not modified and keeps the etag`() {
        val notModified = SilicaMasterApiClient.interpretClusterStateResponse(304, "", "\"abc\"")
        assertTrue(notModified != null)
        assertTrue(notModified!!.notModified)
        assertEquals("\"abc\"", notModified.etag)
        assertEquals(null, notModified.snapshot)

        val body = """{"plan":{"nodes":[]}}"""
        val fresh = SilicaMasterApiClient.interpretClusterStateResponse(200, body, "\"def\"")
        assertTrue(fresh != null)
        assertFalse(fresh!!.notModified)
        assertEquals("\"def\"", fresh.etag)
        assertTrue(fresh.snapshot != null)

        assertEquals(null, SilicaMasterApiClient.interpretClusterStateResponse(500, "{}", null))
    }

    @Test
    fun `parseClusterSnapshot falls back to plan nodes telemetry when connectedWorkers has zeroes or false`() {
        val body = """
            {
              "connectedWorkers": [
                {
                  "nodeId": "phone-1",
                  "label": "Pixel",
                  "rttMs": 0.0,
                  "pktLossPct": 0.0,
                  "bandwidthMbps": 0.0,
                  "bandwidthMeasured": false,
                  "heartbeatAgeS": 0
                }
              ],
              "plan": {
                "nodes": [
                  {
                    "nodeId": "phone-1",
                    "label": "Pixel",
                    "role": "Worker",
                    "linkType": "USB",
                    "rttMs": 2.4,
                    "pktLossPct": 0.25,
                    "bandwidthMbps": 412.0,
                    "bandwidthMeasured": true,
                    "rpcNativeReady": true,
                    "heartbeatAgeS": 4
                  }
                ]
              }
            }
        """.trimIndent()

        val snap = SilicaMasterApiClient.interpretClusterStateResponse(200, body, null)?.snapshot
        assertTrue(snap != null)
        val node = snap!!.nodes.single()
        assertEquals(2.4, node.rttMs, 0.001)
        assertEquals(0.25, node.pktLossPct, 0.001)
        assertEquals(412.0, node.bandwidthMbps, 0.001)
        assertTrue(node.bandwidthMeasured)
        assertEquals(4L, node.heartbeatAgeS)
    }

    private class FakeGet(private val responder: (String, String?) -> RawHttpResponse?) : RawHttpGet {
        // probeHostHealth fires /health + /v1/models concurrently on Dispatchers.IO, so the
        // call log must be thread-safe (production uses a stateless HttpURLConnection fetcher).
        val calls = Collections.synchronizedList(mutableListOf<Pair<String, String?>>())
        override suspend fun get(
            url: String,
            bearerToken: String?,
            connectTimeoutMs: Int,
            readTimeoutMs: Int,
        ): RawHttpResponse? {
            calls.add(url to bearerToken)
            return responder(url, bearerToken)
        }
    }
}
