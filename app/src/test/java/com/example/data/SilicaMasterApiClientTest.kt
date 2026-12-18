package com.example.data

import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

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
}
