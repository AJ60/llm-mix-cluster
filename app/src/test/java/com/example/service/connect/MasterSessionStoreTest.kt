package com.example.service.connect

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.data.TestSecretProtector
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MasterSessionStoreTest {
    private lateinit var context: Context
    private lateinit var store: MasterSessionStore
    private var now = FIXED_NOW

    @Before
    fun setUp() {
        now = FIXED_NOW
        context = ApplicationProvider.getApplicationContext()
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .clear()
            .commit()
        store = MasterSessionStore(context, TestSecretProtector()) { now }
    }

    @Test
    fun `legacy prefs hydrate as a LAN session with token and inferred link kind`() {
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString("paired_master", "192.168.1.50:3000")
            .putString("paired_api_token", "legacy-token")
            .putBoolean("usb_loopback_only", false)
            .commit()

        val session = store.loadSession()

        assertEquals("192.168.1.50:3000", session?.masterHostPort)
        assertEquals(MasterLinkKind.LAN, session?.linkKind)
        assertEquals("legacy-token", session?.apiToken)
    }

    @Test
    fun `legacy loopback prefs hydrate as USB_LOOPBACK`() {
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString("paired_master", "127.0.0.1:3000")
            .putString("paired_api_token", "")
            .commit()

        val session = store.loadSession()

        assertEquals(MasterLinkKind.USB_LOOPBACK, session?.linkKind)
        assertNull(session?.apiToken)
        assertTrue(session!!.isUsbLoopback)
    }

    @Test
    fun `no paired master yields null session and ignores stale link kind`() {
        context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(MasterSessionStore.KEY_LINK_KIND, MasterLinkKind.LAN.name)
            .putString(MasterSessionStore.KEY_PAIRED_API_TOKEN, "orphan-token")
            .commit()

        assertNull(store.loadSession())
    }

    @Test
    fun `saveSession writes legacy and additive keys and round trips`() {
        store.saveSession(
            MasterSession(
                masterHostPort = " 192.168.1.9:3000 ",
                linkKind = MasterLinkKind.LAN,
                apiToken = "  tok-123 ",
                workerControlToken = "  sil_wctl_123 ",
            )
        )

        val prefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        assertEquals("192.168.1.9:3000", prefs.getString("paired_master", null))
        assertEquals("test:tok-123", prefs.getString("paired_api_token", null))
        assertEquals("test:sil_wctl_123", prefs.getString("paired_worker_control_token", null))
        assertFalse(prefs.getString("paired_api_token", null) == "tok-123")
        assertFalse(prefs.getString("paired_worker_control_token", null) == "sil_wctl_123")
        assertFalse(prefs.getBoolean("usb_loopback_only", true))
        assertEquals("LAN", prefs.getString("master_link_kind", null))
        assertEquals(FIXED_NOW, prefs.getLong("master_paired_at_ms", 0L))

        val session = store.loadSession()
        assertEquals("192.168.1.9:3000", session?.masterHostPort)
        assertEquals(MasterLinkKind.LAN, session?.linkKind)
        assertEquals("tok-123", session?.apiToken)
        assertEquals("sil_wctl_123", session?.workerControlToken)
        assertEquals(FIXED_NOW, session?.pairedAtEpochMs)
        assertEquals(0L, session?.lastVerifiedEpochMs)
    }

    @Test
    fun `saveSession normalizes blank token and marks loopback bind policy`() {
        store.saveSession(
            MasterSession(
                masterHostPort = "127.0.0.1:3000",
                linkKind = MasterLinkKind.USB_LOOPBACK,
                apiToken = "   ",
            )
        )

        val prefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        assertTrue(prefs.getBoolean("usb_loopback_only", false))
        assertNull(store.loadSession()?.apiToken)
    }

    @Test
    fun `re-saving the same master preserves pairedAt while marking verified updates it`() {
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.20:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok",
            )
        )
        now = FIXED_NOW + 60_000L
        store.markVerified(atEpochMs = now + 5_000L)
        // Re-save with only the token rotated; pairing timestamp must not jump.
        now = FIXED_NOW + 120_000L
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.20:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok-rotated",
            )
        )

        val session = store.loadSession()
        assertEquals(FIXED_NOW, session?.pairedAtEpochMs)
        assertEquals(FIXED_NOW + 65_000L, session?.lastVerifiedEpochMs)
        assertEquals("tok-rotated", session?.apiToken)
    }

    @Test
    fun `markVerified is a no-op without a stored session`() {
        store.markVerified(atEpochMs = FIXED_NOW + 1_000L)
        assertNull(store.loadSession())
        val prefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        assertEquals(0L, prefs.getLong("master_last_verified_ms", 0L))
    }

    @Test
    fun `clearSession removes pairing keys but preserves LMK and preference keys`() {
        val prefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit()
            .putLong("oom_latch_until_ms", 9_999L)
            .putInt("lmk_safe_ram_pct", 35)
            .putInt("lmk_backoff_steps", 2)
            .putBoolean("recent_lmk_kill", true)
            .putBoolean("dual_gpu_cpu_enabled", false)
            .commit()
        store.setSharePhoneEnabled(true)
        store.setAutoConnectOnOpen(false)
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.30:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok",
                workerControlToken = "sil_wctl_clear",
            )
        )

        store.clearSession()

        assertNull(store.loadSession())
        val clearedPrefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        assertNull(clearedPrefs.getString("paired_worker_control_token", null))
        assertEquals(9_999L, prefs.getLong("oom_latch_until_ms", 0L))
        assertEquals(35, prefs.getInt("lmk_safe_ram_pct", 0))
        assertEquals(2, prefs.getInt("lmk_backoff_steps", 0))
        assertTrue(prefs.getBoolean("recent_lmk_kill", false))
        assertFalse(prefs.getBoolean("dual_gpu_cpu_enabled", true))
        assertEquals(MasterPreferences(sharePhoneEnabled = true, autoConnectOnOpen = false), store.loadPreferences())
    }

    @Test
    fun `preferences default to chat only with auto connect on`() {
        assertEquals(MasterPreferences(sharePhoneEnabled = false, autoConnectOnOpen = true), store.loadPreferences())
    }

    @Test
    fun `preferences persist independently of pairing`() {
        store.setSharePhoneEnabled(true)
        store.setAutoConnectOnOpen(false)

        assertEquals(MasterPreferences(sharePhoneEnabled = true, autoConnectOnOpen = false), store.loadPreferences())
    }

    @Test
    fun `cluster secret is usable only when non blank and not the default`() {
        assertFalse(MasterSessionStore.isUsableClusterSecret(null))
        assertFalse(MasterSessionStore.isUsableClusterSecret(""))
        assertFalse(MasterSessionStore.isUsableClusterSecret("   "))
        assertFalse(MasterSessionStore.isUsableClusterSecret("clusterd-default-hmac-key"))
        assertFalse(MasterSessionStore.isUsableClusterSecret(" clusterd-default-hmac-key "))
        assertTrue(MasterSessionStore.isUsableClusterSecret("a3f1c9d8e2b7...real-secret"))
    }

    @Test
    fun `loopback detection covers localhost and ipv6 loopback`() {
        assertTrue(MasterSessionStore.isLoopbackHostPort("127.0.0.1:3000"))
        assertTrue(MasterSessionStore.isLoopbackHostPort("localhost:3000"))
        assertTrue(MasterSessionStore.isLoopbackHostPort("[::1]:3000"))
        assertFalse(MasterSessionStore.isLoopbackHostPort("192.168.1.10:3000"))
        assertFalse(MasterSessionStore.isLoopbackHostPort("10.0.2.2:3000"))
    }

    @Test
    fun `api token is stored encrypted and round-trips through loadSession`() {
        val secretToken = "silica-test-bearer-token-xyz"
        store.saveSession(
            MasterSession(
                masterHostPort = "192.168.1.40:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = secretToken,
            )
        )
        val prefs = context.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
        val rawStored = prefs.getString(MasterSessionStore.KEY_PAIRED_API_TOKEN, null)
        assertNotNull(rawStored)
        assertTrue("raw preference must be protected (not raw plaintext)", rawStored != secretToken && rawStored!!.startsWith("test:"))
        assertEquals(secretToken, store.loadSession()?.apiToken)
    }

    @Test
    fun `rpc port validation leaves room for ggml and http control offsets`() {
        assertTrue(com.example.service.RpcControlActivity.isValidRpcPort(0))
        assertTrue(com.example.service.RpcControlActivity.isValidRpcPort(50055))
        assertTrue(com.example.service.RpcControlActivity.isValidRpcPort(63535))
        assertFalse(com.example.service.RpcControlActivity.isValidRpcPort(63536))
        assertFalse(com.example.service.RpcControlActivity.isValidRpcPort(65535))
    }

    private companion object {
        const val FIXED_NOW = 1_700_000_000_000L
    }
}
