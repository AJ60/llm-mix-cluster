package com.example.ui.silica

import android.app.Application
import android.os.Looper
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import com.example.data.ClusterLabDatabase
import com.example.data.SilicaPreferencesRepository
import com.example.data.SilicaRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/**
 * The command-screen RAM slider is clamped by [SilicaViewModel.setSafeRamPercent]
 * before it reaches the repository, so an out-of-band slider value can never widen
 * the physical-RAM ceiling past 25..50.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaViewModelRamClampTest {

    private lateinit var database: ClusterLabDatabase
    private lateinit var repository: SilicaRepository
    private lateinit var viewModel: SilicaViewModel

    @Before
    fun setUp() {
        val app = ApplicationProvider.getApplicationContext<Application>()
        database = Room.inMemoryDatabaseBuilder(app, ClusterLabDatabase::class.java)
            .allowMainThreadQueries()
            .build()
        repository = SilicaRepository(
            database.silicaChatDao(),
            database.savedPeerDao(),
            SilicaPreferencesRepository(app)
        )
        viewModel = SilicaViewModel(app, repository)
    }

    @After
    fun tearDown() {
        database.close()
    }

    @Test
    fun `setSafeRamPercent clamps the slider value to 25 to 50 before persisting`() {
        viewModel.setSafeRamPercent(90)
        awaitPersistedPercent(50)

        viewModel.setSafeRamPercent(10)
        awaitPersistedPercent(25)

        viewModel.setSafeRamPercent(40)
        awaitPersistedPercent(40)
    }

    private fun awaitPersistedPercent(expected: Int) {
        val deadline = System.currentTimeMillis() + 5_000L
        while (System.currentTimeMillis() < deadline) {
            shadowOf(Looper.getMainLooper()).idle()
            if (persistedPercent() == expected) return
            Thread.sleep(25L)
        }
        assertEquals(expected, persistedPercent())
    }

    private fun persistedPercent(): Int =
        runBlocking(Dispatchers.IO) { repository.engineConfig.first().safeRamPercent }
}
