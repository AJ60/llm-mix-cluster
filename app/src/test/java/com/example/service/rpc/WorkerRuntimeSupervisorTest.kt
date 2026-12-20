package com.example.service.rpc

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class WorkerRuntimeSupervisorTest {

    private lateinit var ops: FakeOps
    private var virtualNow = 1_000_000L
    private val sleeps = mutableListOf<Long>()

    private val vclock: () -> Long = { virtualNow }
    private val vsleep: suspend (Long) -> Unit = { ms ->
        sleeps.add(ms)
        virtualNow += ms
    }

    @Before
    fun setUp() {
        ops = FakeOps()
        virtualNow = 1_000_000L
        sleeps.clear()
    }

    private fun supervisor(
        maxAttempts: Int = 5,
        baseBackoffMs: Long = 100L,
        deferPatienceMs: Long = 120_000L,
    ): WorkerRuntimeSupervisor = WorkerRuntimeSupervisor(
        ops = ops,
        clock = vclock,
        sleep = vsleep,
        maxAttempts = maxAttempts,
        baseBackoffMs = baseBackoffMs,
        deferPatienceMs = deferPatienceMs,
    )

    @Test
    fun `startShared runs the transaction in order and reaches Running`() = runBlocking {
        val s = supervisor()

        val ok = s.startShared("10.0.0.1:3000")

        assertTrue(ok)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
        assertEquals("10.0.0.1:3000", s.state.value.masterHostPort)
        assertEquals(1, s.state.value.attempt)
        assertEquals(listOf("quiesce", "teardown", "bind", "register", "heartbeat"), ops.calls)
    }

    @Test
    fun `state changes are reported to the observability callback`() = runBlocking {
        val seen = mutableListOf<SupervisorPhase>()
        val s = WorkerRuntimeSupervisor(
            ops = ops,
            clock = vclock,
            sleep = vsleep,
            onStateChange = { seen.add(it.phase) },
        )

        assertTrue(s.startShared("10.0.0.1:3000"))
        assertEquals(SupervisorPhase.Running, seen.last())
        assertTrue(seen.contains(SupervisorPhase.Quiescing))
        assertTrue(seen.contains(SupervisorPhase.Binding))
    }

    @Test
    fun `startShared bind failure returns false and stays Idle without retrying`() = runBlocking {
        ops.enqueueBind(BindOutcome.Failed("bind refused"))
        val s = supervisor()

        val ok = s.startShared("10.0.0.1:3000")

        assertFalse(ok)
        assertEquals(SupervisorPhase.Idle, s.state.value.phase)
        assertEquals("bind refused", s.state.value.detail)
        assertEquals(1, ops.bindCount)
        assertEquals(listOf("quiesce", "teardown", "bind"), ops.calls)
    }

    @Test
    fun `startShared while deferred fails fast without touching the runtime`() = runBlocking {
        ops.defer = "low memory"
        val s = supervisor()

        val ok = s.startShared("10.0.0.1:3000")

        assertFalse(ok)
        assertEquals(SupervisorPhase.Idle, s.state.value.phase)
        assertEquals("deferred: low memory", s.state.value.detail)
        assertTrue(ops.calls.isEmpty())
        assertEquals(0, ops.bindCount)
    }

    @Test
    fun `handleUnexpectedStop exhausts bind attempts into Degraded`() = runBlocking {
        ops.enqueueBind(
            BindOutcome.Failed("x"),
            BindOutcome.Failed("y"),
            BindOutcome.Failed("z"),
        )
        val s = supervisor(maxAttempts = 3)

        val ok = s.handleUnexpectedStop("10.0.0.1:3000", "process crashed")

        assertFalse(ok)
        assertEquals(SupervisorPhase.Degraded, s.state.value.phase)
        assertEquals(3, s.state.value.attempt)
        assertEquals("z", s.state.value.detail)
        assertEquals(3, ops.bindCount)
        assertEquals("10.0.0.1:3000", s.state.value.masterHostPort)
    }

    @Test
    fun `handleUnexpectedStop recovers on a later attempt and keeps the same master`() = runBlocking {
        ops.enqueueBind(BindOutcome.Failed("x"), BindOutcome.Failed("y"), BindOutcome.Bound)
        val s = supervisor(maxAttempts = 5)

        val ok = s.handleUnexpectedStop("10.0.0.9:3000", "process crashed")

        assertTrue(ok)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
        assertEquals(3, s.state.value.attempt)
        assertEquals("10.0.0.9:3000", s.state.value.masterHostPort)
        assertEquals(3, ops.bindCount)
        assertEquals(listOf(100L, 200L), sleeps)
    }

    @Test
    fun `handleUnexpectedStop defers beyond patience into Degraded without binding`() = runBlocking {
        ops.defer = "low memory"
        val s = supervisor(baseBackoffMs = 100L, deferPatienceMs = 1_000L)

        val ok = s.handleUnexpectedStop("10.0.0.1:3000", "process crashed")

        assertFalse(ok)
        assertEquals(SupervisorPhase.Degraded, s.state.value.phase)
        assertEquals("deferred: low memory", s.state.value.detail)
        assertEquals(0, ops.bindCount)
        assertTrue(sleeps.isNotEmpty())
    }

    @Test
    fun `handleUnexpectedStop recovers once the defer clears`() = runBlocking {
        ops.deferResponder = { if (ops.deferCalls <= 2) "thermal throttle" else null }
        val s = supervisor(baseBackoffMs = 100L, deferPatienceMs = 10_000L)

        val ok = s.handleUnexpectedStop("10.0.0.1:3000", "process crashed")

        assertTrue(ok)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
        assertEquals(1, s.state.value.attempt)
        assertEquals(1, ops.bindCount)
    }

    @Test
    fun `manualReconnect resets the attempt budget from Degraded`() = runBlocking {
        ops.enqueueBind(BindOutcome.Failed("a"), BindOutcome.Failed("b"), BindOutcome.Failed("c"))
        val s = supervisor(maxAttempts = 3)
        assertFalse(s.handleUnexpectedStop("10.0.0.1:3000", "crash"))
        assertEquals(SupervisorPhase.Degraded, s.state.value.phase)

        // Fresh budget: clear the queued failures so the next bind succeeds.
        ops.bindResults.clear()
        val ok = s.manualReconnect("10.0.0.1:3000")

        assertTrue(ok)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
        assertEquals(1, s.state.value.attempt)
    }

    @Test
    fun `stopShared tears the runtime down to Idle`() = runBlocking {
        val s = supervisor()
        assertTrue(s.startShared("10.0.0.1:3000"))
        ops.calls.clear()

        s.stopShared("user disabled sharing")

        assertEquals(SupervisorPhase.Idle, s.state.value.phase)
        assertEquals("user disabled sharing", s.state.value.detail)
        assertEquals(listOf("quiesce", "teardown"), ops.calls)
    }

    @Test
    fun `single-runtime guard refuses to bind while the process survives teardown`() = runBlocking {
        ops.aliveOnTeardown = { true }
        val s = supervisor(maxAttempts = 3)

        val ok = s.handleUnexpectedStop("10.0.0.1:3000", "crash")

        assertFalse(ok)
        assertEquals(SupervisorPhase.Degraded, s.state.value.phase)
        assertEquals("runtime still alive after teardown", s.state.value.detail)
        assertEquals(3, ops.teardownCount)
        assertEquals(0, ops.bindCount)
    }

    @Test
    fun `onTransportChange re-registers only when Running`() = runBlocking {
        val idle = supervisor()
        idle.onTransportChange()
        assertTrue(ops.calls.isEmpty())

        ops.calls.clear()
        val s = supervisor()
        assertTrue(s.startShared("10.0.0.1:3000"))
        ops.calls.clear()

        s.onTransportChange()

        assertEquals(listOf("register"), ops.calls)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
    }

    @Test
    fun `latest request wins and the superseded round never publishes Running`() = runBlocking {
        // Real clock + real (tiny) backoff so coroutines interleave deterministically.
        val gate = CompletableDeferred<Unit>()
        ops.bindGate = gate
        val s = WorkerRuntimeSupervisor(
            ops = ops,
            clock = { System.currentTimeMillis() },
            sleep = { delay(it) },
            maxAttempts = 5,
            baseBackoffMs = 10L,
        )

        val first = async(Dispatchers.Default) { s.handleUnexpectedStop("master-a:3000", "crash") }
        withTimeout(3_000) {
            while (ops.bindCount == 0) delay(5)
        }
        // UNDISPATCHED so the newer round takes its generation ticket synchronously
        // (and then parks on the mutex) before the gate releases the superseded round.
        val second = async(Dispatchers.Default, start = CoroutineStart.UNDISPATCHED) {
            s.manualReconnect("master-b:3000")
        }
        gate.complete(Unit)

        val firstResult = first.await()
        val secondResult = second.await()

        assertFalse(firstResult)
        assertTrue(secondResult)
        assertEquals(SupervisorPhase.Running, s.state.value.phase)
        assertEquals("master-b:3000", s.state.value.masterHostPort)
    }

    private class FakeOps : WorkerRuntimeOps {
        var defer: String? = null
        var deferResponder: () -> String? = { defer }
        var deferCalls = 0
        var alive = false
        var aliveOnTeardown: (Int) -> Boolean = { false }
        @Volatile var teardownCount = 0
        @Volatile var bindCount = 0
        var bindGate: CompletableDeferred<Unit>? = null
        val bindResults: ArrayDeque<BindOutcome> = ArrayDeque()
        val calls: MutableList<String> = mutableListOf()

        override suspend fun quiesce() {
            calls.add("quiesce")
        }

        override suspend fun teardown(reason: String) {
            calls.add("teardown")
            teardownCount++
            alive = aliveOnTeardown(teardownCount)
        }

        override suspend fun bind(): BindOutcome {
            calls.add("bind")
            bindCount++
            bindGate?.await()
            return if (bindResults.isNotEmpty()) bindResults.removeFirst() else BindOutcome.Bound
        }

        override suspend fun register() {
            calls.add("register")
        }

        override suspend fun resumeHeartbeat() {
            calls.add("heartbeat")
        }

        override suspend fun deferReason(): String? {
            deferCalls++
            return deferResponder()
        }

        override fun isAlive(): Boolean = alive

        fun enqueueBind(vararg results: BindOutcome) {
            results.forEach { bindResults.addLast(it) }
        }
    }
}