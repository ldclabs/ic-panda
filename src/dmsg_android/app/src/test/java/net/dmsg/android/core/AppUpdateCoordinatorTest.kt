package net.dmsg.android.core

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import net.dmsg.core.AppUpdateInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AppUpdateCoordinatorTest {
    @Test fun automaticCheckThrottlesAndRespectsDismissedOptionalVersion() = runBlocking {
        var now = 1_700_000_000_000L
        var fetches = 0
        var persisted = 0
        val responses = ArrayDeque(listOf(
            AppUpdateInfo("available", "1.1.0", "1.2.0", null, AppUpdateCoordinator.PLAY_STORE_URL),
            AppUpdateInfo("available", "1.1.0", "1.2.0", null, AppUpdateCoordinator.PLAY_STORE_URL),
            AppUpdateInfo("available", "1.1.0", "1.3.0", null, AppUpdateCoordinator.PLAY_STORE_URL),
        ))
        val updates = AppUpdateCoordinator(
            scope = this,
            hasGms = true,
            automaticEnabled = true,
            currentVersion = "1.1.0",
            currentBuild = 13uL,
            persist = { persisted += 1 },
            nowMs = { now },
            ioDispatcher = Dispatchers.Unconfined,
            fetch = { platform, _, _ ->
                assertEquals("android_gms", platform)
                fetches += 1
                responses.removeFirst()
            },
        )

        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(1, fetches)
        assertEquals(1, persisted)
        assertEquals(AppUpdateKind.Available, updates.state.value.kind)
        assertEquals("1.2.0", updates.state.value.prompt?.version)

        updates.dismissPrompt()
        assertNull(updates.state.value.prompt)
        assertEquals(2, persisted)
        assertEquals("1.2.0", updates.snapshotPreferences().dismissedVersion)

        // Still inside the 12-hour throttle window.
        now += AppUpdateCoordinator.AUTOMATIC_CHECK_INTERVAL_MS - 1L
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(1, fetches)

        // After the throttle window, the same dismissed version does not re-prompt.
        now += 1L
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(2, fetches)
        assertNull(updates.state.value.prompt)

        // A newer release prompts again.
        now += AppUpdateCoordinator.AUTOMATIC_CHECK_INTERVAL_MS
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(3, fetches)
        assertEquals("1.3.0", updates.state.value.prompt?.version)
    }

    @Test fun requiredUpdateIgnoresDismissedOptionalAndValidatesStoreUrls() = runBlocking {
        val updates = AppUpdateCoordinator(
            scope = this,
            hasGms = true,
            automaticEnabled = true,
            currentVersion = "1.0.0",
            currentBuild = 9uL,
            persist = {},
            nowMs = { 1_700_000_000_000L },
            ioDispatcher = Dispatchers.Unconfined,
            fetch = { _, _, _ ->
                AppUpdateInfo("required", "1.0.0", "1.2.0", "1.1.0", "https://evil.example/apk")
            },
        )
        updates.restore(lastCheckAtMs = null, dismissedVersion = "1.2.0")
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)

        assertTrue(updates.state.value.required)
        assertEquals("1.2.0", updates.state.value.prompt?.version)
        assertEquals(true, updates.state.value.prompt?.required)
        assertEquals(AppUpdateCoordinator.PLAY_STORE_URL, updates.state.value.storeUrl)

        updates.acknowledgeOpenStore()
        assertNull(updates.state.value.prompt)

        assertEquals(AppUpdateCoordinator.PLAY_STORE_URL, AppUpdateCoordinator.validatedStoreUrl("https://github.com/ldclabs/ic-panda/releases", hasGms = true))
        assertEquals("https://github.com/ldclabs/ic-panda/releases/tag/1.2.0", AppUpdateCoordinator.validatedStoreUrl("https://github.com/ldclabs/ic-panda/releases/tag/1.2.0", hasGms = false))
        assertEquals(AppUpdateCoordinator.DIRECT_RELEASE_URL, AppUpdateCoordinator.validatedStoreUrl("https://evil.example/dmsg.apk", hasGms = false))
        assertFalse(AppUpdateCoordinator.isPlayListing("https://play.google.com/store/apps/details?id=com.other.app"))
        assertTrue(AppUpdateCoordinator.isPlayListing(AppUpdateCoordinator.PLAY_STORE_URL))
    }

    @Test fun silentAutomaticFailureAndExplicitManualFailure() = runBlocking {
        val updates = AppUpdateCoordinator(
            scope = this,
            hasGms = false,
            automaticEnabled = true,
            currentVersion = "1.1.0",
            currentBuild = 13uL,
            persist = {},
            nowMs = { 1_700_000_000_000L },
            ioDispatcher = Dispatchers.Unconfined,
            fetch = { platform, _, _ ->
                assertEquals("android_direct", platform)
                error("offline")
            },
        )
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(AppUpdateKind.Idle, updates.state.value.kind)
        assertNull(updates.state.value.prompt)

        updates.checkManually()
        awaitIdle(updates)
        assertEquals(AppUpdateKind.Failed, updates.state.value.kind)
    }

    private suspend fun awaitIdle(updates: AppUpdateCoordinator) {
        for (i in 0 until 50) {
            if (!updates.state.value.checking) return
            kotlinx.coroutines.yield()
        }
    }
}
