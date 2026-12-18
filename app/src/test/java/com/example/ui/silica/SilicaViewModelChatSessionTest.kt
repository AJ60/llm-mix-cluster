package com.example.ui.silica

import android.app.Application
import android.os.Looper
import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import com.example.data.ClusterLabDatabase
import com.example.data.SilicaPreferencesRepository
import com.example.data.SilicaRepository
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaViewModelChatSessionTest {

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
        viewModel.clearForTest()
        database.close()
    }

    @Test
    fun `chat session is created lazily and immediate new chat does not duplicate it`() {
        Thread.sleep(100L)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(0, sessions().size)

        viewModel.selectTab(SilicaTab.CHAT)
        viewModel.createNewChatSession()

        awaitSessionCount(1)
        Thread.sleep(150L)
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(1, sessions().size)
    }

    private fun awaitSessionCount(expected: Int) {
        val deadline = System.currentTimeMillis() + 5_000L
        while (System.currentTimeMillis() < deadline) {
            shadowOf(Looper.getMainLooper()).idle()
            if (sessions().size == expected) return
            Thread.sleep(25L)
        }
        assertEquals(expected, sessions().size)
    }

    private fun sessions() = runBlocking(Dispatchers.IO) {
        repository.getSessionsOnce()
    }
}
