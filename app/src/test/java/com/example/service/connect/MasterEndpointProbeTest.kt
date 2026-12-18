package com.example.service.connect

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Collections

class MasterEndpointProbeTest {
    private class RecordingGet(
        private val responder: (String, String?) -> RawHttpResponse?,
    ) : RawHttpGet {
        val calls: MutableList<Pair<String, String?>> = Collections.synchronizedList(mutableListOf())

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

    @Test
    fun `models 200 marks the endpoint reachable and sends the bearer token`() = runBlocking {
        val get = RecordingGet { _, _ -> RawHttpResponse(status = 200, body = """{"data":[]}""") }
        val probe = MasterEndpointProbe(get).probe("http://192.168.1.10:3000/", "tok")

        assertTrue(probe.reachable)
        assertFalse(probe.bearerTokenRejected)
        assertEquals(200, probe.httpStatus)
        assertEquals(
            listOf("http://192.168.1.10:3000/v1/models" to "tok"),
            get.calls.toList(),
        )
    }

    @Test
    fun `models 401 is classified as a rejected bearer token without falling back to health`() = runBlocking {
        val get = RecordingGet { url, _ ->
            if (url.endsWith("/v1/models")) RawHttpResponse(status = 401) else RawHttpResponse(status = 200)
        }
        val probe = MasterEndpointProbe(get).probe("http://192.168.1.10:3000", null)

        assertFalse(probe.reachable)
        assertTrue(probe.bearerTokenRejected)
        assertTrue(probe.authRequired)
        assertEquals(401, probe.httpStatus)
        assertEquals(listOf("http://192.168.1.10:3000/v1/models" to null), get.calls.toList())
    }

    @Test
    fun `models 403 is also a token rejection`() = runBlocking {
        val get = RecordingGet { _, _ -> RawHttpResponse(status = 403) }
        val probe = MasterEndpointProbe(get).probe("http://192.168.1.10:3000", "wrong")

        assertTrue(probe.bearerTokenRejected)
        assertFalse(probe.reachable)
    }

    @Test
    fun `public health 2xx is a compatibility fallback when models is unavailable`() = runBlocking {
        val get = RecordingGet { url, _ ->
            when {
                url.endsWith("/v1/models") -> RawHttpResponse(status = 404)
                url.endsWith("/health") -> RawHttpResponse(status = 200)
                else -> null
            }
        }
        val probe = MasterEndpointProbe(get).probe("http://192.168.1.10:3000", null)

        assertTrue(probe.reachable)
        assertFalse(probe.bearerTokenRejected)
        assertEquals(
            listOf(
                "http://192.168.1.10:3000/v1/models" to null,
                "http://192.168.1.10:3000/health" to null,
            ),
            get.calls.toList(),
        )
    }

    @Test
    fun `unreachable endpoint reports the last status or null`() = runBlocking {
        val noResponse = MasterEndpointProbe(RecordingGet { _, _ -> null })
            .probe("http://192.168.1.10:3000", null)
        val serverError = MasterEndpointProbe(
            RecordingGet { _, _ -> RawHttpResponse(status = 503) }
        ).probe("http://192.168.1.10:3000", null)

        assertFalse(noResponse.reachable)
        assertFalse(noResponse.bearerTokenRejected)
        assertEquals(null, noResponse.httpStatus)
        assertFalse(serverError.reachable)
        assertEquals(503, serverError.httpStatus)
    }

    @Test
    fun `resolver stops probing the alternate port once auth rejection is seen`() = runBlocking {
        val get = RecordingGet { _, _ -> RawHttpResponse(status = 401) }
        val resolver = MasterEndpointResolver(MasterEndpointProbe(get).asProbeFn())

        val session = resolver.resolve("192.168.1.10:3000", "expired")

        assertEquals(
            listOf("http://192.168.1.10:3000/v1/models" to "expired"),
            get.calls.toList(),
        )
        assertTrue(session?.tokenRejected == true)
    }
}
