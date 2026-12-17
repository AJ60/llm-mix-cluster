package com.example.ui.silica

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper
import com.example.service.HardwareProbe
import com.example.service.RpcService
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import java.io.File
import kotlin.math.max
import kotlin.math.min

/**
 * Callback interface invoked from `libsilica_standalone_jni.so` as each generated token piece
 * arrives; returning `false` cancels decoding promptly.
 */
interface NativeStreamCallback {
    fun onToken(piece: String): Boolean
}

/**
 * Direct JNI binding to `libsilica_standalone_jni.so` (`llama.cpp` v1.1.1 C API).
 */
object NativeStandaloneBridge {
    @Volatile
    var isNativeLoaded: Boolean = runCatching {
        System.loadLibrary("silica_standalone_jni")
        true
    }.getOrDefault(false)
        private set

    external fun nativeLoadModel(
        modelPath: String,
        nativeLibDir: String,
        nCtx: Int,
        nThreads: Int
    ): Boolean

    external fun nativeGenerateStream(
        prompt: String,
        maxTokens: Int,
        callback: NativeStreamCallback
    ): String

    external fun nativeCancel()

    external fun nativeRelease()

    fun releaseSafely() {
        if (!isNativeLoaded) return
        runCatching { nativeRelease() }
    }
}

/**
 * Module 5: PrivateLLM-inspired 100% Local Standalone Mobile Inference Engine.
 *
 * When the Android device is disconnected from a Master hub, it operates as an in-process
 * JNI local LLM engine for 1B-3B GGUF weights:
 *  - Zero telemetry, zero external network calls, zero logs written to public storage.
 *  - Strict LMKD memory guard: AllocatedMemory <= safeCapMb (<= 45% MemTotal default).
 *  - App-private weight vault under Context.filesDir/private_models/.
 *  - Local SQLite chat history persistence scoped strictly to app-private storage.
 */
data class StandaloneModelEntry(
    val id: String,
    val name: String,
    val filePath: String,
    val sizeMb: Long,
    val quant: String,
    val fitsSafeBudget: Boolean
)

data class StandaloneChatMessage(
    val id: Long,
    val role: String, // "user" | "assistant"
    val content: String,
    val tokensPerSec: Double,
    val timestampMs: Long
)

data class StandaloneEngineState(
    val offlineModeActive: Boolean = false,
    val privacyLocked: Boolean = true,
    val loadedModel: StandaloneModelEntry? = null,
    val safeRamBudgetMb: Long = 0L,
    val threads: Int = 4,
    val isGenerating: Boolean = false,
    val lastTokPerSec: Double = 0.0,
    val availableLocalModels: List<StandaloneModelEntry> = emptyList(),
    val statusNote: String = "100% local private runtime — zero external network calls"
)

class PrivateChatHistoryDb(context: Context) :
    SQLiteOpenHelper(context.applicationContext, "silica_private_chat.db", null, 1) {

    override fun onCreate(db: SQLiteDatabase) {
        db.execSQL(
            """
            CREATE TABLE IF NOT EXISTS private_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                tok_per_sec REAL NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            )
            """.trimIndent()
        )
    }

    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) {
        // Forward-compatible migration hook
    }

    fun appendMessage(sessionId: String, role: String, content: String, tokPerSec: Double): Long {
        val db = writableDatabase
        val now = System.currentTimeMillis()
        val stmt = db.compileStatement(
            "INSERT INTO private_messages (session_id, role, content, tok_per_sec, created_at) VALUES (?, ?, ?, ?, ?)"
        )
        stmt.bindString(1, sessionId)
        stmt.bindString(2, role)
        stmt.bindString(3, content)
        stmt.bindDouble(4, tokPerSec)
        stmt.bindLong(5, now)
        return stmt.executeInsert()
    }

    fun loadSessionMessages(sessionId: String): List<StandaloneChatMessage> {
        val out = mutableListOf<StandaloneChatMessage>()
        val db = readableDatabase
        db.rawQuery(
            "SELECT id, role, content, tok_per_sec, created_at FROM private_messages WHERE session_id = ? ORDER BY id ASC",
            arrayOf(sessionId)
        ).use { c ->
            while (c.moveToNext()) {
                out.add(
                    StandaloneChatMessage(
                        id = c.getLong(0),
                        role = c.getString(1),
                        content = c.getString(2),
                        tokensPerSec = c.getDouble(3),
                        timestampMs = c.getLong(4)
                    )
                )
            }
        }
        return out
    }

    fun wipeAllPrivateHistory() {
        writableDatabase.delete("private_messages", null, null)
    }
}

class StandaloneInferenceEngine(private val context: Context) {

    private val vaultDir: File = File(context.applicationContext.filesDir, "private_models").apply {
        if (!exists()) mkdirs()
    }
    private val historyDb = PrivateChatHistoryDb(context)

    private val _state = MutableStateFlow(StandaloneEngineState())
    val state: StateFlow<StandaloneEngineState> = _state.asStateFlow()

    /**
     * Scans the app-private weight vault for local 1B-3B GGUF weights and enforces the
     * Zero-OOM LMKD guard before allowing any standalone model to load.
     */
    fun refreshPrivateVault(): List<StandaloneModelEntry> {
        val mem = HardwareProbe.readProcMemInfo()
        val cpu = HardwareProbe.probeCpuAndCores()
        val safeBudgetMb = mem.safeCapMb
        val threads = min(max(1, cpu.bigCoreCount), 6)

        val entries = vaultDir.listFiles { f ->
            f.isFile && f.name.endsWith(".gguf", ignoreCase = true) && !f.name.contains("mmproj", ignoreCase = true)
        }?.map { file ->
            val sizeMb = max(1L, file.length() / (1024L * 1024L))
            val quantMatch = Regex("(Q[2-8]_[A-Z0-9_]+|IQ[1-4]_[A-Z0-9_]+|TQ1_0)", RegexOption.IGNORE_CASE)
                .find(file.name)?.value?.uppercase() ?: "Q4_K_M"
            StandaloneModelEntry(
                id = file.name.lowercase().replace(Regex("[^a-z0-9]+"), "-"),
                name = file.name.removeSuffix(".gguf"),
                filePath = file.absolutePath,
                sizeMb = sizeMb,
                quant = quantMatch,
                fitsSafeBudget = sizeMb + 192L <= safeBudgetMb
            )
        }?.sortedBy { it.sizeMb } ?: emptyList()

        _state.update {
            it.copy(
                safeRamBudgetMb = safeBudgetMb,
                threads = threads,
                availableLocalModels = entries,
                statusNote = if (entries.isEmpty()) {
                    "Vault ready (${safeBudgetMb} MB LMKD cap). Import a 1B-3B .gguf for 100% offline chat."
                } else {
                    "${entries.size} private GGUF model(s) ready · ${safeBudgetMb} MB LMKD safe ceiling"
                }
            )
        }
        return entries
    }

    /**
     * Activates standalone offline mode for a verified private GGUF model.
     * Refuses to load any model exceeding the device's Zero-OOM physical RAM guard.
     */
    fun loadStandaloneModel(entry: StandaloneModelEntry): Result<StandaloneModelEntry> {
        val mem = HardwareProbe.readProcMemInfo()
        if (!File(entry.filePath).exists()) {
            return Result.failure(IllegalStateException("GGUF file not found in private vault"))
        }
        if (entry.sizeMb + 192L > mem.safeCapMb) {
            return Result.failure(
                IllegalStateException(
                    "Blocked by LMKD Zero-OOM Guard: ${entry.sizeMb} MB model + KV exceeds ${mem.safeCapMb} MB safe cap"
                )
            )
        }
        if (!NativeStandaloneBridge.isNativeLoaded) {
            return Result.failure(
                IllegalStateException("Native standalone runtime unavailable (libsilica_standalone_jni.so not loaded)")
            )
        }
        val nativeDir = context.applicationContext.applicationInfo.nativeLibraryDir ?: ""
        val threads = _state.value.threads.coerceIn(1, 8)
        val ok = runCatching {
            NativeStandaloneBridge.nativeLoadModel(entry.filePath, nativeDir, 4096, threads)
        }.getOrDefault(false)
        if (!ok) {
            return Result.failure(
                IllegalStateException("Native standalone runtime failed to initialize ${entry.name}")
            )
        }
        _state.update {
            it.copy(
                offlineModeActive = true,
                loadedModel = entry,
                safeRamBudgetMb = mem.safeCapMb,
                statusNote = "Standalone Private Mode: ${entry.name} (${entry.quant}) · Resident KV"
            )
        }
        RpcService.logEngineEvent("Standalone offline model armed via JNI: ${entry.name} (${entry.sizeMb} MB)")
        return Result.success(entry)
    }

    /**
     * Runs in-process JNI llama.cpp v1.1.1 inference preserving KV cache across turns,
     * streaming tokens back as a Kotlin Flow and persisting history in local SQLite.
     */
    fun streamPrivateCompletion(sessionId: String, prompt: String, maxTokens: Int = 256): Flow<String> = callbackFlow {
        val loaded = _state.value.loadedModel
            ?: throw IllegalStateException("No local GGUF model loaded in standalone vault")
        val mem = HardwareProbe.readProcMemInfo()
        if (loaded.sizeMb + 192L > mem.safeCapMb) {
            throw IllegalStateException(
                "Blocked by LMKD Zero-OOM Guard: ${loaded.sizeMb} MB + KV exceeds ${mem.safeCapMb} MB safe cap"
            )
        }
        if (!NativeStandaloneBridge.isNativeLoaded) {
            throw IllegalStateException(
                "Native standalone runtime unavailable (libsilica_standalone_jni.so not loaded)"
            )
        }

        val nativeDir = context.applicationContext.applicationInfo.nativeLibraryDir ?: ""
        val threads = _state.value.threads.coerceIn(1, 8)
        historyDb.appendMessage(sessionId, "user", prompt, 0.0)
        _state.update { it.copy(isGenerating = true) }

        val startedMs = System.currentTimeMillis()
        val fullOutput = StringBuilder()
        var tokenCount = 0

        val job = launch(Dispatchers.IO) {
            try {
                val modelReady = NativeStandaloneBridge.nativeLoadModel(loaded.filePath, nativeDir, 4096, threads)
                if (!modelReady) {
                    throw IllegalStateException("Native standalone model failed to open ${loaded.name}")
                }
                NativeStandaloneBridge.nativeGenerateStream(
                    prompt = prompt,
                    maxTokens = maxTokens,
                    callback = object : NativeStreamCallback {
                        override fun onToken(piece: String): Boolean {
                            if (piece.isNotEmpty()) {
                                fullOutput.append(piece)
                                tokenCount += 1
                                val sendRes = trySend(piece)
                                if (sendRes.isClosed) {
                                    return false
                                }
                            }
                            return !isClosedForSend
                        }
                    }
                )
                close()
            } catch (t: Throwable) {
                close(t)
            } finally {
                val elapsedSec = max(0.05, (System.currentTimeMillis() - startedMs) / 1000.0)
                val tokS = tokenCount / elapsedSec
                if (fullOutput.isNotEmpty()) {
                    historyDb.appendMessage(sessionId, "assistant", fullOutput.toString(), tokS)
                }
                _state.update { it.copy(isGenerating = false, lastTokPerSec = tokS) }
            }
        }

        awaitClose {
            NativeStandaloneBridge.nativeCancel()
            job.cancel()
        }
    }.flowOn(Dispatchers.IO)

    fun releaseResources() {
        NativeStandaloneBridge.releaseSafely()
        _state.update {
            it.copy(
                offlineModeActive = false,
                loadedModel = null,
                isGenerating = false,
                statusNote = "Standalone runtime released"
            )
        }
    }

    fun loadHistory(sessionId: String): List<StandaloneChatMessage> =
        historyDb.loadSessionMessages(sessionId)

    fun wipePrivateData() {
        historyDb.wipeAllPrivateHistory()
        _state.update { it.copy(statusNote = "Private SQLite chat history wiped securely") }
    }
}
