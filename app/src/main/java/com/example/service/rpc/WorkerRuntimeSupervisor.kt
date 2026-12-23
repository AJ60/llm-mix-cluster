package com.example.service.rpc

import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.cancellation.CancellationException

/** Lifecycle phases of the shared worker runtime owned by [WorkerRuntimeSupervisor]. */
enum class SupervisorPhase {
    /** No shared worker running. */
    Idle,

    /** Shared worker is bound, registered, and heartbeating. */
    Running,

    /** Pausing heartbeats/registration before a reconnect transaction. */
    Quiescing,

    /** Tearing down the previous runtime. */
    Stopping,

    /** Rebinding listeners and waiting for readiness (also published while deferred). */
    Binding,

    /** Re-registering with the master. */
    Registering,

    /** Resuming the heartbeat loop. */
    Heartbeating,

    /** Reconnect attempts exhausted or deferred beyond patience; a manual CTA is required. */
    Degraded,

    /** Unrecoverable; the supervisor will not retry on its own. */
    Fatal,
}

/** Observable snapshot of [WorkerRuntimeSupervisor]. */
data class SupervisorState(
    val phase: SupervisorPhase,
    val masterHostPort: String? = null,
    val attempt: Int = 0,
    val detail: String? = null,
    val sinceEpochMs: Long = 0L,
)

/** Outcome of the bind step of a reconnect transaction. */
sealed interface BindOutcome {
    data object Bound : BindOutcome
    data class Failed(val reason: String) : BindOutcome
}

/**
 * The narrow seam through which the supervisor drives the worker runtime.
 * `RpcService` implements this by delegating to its existing primitives
 * (`stopWorkerAndFreeRam`, `startWorkerPipeline`, `notifyMasterViaUdpOrHttp`,
 * `startMasterHeartbeatLoop`); the supervisor never touches processes or sockets
 * directly and never changes the registration payload.
 */
interface WorkerRuntimeOps {
    /** Pause heartbeat + master registration so a reconnect never races in-flight traffic. */
    suspend fun quiesce()

    /** Tear down the current runtime (process, sockets, jobs). Must be idempotent. */
    suspend fun teardown(reason: String)

    /** Bind a fresh runtime and bring the listener up; suspends until ready or failure. */
    suspend fun bind(): BindOutcome

    /** Register with the master (UDP beacon + HTTP) after a successful bind. */
    suspend fun register()

    /** Resume the periodic heartbeat loop. */
    suspend fun resumeHeartbeat()

    /** Non-null while a reconnect must be deferred (low memory, LMK backoff, thermal critical). */
    suspend fun deferReason(): String?

    /** True while a worker runtime process is alive (single-runtime guard). */
    fun isAlive(): Boolean
}

/**
 * Owns the shared worker runtime lifecycle: one transactional reconnect
 * (quiesce -> stop -> bind -> listener-ready -> register -> heartbeat) with
 * bounded exponential backoff, a single-runtime guard, defer handling, and an
 * honest [SupervisorState] stream so the coordinator/UI can reconcile instead of
 * showing a stale "connected + sharing" badge.
 *
 * Wiring note: with `SILICA_SUPERVISOR_RECONNECT` on (the shipped default), the
 * coordinator-driven share lifecycle routes through the supervisor —
 * `WorkerController.startWorker` delegates to [startShared] and `stopWorker` to
 * [stopShared]; the watchdog's budget-exhaustion handoff calls
 * [handleUnexpectedStop] and the Home reconnect CTA calls [manualReconnect].
 * Headless `ACTION_AUTO_DETECT_MASTER` / `ACTION_START_WORKER` provisioning still
 * binds the runtime directly (legacy path). With the flag off, the legacy watchdog
 * direct-restart path is preserved unchanged.
 *
 * Guarantees:
 * - Single-flight + latest-wins: every entry takes a generation ticket; a
 *   superseded round aborts before publishing a terminal phase or binding.
 * - Single runtime: teardown completes and [WorkerRuntimeOps.isAlive] is false
 *   before bind, so the phone never runs two worker processes.
 * - Bounded: bind failures stop after [maxAttempts]; a persistent defer stops
 *   after [deferPatienceMs]; then [SupervisorPhase.Degraded] (manual CTA). It
 *   never loops silently forever.
 * - No silent switching: reconnect stays on the same master + transport;
 *   [onTransportChange] only re-registers and never re-discovers.
 */
class WorkerRuntimeSupervisor(
    private val ops: WorkerRuntimeOps,
    private val clock: () -> Long = System::currentTimeMillis,
    private val sleep: suspend (Long) -> Unit = { delay(it) },
    private val maxAttempts: Int = 5,
    private val baseBackoffMs: Long = 1_000L,
    private val maxBackoffMs: Long = 30_000L,
    private val deferPatienceMs: Long = 120_000L,
    private val onStateChange: (SupervisorState) -> Unit = {},
) {
    private val _state = MutableStateFlow(SupervisorState(SupervisorPhase.Idle))
    val state: StateFlow<SupervisorState> = _state.asStateFlow()

    private val mutex = Mutex()
    private val generation = AtomicLong(0L)

    /**
     * Initial (coordinator-driven) start: one transaction attempt, no reconnect
     * loop, so a user-initiated "share this phone" fails fast instead of hanging
     * through backoff. Returns true when the runtime reaches [SupervisorPhase.Running].
     */
    suspend fun startShared(masterHostPort: String): Boolean {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value.phase == SupervisorPhase.Running
            runTransaction(ticket, masterHostPort, bounded = false, triggerReason = "start")
        }
    }

    /** Stop the shared worker (user/coordinator-initiated). No reconnect. */
    suspend fun stopShared(reason: String) {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock
            runSafe { ops.quiesce() }
            runSafe { ops.teardown(reason) }
            publish(ticket, SupervisorState(SupervisorPhase.Idle, detail = reason, sinceEpochMs = clock()))
        }
    }

    /**
     * The runtime died while sharing was still on. Bounded reconnect on the same
     * master/transport; [SupervisorPhase.Degraded] when attempts/patience run out.
     */
    suspend fun handleUnexpectedStop(masterHostPort: String, reason: String): Boolean {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value.phase == SupervisorPhase.Running
            runTransaction(ticket, masterHostPort, bounded = true, triggerReason = reason)
        }
    }

    /** Manual "Reconnect" CTA from [SupervisorPhase.Degraded]; resets the attempt budget. */
    suspend fun manualReconnect(masterHostPort: String): Boolean {
        val ticket = generation.incrementAndGet()
        return mutex.withLock {
            if (isStale(ticket)) return@withLock _state.value.phase == SupervisorPhase.Running
            runTransaction(ticket, masterHostPort, bounded = true, triggerReason = "manual reconnect")
        }
    }

    /**
     * Transport changed while healthy: re-register on the same master so the
     * Master re-learns the link. Never re-discovers and never switches master.
     */
    suspend fun onTransportChange() {
        mutex.withLock {
            if (_state.value.phase != SupervisorPhase.Running) return@withLock
            runSafe { ops.register() }
        }
    }

    private suspend fun runTransaction(
        ticket: Long,
        masterHostPort: String,
        bounded: Boolean,
        triggerReason: String,
    ): Boolean {
        var attempt = 0
        var deferSince: Long? = null
        var lastError: String? = null

        while (true) {
            if (isStale(ticket)) return _state.value.phase == SupervisorPhase.Running
            val now = clock()

            val defer = safeDefer()
            if (defer != null) {
                if (!bounded) {
                    publish(ticket, SupervisorState(SupervisorPhase.Idle, masterHostPort, 0, "deferred: $defer", now))
                    return false
                }
                val since = deferSince ?: now.also { deferSince = it }
                if (now - since >= deferPatienceMs) {
                    publish(
                        ticket,
                        SupervisorState(SupervisorPhase.Degraded, masterHostPort, attempt, "deferred: $defer", now)
                    )
                    return false
                }
                publish(ticket, SupervisorState(SupervisorPhase.Binding, masterHostPort, attempt, "deferred: $defer", now))
                sleep(backoffFor(attempt))
                continue
            }
            deferSince = null

            if (bounded && attempt >= maxAttempts) {
                publish(
                    ticket,
                    SupervisorState(
                        SupervisorPhase.Degraded,
                        masterHostPort,
                        attempt,
                        lastError ?: "reconnect attempts exhausted",
                        now
                    )
                )
                return false
            }
            attempt++

            publish(ticket, phase(SupervisorPhase.Quiescing, masterHostPort, attempt, triggerReason, now))
            runSafe { ops.quiesce() }

            publish(ticket, phase(SupervisorPhase.Stopping, masterHostPort, attempt, triggerReason, now))
            runSafe { ops.teardown("supervisor teardown (attempt $attempt)") }

            // Single-runtime guard: never bind over a live process.
            if (ops.isAlive()) {
                lastError = "runtime still alive after teardown"
                if (!bounded) {
                    publish(ticket, SupervisorState(SupervisorPhase.Idle, masterHostPort, attempt, lastError, clock()))
                    return false
                }
                sleep(backoffFor(attempt))
                continue
            }

            publish(ticket, phase(SupervisorPhase.Binding, masterHostPort, attempt, triggerReason, clock()))
            val bind = runSafe { ops.bind() }
                .getOrElse { BindOutcome.Failed(it.message ?: "bind threw") }
            if (bind is BindOutcome.Failed) {
                lastError = bind.reason
                if (isStale(ticket)) return _state.value.phase == SupervisorPhase.Running
                if (!bounded) {
                    // Initial start fails fast; the coordinator surfaces the reason.
                    publish(ticket, SupervisorState(SupervisorPhase.Idle, masterHostPort, attempt, lastError, clock()))
                    return false
                }
                sleep(backoffFor(attempt))
                continue
            }
            if (isStale(ticket)) return _state.value.phase == SupervisorPhase.Running

            publish(ticket, phase(SupervisorPhase.Registering, masterHostPort, attempt, triggerReason, clock()))
            val registerRes = runSafe { ops.register() }
            if (registerRes.isFailure) {
                lastError = registerRes.exceptionOrNull()?.message ?: "register failed"
                if (isStale(ticket)) return _state.value.phase == SupervisorPhase.Running
                if (!bounded) {
                    publish(ticket, SupervisorState(SupervisorPhase.Idle, masterHostPort, attempt, lastError, clock()))
                    return false
                }
                sleep(backoffFor(attempt))
                continue
            }

            publish(ticket, phase(SupervisorPhase.Heartbeating, masterHostPort, attempt, triggerReason, clock()))
            runSafe { ops.resumeHeartbeat() }

            publish(ticket, phase(SupervisorPhase.Running, masterHostPort, attempt, null, clock()))
            return true
        }
    }

    private fun backoffFor(attempt: Int): Long {
        if (attempt <= 0) return baseBackoffMs
        val shifted = baseBackoffMs shl (attempt - 1).coerceAtMost(20)
        return if (shifted <= 0L) maxBackoffMs else shifted.coerceAtMost(maxBackoffMs)
    }

    private fun phase(
        value: SupervisorPhase,
        masterHostPort: String,
        attempt: Int,
        detail: String?,
        now: Long,
    ): SupervisorState = SupervisorState(value, masterHostPort, attempt, detail, now)

    private fun publish(ticket: Long, newState: SupervisorState) {
        if (isStale(ticket)) return
        val previous = _state.value
        _state.value = newState
        if (previous.phase != newState.phase || previous.detail != newState.detail || previous.attempt != newState.attempt) {
            try {
                onStateChange(newState)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                // Observability callback must never break the supervisor state machine.
            }
        }
    }

    private fun isStale(ticket: Long): Boolean = generation.get() != ticket

    private inline fun <T> runSafe(block: () -> T): Result<T> = try {
        Result.success(block())
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        Result.failure(e)
    }

    private suspend fun safeDefer(): String? = runSafe {
        ops.deferReason()
    }.getOrNull()
}