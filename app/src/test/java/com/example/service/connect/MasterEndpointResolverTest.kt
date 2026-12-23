package com.example.service.connect

import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Collections
import java.util.concurrent.atomic.AtomicInteger

class MasterEndpointResolverTest {
    private class RecordingProbe(
        private val responder: suspend (String, String?) -> EndpointProbe,
    ) : EndpointProbeFn {
        val calls: MutableList<Pair<String, String?>> = Collections.synchronizedList(mutableListOf())
        val count = AtomicInteger(0)

        override suspend fun probe(baseUrl: String, bearerToken: String?): EndpointProbe {
            count.incrementAndGet()
            calls.add(baseUrl to bearerToken)
            return responder(baseUrl, bearerToken)
        }
    }

    @Test
    fun `first reachable port wins and is reused without re-probing`() = runBlocking {
        val probe = RecordingProbe { url, _ ->
            if (url == "http://192.168.1.10:3000") EndpointProbe(reachable = true, latencyMs = 12L)
            else EndpointProbe(reachable = false)
        }
        val resolver = MasterEndpointResolver(probe, clock = { 5_000L })

        val first = resolver.resolve("192.168.1.10:3000", "tok")
        val second = resolver.resolve("192.168.1.10:3000", "tok")

        assertNotNull(first)
        assertEquals("http://192.168.1.10:3000", first?.baseUrl)
        assertEquals(listOf("http://192.168.1.10:3000" to "tok"), probe.calls.toList())
        assertEquals(1, probe.count.get())
        assertEquals(first, second)
        assertEquals(5_000L, first?.resolvedAtEpochMs)
        assertFalse(first!!.tokenRejected)
    }

    @Test
    fun `falls back to the alternate compatibility port when the primary is unreachable`() = runBlocking {
        val probe = RecordingProbe { url, _ ->
            if (url == "http://192.168.1.10:8080") EndpointProbe(reachable = true)
            else EndpointProbe(reachable = false)
        }
        val resolver = MasterEndpointResolver(probe)

        val session = resolver.resolve("192.168.1.10:3000")

        assertEquals(
            listOf("http://192.168.1.10:3000", "http://192.168.1.10:8080"),
            probe.calls.map { it.first },
        )
        assertEquals("http://192.168.1.10:8080", session?.baseUrl)
        assertEquals(
            listOf("http://192.168.1.10:3000", "http://192.168.1.10:8080"),
            MasterEndpointResolver.candidateBaseUrls("192.168.1.10:3000"),
        )
    }

    @Test
    fun `requested 8080 port is tried before the 3000 compatibility port`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = false) }
        val resolver = MasterEndpointResolver(probe)

        resolver.resolve("192.168.1.10:8080")

        assertEquals(
            listOf("http://192.168.1.10:8080", "http://192.168.1.10:3000"),
            MasterEndpointResolver.candidateBaseUrls("192.168.1.10:8080"),
        )
        assertEquals(
            listOf("http://192.168.1.10:8080", "http://192.168.1.10:3000"),
            probe.calls.map { it.first },
        )
    }

    @Test
    fun `bare host is normalized to port 3000 then 8080`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = false) }
        val resolver = MasterEndpointResolver(probe)

        resolver.resolve("192.168.1.10")

        assertEquals(
            listOf("http://192.168.1.10:3000", "http://192.168.1.10:8080"),
            probe.calls.map { it.first },
        )
    }

    @Test
    fun `custom port falls back to 3000 without double port`() {
        assertEquals(
            listOf("http://192.168.1.50:4000", "http://192.168.1.50:3000"),
            MasterEndpointResolver.candidateBaseUrls("192.168.1.50:4000"),
        )
        assertEquals(
            listOf("http://[::1]:4000", "http://[::1]:3000"),
            MasterEndpointResolver.candidateBaseUrls("[::1]:4000"),
        )
    }

    @Test
    fun `auth rejection stops fallback probing and is surfaced`() = runBlocking {
        val probe = RecordingProbe { _, _ ->
            EndpointProbe(reachable = false, httpStatus = 401, bearerTokenRejected = true)
        }
        val resolver = MasterEndpointResolver(probe)

        val session = resolver.resolve("192.168.1.10:3000", "expired-token")

        assertEquals(listOf("http://192.168.1.10:3000"), probe.calls.map { it.first })
        assertNotNull(session)
        assertTrue(session!!.tokenRejected)
        assertTrue(session.authRequired)
        assertEquals("http://192.168.1.10:3000", session.baseUrl)
        // Rejections are not cached: a retry (e.g. after pairing) probes fresh.
        assertNull(resolver.cachedSession)
        resolver.resolve("192.168.1.10:3000", "expired-token")
        assertEquals(2, probe.count.get())
    }

    @Test
    fun `403 without explicit flag also counts as token rejection`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = false, httpStatus = 403) }
        val resolver = MasterEndpointResolver(probe)

        val session = resolver.resolve("192.168.1.10:3000", "token")

        assertEquals(1, probe.count.get())
        assertTrue(session?.tokenRejected == true)
    }

    @Test
    fun `all ports unreachable returns null and is not cached`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = false) }
        val resolver = MasterEndpointResolver(probe)

        assertNull(resolver.resolve("192.168.1.10:3000"))
        assertEquals(2, probe.count.get())
        assertNull(resolver.cachedSession)

        resolver.resolve("192.168.1.10:3000")
        assertEquals(4, probe.count.get())
    }

    @Test
    fun `invalidate and force trigger a fresh resolution`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = true) }
        val resolver = MasterEndpointResolver(probe)

        resolver.resolve("192.168.1.10:3000")
        assertEquals(1, probe.count.get())

        resolver.invalidate()
        resolver.resolve("192.168.1.10:3000")
        assertEquals(2, probe.count.get())

        resolver.resolve("192.168.1.10:3000", force = true)
        assertEquals(3, probe.count.get())
    }

    @Test
    fun `changing host or bearer token bypasses the cached session`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = true) }
        val resolver = MasterEndpointResolver(probe)

        resolver.resolve("192.168.1.10:3000", "tok-a")
        resolver.resolve("192.168.1.10:3000", "tok-b")
        resolver.resolve("192.168.1.11:3000", "tok-b")

        assertEquals(3, probe.count.get())
        assertEquals(
            listOf(
                "http://192.168.1.10:3000" to "tok-a",
                "http://192.168.1.10:3000" to "tok-b",
                "http://192.168.1.11:3000" to "tok-b",
            ),
            probe.calls.toList(),
        )
    }

    @Test
    fun `concurrent resolves share a single probe round`() = runBlocking {
        val probe = RecordingProbe { _, _ ->
            delay(50)
            EndpointProbe(reachable = true)
        }
        val resolver = MasterEndpointResolver(probe)

        val sessions = (1..4).map {
            async { resolver.resolve("192.168.1.10:3000", "tok") }
        }.awaitAll()

        assertEquals(1, probe.count.get())
        assertTrue(sessions.all { it?.baseUrl == "http://192.168.1.10:3000" })
    }

    @Test
    fun `blank bearer token is normalized to null`() = runBlocking {
        val probe = RecordingProbe { _, _ -> EndpointProbe(reachable = true) }
        val resolver = MasterEndpointResolver(probe)

        val session = resolver.resolve("192.168.1.10:3000", "   ")

        assertNull(session?.bearerToken)
        assertEquals(listOf("http://192.168.1.10:3000" to null), probe.calls.toList())
    }
}
