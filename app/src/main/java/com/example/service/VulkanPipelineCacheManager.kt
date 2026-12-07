package com.example.service

import java.io.File

object VulkanPipelineCacheManager {
    const val META_FILE = "vulkan_pipeline_cache.meta"
    const val CACHE_SUBDIR = "vulkan_pipeline_cache"

    data class CacheMeta(
        val deviceFingerprint: String,
        val pipelineCacheUuid: String,
        val appVersion: String,
        val timestampMs: Long
    )

    fun metaFile(cacheDir: File): File = File(cacheDir, META_FILE)

    fun cacheDir(cacheDir: File): File = File(cacheDir, CACHE_SUBDIR)

    fun readMeta(cacheDir: File): CacheMeta? {
        val f = metaFile(cacheDir)
        if (!f.exists()) return null
        return try {
            val lines = f.readLines()
            val map = linkedMapOf<String, String>()
            for (l in lines) {
                val idx = l.indexOf('=')
                if (idx <= 0) continue
                map[l.substring(0, idx).trim()] = l.substring(idx + 1).trim()
            }
            CacheMeta(
                deviceFingerprint = map["device"] ?: return null,
                pipelineCacheUuid = map["uuid"] ?: return null,
                appVersion = map["version"] ?: return null,
                timestampMs = map["timestamp"]?.toLongOrNull() ?: 0L
            )
        } catch (_: Exception) {
            null
        }
    }

    fun writeMeta(cacheDir: File, meta: CacheMeta) {
        if (!cacheDir.exists()) cacheDir.mkdirs()
        metaFile(cacheDir).writeText(
            "device=${meta.deviceFingerprint}\n" +
                "uuid=${meta.pipelineCacheUuid}\n" +
                "version=${meta.appVersion}\n" +
                "timestamp=${meta.timestampMs}\n"
        )
    }

    fun isValid(meta: CacheMeta?, fingerprint: String, uuid: String, version: String): Boolean {
        if (meta == null) return false
        if (fingerprint.isBlank() || uuid.isBlank()) return false
        return meta.deviceFingerprint == fingerprint &&
            meta.pipelineCacheUuid == uuid &&
            meta.appVersion == version
    }

    fun invalidate(cacheDir: File) {
        try { metaFile(cacheDir).delete() } catch (_: Exception) {}
        val sub = cacheDir(cacheDir)
        if (sub.exists()) {
            sub.listFiles()?.forEach { f ->
                try { f.delete() } catch (_: Exception) {}
            }
        }
    }

    fun ensureValid(
        cacheDir: File,
        fingerprint: String,
        uuid: String,
        version: String,
        nowMs: Long = System.currentTimeMillis()
    ): Boolean {
        val meta = readMeta(cacheDir)
        return if (isValid(meta, fingerprint, uuid, version)) {
            true
        } else {
            invalidate(cacheDir)
            writeMeta(cacheDir, CacheMeta(fingerprint, uuid, version, nowMs))
            false
        }
    }
}