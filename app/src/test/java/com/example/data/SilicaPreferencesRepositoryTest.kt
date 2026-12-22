package com.example.data

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Proves the persisted engine config uses the shared physical-RAM ceiling policy:
 * the default is 45% and every stored value is clamped to 25..50.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class SilicaPreferencesRepositoryTest {

    @Test
    fun `safe ram percent defaults to 45 and clamps to 25 to 50 on write and read`() = runBlocking {
        assertEquals(45, SilicaEngineConfig().safeRamPercent)

        val repository = SilicaPreferencesRepository(
            ApplicationProvider.getApplicationContext<Context>()
        )

        repository.updateConfig { it.copy(safeRamPercent = 90) }
        assertEquals(50, repository.configFlow.first().safeRamPercent)

        repository.updateConfig { it.copy(safeRamPercent = 10) }
        assertEquals(25, repository.configFlow.first().safeRamPercent)

        repository.updateConfig { it.copy(safeRamPercent = 40) }
        assertEquals(40, repository.configFlow.first().safeRamPercent)
    }

    @Test
    fun `new ui override persists across config writes`() = runBlocking {
        val repository = SilicaPreferencesRepository(
            ApplicationProvider.getApplicationContext<Context>()
        )

        repository.updateConfig { it.copy(newUiOverride = true) }
        assertEquals(true, repository.configFlow.first().newUiOverride)

        // Unrelated config writes must not silently drop the override.
        repository.updateConfig { it.copy(temperature = 0.2f) }
        assertEquals(true, repository.configFlow.first().newUiOverride)

        repository.updateConfig { it.copy(newUiOverride = false) }
        assertEquals(false, repository.configFlow.first().newUiOverride)
    }

    @Test
    fun `cluster secret round trips through the secret protector`() = runBlocking {
        val repository = SilicaPreferencesRepository(
            ApplicationProvider.getApplicationContext<Context>(),
            TestSecretProtector(),
        )
        val secret = "unit-test-secret-123"
        repository.updateConfig { it.copy(clusterSecret = secret) }
        assertEquals(secret, repository.configFlow.first().clusterSecret)

        // Updating an unrelated field must preserve the stored secret.
        repository.updateConfig { it.copy(temperature = 0.3f) }
        assertEquals(secret, repository.configFlow.first().clusterSecret)
    }
}
