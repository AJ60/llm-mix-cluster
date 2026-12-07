package com.example.service

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.service.VulkanDriverStabilityStore
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [29, 34])
class VulkanDriverStabilityStoreTest {

    @Test
    fun `markDriverUnstable persists latch keyed by device fingerprint`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        VulkanDriverStabilityStore.clearDriverUnstable(context)
        assertFalse(VulkanDriverStabilityStore.isDriverMarkedUnstable(context))

        VulkanDriverStabilityStore.markDriverUnstable(
            context = context,
            fingerprint = VulkanDriverStabilityStore.currentDeviceFingerprint(),
            reason = "VK_ERROR_DEVICE_LOST"
        )
        assertTrue(VulkanDriverStabilityStore.isDriverMarkedUnstable(context))

        // Different fingerprint does not inherit the latch.
        assertFalse(VulkanDriverStabilityStore.isDriverMarkedUnstable(context, "different-fingerprint"))
    }

    @Test
    fun `clearDriverUnstable removes the latch`() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        VulkanDriverStabilityStore.markDriverUnstable(
            context = context,
            fingerprint = VulkanDriverStabilityStore.currentDeviceFingerprint(),
            reason = "runtime-fault"
        )
        assertTrue(VulkanDriverStabilityStore.isDriverMarkedUnstable(context))
        VulkanDriverStabilityStore.clearDriverUnstable(context)
        assertFalse(VulkanDriverStabilityStore.isDriverMarkedUnstable(context))
    }
}