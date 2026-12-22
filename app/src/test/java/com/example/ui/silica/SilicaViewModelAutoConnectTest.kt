package com.example.ui.silica

import android.app.Application
import android.content.Context
import android.os.Looper
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import com.example.data.ClusterLabDatabase
import com.example.data.SilicaPreferencesRepository
import com.example.data.SilicaRepository
import com.example.data.TestSecretProtector
import com.example.service.RpcService
import com.example.service.connect.MasterLinkKind
import com.example.service.connect.MasterSession
import com.example.service.connect.MasterSessionStore
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** Auto-connect-on-open uses the remembered session only; fresh installs stay on onboarding. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaViewModelAutoConnectTest {

    private lateinit var app: Application
    private lateinit var database: ClusterLabDatabase
    private lateinit var viewModel: SilicaViewModel

    @Before
    fun setUp() {
        app = ApplicationProvider.getApplicationContext()
        app.getSharedPreferences(MasterSessionStore.PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .clear()
            .commit()
        database = Room.inMemoryDatabaseBuilder(app, ClusterLabDatabase::class.java)
            .allowMainThreadQueries()
            .build()
        val repository = SilicaRepository(
            database.silicaChatDao(),
            database.savedPeerDao(),
            SilicaPreferencesRepository(app, TestSecretProtector())
        )
        viewModel = SilicaViewModel(app, repository)
    }

    @After
    fun tearDown() {
        viewModel.clearForTest()
        // Process queued cancellation resumptions: coroutines suspended inside
        // DataStore edits resume on the (paused) main looper; idling it lets them
        // unwind and release their write mutex before the next test in this JVM.
        repeat(4) { shadowOf(Looper.getMainLooper()).idle() }
        database.close()
    }

    @Test
    fun `fresh install open does not start a connect service`() {
        viewModel.onUiVisible()
        assertNull(shadowOf(app).nextStartedService)
    }

    @Test
    fun `remembered master connects automatically on open without user initiation`() {
        MasterSessionStore(app, TestSecretProtector()).saveSession(
            MasterSession(masterHostPort = "192.168.1.20:3000", linkKind = MasterLinkKind.LAN)
        )
        viewModel.onUiVisible()

        val started = shadowOf(app).nextStartedService
        assertNotNull(started)
        assertEquals(RpcService.ACTION_CONNECT, started.action)
        assertEquals(false, started.getBooleanExtra(RpcService.EXTRA_USER_INITIATED, true))
    }

    @Test
    fun `disabled auto connect preference suppresses open connect`() {
        val store = MasterSessionStore(app, TestSecretProtector())
        store.saveSession(
            MasterSession(masterHostPort = "192.168.1.20:3000", linkKind = MasterLinkKind.LAN)
        )
        store.setAutoConnectOnOpen(false)
        viewModel.onUiVisible()

        assertNull(shadowOf(app).nextStartedService)
    }

    @Test
    fun `telemetry endpoint sync does not overwrite the stored cluster secret`() = runBlocking {
        val storedSecret = "lan-secret-preserved-2026-test"
        val prefs = SilicaPreferencesRepository(app, TestSecretProtector())
        prefs.updateConfig { it.copy(clusterSecret = storedSecret) }
        MasterSessionStore(app, TestSecretProtector()).saveSession(
            MasterSession(
                masterHostPort = "192.168.1.20:3000",
                linkKind = MasterLinkKind.LAN,
                apiToken = "tok-lan",
            )
        )
        // A freshly created service mirrors paired_master into telemetry before the
        // coordinator resolves the master; its in-memory secret starts at the default.
        Robolectric.buildService(RpcService::class.java).create().get()
        viewModel.clearForTest()
        viewModel = SilicaViewModel(
            app,
            SilicaRepository(
                database.silicaChatDao(),
                database.savedPeerDao(),
                SilicaPreferencesRepository(app, TestSecretProtector())
            )
        )

        // The endpoint sync runs in a viewModelScope collector on Dispatchers.Main, which
        // Robolectric's PAUSED looper mode only executes when the main looper is idled.
        // Idle it each poll iteration so the collector (and its DataStore IO + main-looper
        // resumption chain) makes deterministic progress; without this the write starves
        // and the wait times out under full-suite machine load. The 10s budget is ample
        // once the looper is driven (3s was flaky even before this fix).
        withTimeout(10_000) {
            while (prefs.configFlow.first().masterBaseUrl != "http://192.168.1.20:3000") {
                shadowOf(Looper.getMainLooper()).idle()
                delay(20)
            }
        }
        // Let any trailing resumption (the secret-preserving write) land before asserting.
        repeat(4) {
            shadowOf(Looper.getMainLooper()).idle()
            delay(20)
        }
        assertEquals(storedSecret, prefs.configFlow.first().clusterSecret)
    }
}
