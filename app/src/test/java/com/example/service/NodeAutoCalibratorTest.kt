package com.example.service

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Auto-calibration must recommend a cap inside the shared physical-RAM ceiling
 * (45% by default, 40% on low-RAM/legacy devices) so it never disagrees with the
 * `SILICA_SAFE_CAP_MB` spawn gate.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class NodeAutoCalibratorTest {

    @Test
    fun `auto calibration never recommends more than the shared 45 percent physical ceiling`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val mem = HardwareProbe.readProcMemInfo()
        val profile = NodeAutoCalibrator.runCalibration(context)

        val ceilingMb = mem.totalMb * DynamicLoadBalancer.SAFE_RAM_PERCENT_DEFAULT / 100L
        assertTrue(
            "recommended ${profile.recommendedSafeRamMb}MB must fit the ${ceilingMb}MB (45%) ceiling",
            profile.recommendedSafeRamMb <= ceilingMb
        )
        assertTrue(profile.recommendedSafeRamMb >= 256L)
    }

    @Test
    fun `storage read estimate is bounded and removes its temporary probe`() {
        val dir = java.nio.file.Files.createTempDirectory("storage-probe-test").toFile()
        val estimate = HardwareProbe.measureStorageReadEstimate(dir)

        assertNotNull(estimate)
        assertTrue(estimate!!.sequentialMbps > 0.0)
        assertTrue(estimate.randomMbps > 0.0)
        assertTrue(
            dir.listFiles().orEmpty().none { it.name.startsWith(".silica-storage-read-") }
        )
        dir.deleteRecursively()
    }
}
