package com.example.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.core.handlers.ReplaceFileCorruptionHandler
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.floatPreferencesKey
import androidx.datastore.preferences.core.intPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.core.stringSetPreferencesKey
import androidx.datastore.preferences.preferencesDataStoreFile
import com.example.service.DynamicLoadBalancer
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

private const val PREFS_NAME = "silica_cluster_engine_prefs"
private const val DEFAULT_CLUSTER_SECRET = "clusterd-default-hmac-key"
private val prefsDataStoreLock = Any()
private val prefsDataStoresByPath = ConcurrentHashMap<String, DataStore<Preferences>>()

/**
 * Write mutexes keyed by DataStore file path. Serialization is only needed per
 * file (the concurrent-rename race domain); a single global mutex would couple
 * unrelated DataStores — under Robolectric a coroutine leaked by one test (suspended
 * inside `edit` with its resumption queued on the paused main looper) would block
 * every later test's `updateConfig` forever.
 */
private val prefsWriteMutexesByPath = ConcurrentHashMap<String, Mutex>()

/** Canonical path key identifying this app's engine-prefs DataStore file. */
private fun silicaPrefsDataStoreKey(context: Context): String {
    val appCtx = context.applicationContext ?: context
    val file = appCtx.preferencesDataStoreFile(PREFS_NAME)
    return runCatching { file.canonicalPath }.getOrDefault(file.absolutePath)
}

private fun getOrCreateSilicaPrefsDataStore(context: Context): DataStore<Preferences> {
    val key = silicaPrefsDataStoreKey(context)
    prefsDataStoresByPath[key]?.let { return it }
    return synchronized(prefsDataStoreLock) {
        prefsDataStoresByPath.getOrPut(key) {
            val appCtx = context.applicationContext ?: context
            val file = appCtx.preferencesDataStoreFile(PREFS_NAME)
            PreferenceDataStoreFactory.create(
                corruptionHandler = ReplaceFileCorruptionHandler { emptyPreferences() },
                scope = CoroutineScope(Dispatchers.IO + SupervisorJob()),
                produceFile = { file }
            )
        }
    }
}

data class SilicaEngineConfig(
    val nodeRole: String = "WORKER", // "WORKER" | "MASTER_HUB"
    val selectedModelId: String = "small-1.5b",
    val localGgufUri: String = "",
    val localGgufName: String = "",
    val threadCountOverride: Int = 0, // 0 = auto-calibrated big cores
    val safeRamPercent: Int = DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT, // bounded 25..50%
    val contextLength: Int = 4096,
    val kvCacheQuant: String = "Q8_0", // "F16" | "Q8_0" | "Q4_0"
    val usbBridgeOnly: Boolean = true,
    val masterBaseUrl: String = "http://127.0.0.1:3000",
    val clusterSecret: String = DEFAULT_CLUSTER_SECRET,
    val tensorCacheEnabled: Boolean = true,
    val tensorCacheCapMb: Int = 2048,
    val tensorCacheAutoEvictEnabled: Boolean = true,
    val tensorCacheLowFlashAutoEvictEnabled: Boolean = true,
    val tensorCacheLowFlashThresholdMb: Int = 500,
    val tensorCacheMaxAgeAutoEvictEnabled: Boolean = false,
    val tensorCacheMaxAgeHours: Int = 168,
    val pinnedCacheModelKeys: Set<String> = emptySet(),
    val temperature: Float = 0.7f,
    val systemPrompt: String = "You are a concise, helpful local AI running across a decentralized Silica Cluster.",
    val darkTheme: Boolean = true,
    val onboardingCompleted: Boolean = false,
    val webToolsEnabled: Boolean = false,
    /** Dev-only runtime override for the new UI shell; ignored in release builds. */
    val newUiOverride: Boolean = false
)

class SilicaPreferencesRepository(
    private val context: Context,
    private val secretProtector: SecretProtector = AndroidKeystoreSecretProtector(),
) {

    private fun decryptStoredSecret(raw: String?): String {
        if (raw.isNullOrEmpty()) return DEFAULT_CLUSTER_SECRET
        val plain = runCatching { secretProtector.unprotect(raw) }.getOrDefault("")
        return plain.ifEmpty { DEFAULT_CLUSTER_SECRET }
    }

    private fun encryptSecret(value: String): String? =
        if (value.isEmpty()) "" else runCatching { secretProtector.protect(value) }.getOrNull()

    private object Keys {
        val NODE_ROLE = stringPreferencesKey("node_role")
        val SELECTED_MODEL_ID = stringPreferencesKey("selected_model_id")
        val LOCAL_GGUF_URI = stringPreferencesKey("local_gguf_uri")
        val LOCAL_GGUF_NAME = stringPreferencesKey("local_gguf_name")
        val THREAD_OVERRIDE = intPreferencesKey("thread_count_override")
        val SAFE_RAM_PERCENT = intPreferencesKey("safe_ram_percent")
        val CONTEXT_LENGTH = intPreferencesKey("context_length")
        val KV_CACHE_QUANT = stringPreferencesKey("kv_cache_quant")
        val USB_BRIDGE_ONLY = booleanPreferencesKey("usb_bridge_only")
        val MASTER_BASE_URL = stringPreferencesKey("master_base_url")
        val CLUSTER_SECRET = stringPreferencesKey("cluster_secret")
        val TENSOR_CACHE_ENABLED = booleanPreferencesKey("tensor_cache_enabled")
        val TENSOR_CACHE_CAP_MB = intPreferencesKey("tensor_cache_cap_mb")
        val TENSOR_CACHE_AUTO_EVICT = booleanPreferencesKey("tensor_cache_auto_evict")
        val TENSOR_CACHE_LOW_FLASH_AUTO_EVICT = booleanPreferencesKey("tensor_cache_low_flash_auto_evict")
        val TENSOR_CACHE_LOW_FLASH_THRESHOLD_MB = intPreferencesKey("tensor_cache_low_flash_threshold_mb")
        val TENSOR_CACHE_MAX_AGE_AUTO_EVICT = booleanPreferencesKey("tensor_cache_max_age_auto_evict")
        val TENSOR_CACHE_MAX_AGE_HOURS = intPreferencesKey("tensor_cache_max_age_hours")
        val PINNED_CACHE_MODELS = stringSetPreferencesKey("pinned_cache_models")
        val TEMPERATURE = floatPreferencesKey("temperature")
        val SYSTEM_PROMPT = stringPreferencesKey("system_prompt")
        val DARK_THEME = booleanPreferencesKey("dark_theme")
        val ONBOARDING_COMPLETED = booleanPreferencesKey("onboarding_completed")
        val WEB_TOOLS_ENABLED = booleanPreferencesKey("web_tools_enabled")
        val NEW_UI_OVERRIDE = booleanPreferencesKey("new_ui_override")
    }

    private val prefsStoreKey: String = silicaPrefsDataStoreKey(context)
    private val prefsDataStore: DataStore<Preferences> = getOrCreateSilicaPrefsDataStore(context)

    val configFlow: Flow<SilicaEngineConfig> = prefsDataStore.data.map { prefs ->
        SilicaEngineConfig(
            nodeRole = prefs[Keys.NODE_ROLE] ?: "WORKER",
            selectedModelId = prefs[Keys.SELECTED_MODEL_ID] ?: "small-1.5b",
            localGgufUri = prefs[Keys.LOCAL_GGUF_URI] ?: "",
            localGgufName = prefs[Keys.LOCAL_GGUF_NAME] ?: "",
            threadCountOverride = prefs[Keys.THREAD_OVERRIDE] ?: 0,
            safeRamPercent = DynamicLoadBalancer.clampSafeRamPercent(
                prefs[Keys.SAFE_RAM_PERCENT] ?: DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT
            ),
            contextLength = prefs[Keys.CONTEXT_LENGTH] ?: 4096,
            kvCacheQuant = prefs[Keys.KV_CACHE_QUANT] ?: "Q8_0",
            usbBridgeOnly = prefs[Keys.USB_BRIDGE_ONLY] ?: true,
            masterBaseUrl = prefs[Keys.MASTER_BASE_URL] ?: "http://127.0.0.1:3000",
            clusterSecret = decryptStoredSecret(prefs[Keys.CLUSTER_SECRET]),
            tensorCacheEnabled = prefs[Keys.TENSOR_CACHE_ENABLED] ?: true,
            tensorCacheCapMb = (prefs[Keys.TENSOR_CACHE_CAP_MB] ?: 2048).coerceIn(256, 8192),
            tensorCacheAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_AUTO_EVICT] ?: true,
            tensorCacheLowFlashAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_LOW_FLASH_AUTO_EVICT] ?: true,
            tensorCacheLowFlashThresholdMb = (prefs[Keys.TENSOR_CACHE_LOW_FLASH_THRESHOLD_MB] ?: 500).coerceIn(100, 4096),
            tensorCacheMaxAgeAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_MAX_AGE_AUTO_EVICT] ?: false,
            tensorCacheMaxAgeHours = (prefs[Keys.TENSOR_CACHE_MAX_AGE_HOURS] ?: 168).coerceIn(1, 2160),
            pinnedCacheModelKeys = prefs[Keys.PINNED_CACHE_MODELS] ?: emptySet(),
            temperature = (prefs[Keys.TEMPERATURE] ?: 0.7f).coerceIn(0f, 1.5f),
            systemPrompt = prefs[Keys.SYSTEM_PROMPT]
                ?: "You are a concise, helpful local AI running across a decentralized Silica Cluster.",
            darkTheme = prefs[Keys.DARK_THEME] ?: true,
            onboardingCompleted = prefs[Keys.ONBOARDING_COMPLETED] ?: false,
            webToolsEnabled = prefs[Keys.WEB_TOOLS_ENABLED] ?: false,
            newUiOverride = prefs[Keys.NEW_UI_OVERRIDE] ?: false
        )
    }

    suspend fun updateConfig(transform: (SilicaEngineConfig) -> SilicaEngineConfig) {
        prefsWriteMutexesByPath.getOrPut(prefsStoreKey) { Mutex() }.withLock {
            var attempt = 0
            while (true) {
                try {
                    prefsDataStore.edit { prefs ->
                        val currentStoredSecret = prefs[Keys.CLUSTER_SECRET]
                        val current = SilicaEngineConfig(
                            nodeRole = prefs[Keys.NODE_ROLE] ?: "WORKER",
                            selectedModelId = prefs[Keys.SELECTED_MODEL_ID] ?: "small-1.5b",
                            localGgufUri = prefs[Keys.LOCAL_GGUF_URI] ?: "",
                            localGgufName = prefs[Keys.LOCAL_GGUF_NAME] ?: "",
                            threadCountOverride = prefs[Keys.THREAD_OVERRIDE] ?: 0,
                            safeRamPercent = DynamicLoadBalancer.clampSafeRamPercent(
                                prefs[Keys.SAFE_RAM_PERCENT] ?: DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT
                            ),
                            contextLength = prefs[Keys.CONTEXT_LENGTH] ?: 4096,
                            kvCacheQuant = prefs[Keys.KV_CACHE_QUANT] ?: "Q8_0",
                            usbBridgeOnly = prefs[Keys.USB_BRIDGE_ONLY] ?: true,
                            masterBaseUrl = prefs[Keys.MASTER_BASE_URL] ?: "http://127.0.0.1:3000",
                            clusterSecret = decryptStoredSecret(currentStoredSecret),
                            tensorCacheEnabled = prefs[Keys.TENSOR_CACHE_ENABLED] ?: true,
                            tensorCacheCapMb = (prefs[Keys.TENSOR_CACHE_CAP_MB] ?: 2048).coerceIn(256, 8192),
                            tensorCacheAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_AUTO_EVICT] ?: true,
                            tensorCacheLowFlashAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_LOW_FLASH_AUTO_EVICT] ?: true,
                            tensorCacheLowFlashThresholdMb = (prefs[Keys.TENSOR_CACHE_LOW_FLASH_THRESHOLD_MB] ?: 500).coerceIn(100, 4096),
                            tensorCacheMaxAgeAutoEvictEnabled = prefs[Keys.TENSOR_CACHE_MAX_AGE_AUTO_EVICT] ?: false,
                            tensorCacheMaxAgeHours = (prefs[Keys.TENSOR_CACHE_MAX_AGE_HOURS] ?: 168).coerceIn(1, 2160),
                            pinnedCacheModelKeys = prefs[Keys.PINNED_CACHE_MODELS] ?: emptySet(),
                            temperature = (prefs[Keys.TEMPERATURE] ?: 0.7f).coerceIn(0f, 1.5f),
                            systemPrompt = prefs[Keys.SYSTEM_PROMPT]
                                ?: "You are a concise, helpful local AI running across a decentralized Silica Cluster.",
                            darkTheme = prefs[Keys.DARK_THEME] ?: true,
                            onboardingCompleted = prefs[Keys.ONBOARDING_COMPLETED] ?: false,
                            webToolsEnabled = prefs[Keys.WEB_TOOLS_ENABLED] ?: false,
                            newUiOverride = prefs[Keys.NEW_UI_OVERRIDE] ?: false
                        )
                        val next = transform(current)
                        prefs[Keys.NODE_ROLE] = next.nodeRole
                        prefs[Keys.SELECTED_MODEL_ID] = next.selectedModelId
                        prefs[Keys.LOCAL_GGUF_URI] = next.localGgufUri
                        prefs[Keys.LOCAL_GGUF_NAME] = next.localGgufName
                        prefs[Keys.THREAD_OVERRIDE] = next.threadCountOverride.coerceAtLeast(0)
                        prefs[Keys.SAFE_RAM_PERCENT] =
                            DynamicLoadBalancer.clampSafeRamPercent(next.safeRamPercent)
                        prefs[Keys.CONTEXT_LENGTH] = next.contextLength
                        prefs[Keys.KV_CACHE_QUANT] = next.kvCacheQuant
                        prefs[Keys.USB_BRIDGE_ONLY] = next.usbBridgeOnly
                        prefs[Keys.MASTER_BASE_URL] = next.masterBaseUrl.trim().trimEnd('/')
                        // Write the secret only when it changes or needs migration from
                        // legacy plaintext, so unrelated config writes never touch the
                        // Keystore and a protector failure preserves the previous value.
                        val secretNeedsWrite = next.clusterSecret != current.clusterSecret ||
                            (currentStoredSecret != null &&
                                currentStoredSecret.isNotEmpty() &&
                                !currentStoredSecret.startsWith(SecretProtector.PREFIX) &&
                                next.clusterSecret.isNotEmpty())
                        if (next.clusterSecret.isEmpty()) {
                            prefs.remove(Keys.CLUSTER_SECRET)
                        } else if (secretNeedsWrite) {
                            val protected = encryptSecret(next.clusterSecret)
                            if (protected != null) {
                                prefs[Keys.CLUSTER_SECRET] = protected
                            }
                        }
                        prefs[Keys.TENSOR_CACHE_ENABLED] = next.tensorCacheEnabled
                        prefs[Keys.TENSOR_CACHE_CAP_MB] = next.tensorCacheCapMb.coerceIn(256, 8192)
                        prefs[Keys.TENSOR_CACHE_AUTO_EVICT] = next.tensorCacheAutoEvictEnabled
                        prefs[Keys.TENSOR_CACHE_LOW_FLASH_AUTO_EVICT] = next.tensorCacheLowFlashAutoEvictEnabled
                        prefs[Keys.TENSOR_CACHE_LOW_FLASH_THRESHOLD_MB] = next.tensorCacheLowFlashThresholdMb.coerceIn(100, 4096)
                        prefs[Keys.TENSOR_CACHE_MAX_AGE_AUTO_EVICT] = next.tensorCacheMaxAgeAutoEvictEnabled
                        prefs[Keys.TENSOR_CACHE_MAX_AGE_HOURS] = next.tensorCacheMaxAgeHours.coerceIn(1, 2160)
                        prefs[Keys.PINNED_CACHE_MODELS] = next.pinnedCacheModelKeys
                        prefs[Keys.TEMPERATURE] = next.temperature.coerceIn(0f, 1.5f)
                        prefs[Keys.SYSTEM_PROMPT] = next.systemPrompt
                        prefs[Keys.DARK_THEME] = next.darkTheme
                        prefs[Keys.ONBOARDING_COMPLETED] = next.onboardingCompleted
                        prefs[Keys.WEB_TOOLS_ENABLED] = next.webToolsEnabled
                        prefs[Keys.NEW_UI_OVERRIDE] = next.newUiOverride
                    }
                    return@withLock
                } catch (ioe: IOException) {
                    if (attempt >= 4 || ioe.message?.contains("Unable to rename") != true) {
                        throw ioe
                    }
                    attempt += 1
                    delay(25L * attempt)
                }
            }
        }
    }
}
