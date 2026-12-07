package com.example.service

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class VulkanPipelineCacheManagerTest {
    private fun tmpDir(): File = File.createTempFile("vpc", "").apply { delete(); mkdirs() }

    @Test
    fun `readMeta returns null when absent`() {
        val d = tmpDir()
        org.junit.Assert.assertNull(VulkanPipelineCacheManager.readMeta(d))
    }

    @Test
    fun `writeMeta then readMeta round trips`() {
        val d = tmpDir()
        val meta = VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 42L)
        VulkanPipelineCacheManager.writeMeta(d, meta)
        val r = VulkanPipelineCacheManager.readMeta(d)
        org.junit.Assert.assertEquals(meta, r)
    }

    @Test
    fun `isValid true on matching meta`() {
        val m = VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L)
        assertTrue(VulkanPipelineCacheManager.isValid(m, "devA", "uuid1", "1.0"))
    }

    @Test
    fun `isValid false on device mismatch`() {
        val m = VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L)
        assertFalse(VulkanPipelineCacheManager.isValid(m, "devB", "uuid1", "1.0"))
    }

    @Test
    fun `isValid false on uuid mismatch`() {
        val m = VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L)
        assertFalse(VulkanPipelineCacheManager.isValid(m, "devA", "uuid2", "1.0"))
    }

    @Test
    fun `isValid false on version mismatch`() {
        val m = VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L)
        assertFalse(VulkanPipelineCacheManager.isValid(m, "devA", "uuid1", "2.0"))
    }

    @Test
    fun `ensureValid invalidates and rewrites on mismatch`() {
        val d = tmpDir()
        VulkanPipelineCacheManager.writeMeta(d, VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L))
        val sub = VulkanPipelineCacheManager.cacheDir(d)
        sub.mkdirs()
        File(sub, "stale.bin").writeText("x")
        val hit = VulkanPipelineCacheManager.ensureValid(d, "devB", "uuid2", "2.0")
        assertFalse(hit)
        val meta = VulkanPipelineCacheManager.readMeta(d)!!
        org.junit.Assert.assertEquals("devB", meta.deviceFingerprint)
        org.junit.Assert.assertEquals("uuid2", meta.pipelineCacheUuid)
        org.junit.Assert.assertFalse(File(sub, "stale.bin").exists())
    }

    @Test
    fun `ensureValid returns true on matching meta`() {
        val d = tmpDir()
        VulkanPipelineCacheManager.writeMeta(d, VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L))
        assertTrue(VulkanPipelineCacheManager.ensureValid(d, "devA", "uuid1", "1.0"))
    }

    @Test
    fun `invalidate removes meta and subdir files`() {
        val d = tmpDir()
        VulkanPipelineCacheManager.writeMeta(d, VulkanPipelineCacheManager.CacheMeta("devA", "uuid1", "1.0", 1L))
        val sub = VulkanPipelineCacheManager.cacheDir(d)
        sub.mkdirs()
        File(sub, "a.bin").writeText("x")
        VulkanPipelineCacheManager.invalidate(d)
        org.junit.Assert.assertFalse(VulkanPipelineCacheManager.metaFile(d).exists())
        org.junit.Assert.assertFalse(File(sub, "a.bin").exists())
    }
}