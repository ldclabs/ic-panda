package net.dmsg.android.core

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import net.dmsg.core.AppUpdateInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.json.JSONObject

class AppUpdateCoordinatorTest {
    @Test fun automaticCheckThrottlesAndRespectsDismissedOptionalVersion() = runBlocking {
        var now = 1_700_000_000_000L
        var fetches = 0
        var persisted = 0
        val responses = ArrayDeque(listOf(
            AppUpdateInfo("available", "1.1.0", "1.2.0", null, AppUpdateCoordinator.PLAY_STORE_URL, 14uL),
            AppUpdateInfo("available", "1.1.0", "1.2.0", null, AppUpdateCoordinator.PLAY_STORE_URL, 14uL),
            AppUpdateInfo("available", "1.1.0", "1.2.0", null, AppUpdateCoordinator.PLAY_STORE_URL, 15uL),
        ))
        fun coordinator(build: ULong = 13uL) = AppUpdateCoordinator(
            scope = this,
            hasGms = true,
            automaticEnabled = true,
            currentVersion = "1.1.0",
            currentBuild = build,
            persist = { persisted += 1 },
            nowMs = { now },
            ioDispatcher = Dispatchers.Unconfined,
            fetch = { platform, _, _ ->
                assertEquals("android_gms", platform)
                fetches += 1
                responses.removeFirst()
            },
        )

        val updates = coordinator()
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(1, fetches)
        assertEquals(1, persisted)
        assertEquals("1.2.0", updates.state.value.update?.version)
        assertEquals("1.2.0", updates.state.value.prompt?.version)

        updates.dismissPrompt()
        assertNull(updates.state.value.prompt)
        assertEquals(2, persisted)

        val saved = JSONObject(updates.snapshotPreferences().toString())
        val restarted = coordinator().apply { restore(saved) }
        assertEquals(updates.state.value.update, restarted.state.value.update)
        assertNull(restarted.state.value.prompt)
        assertNull(coordinator(build = 14uL).apply { restore(saved) }.state.value.update)

        // The restored result also keeps the throttle in effect.
        now += AppUpdateCoordinator.AUTOMATIC_CHECK_INTERVAL_MS - 1L
        restarted.checkAutomaticallyIfDue()
        awaitIdle(restarted)
        assertEquals(1, fetches)

        // After the throttle window, the same dismissed version does not re-prompt.
        now += 1L
        restarted.checkAutomaticallyIfDue()
        awaitIdle(restarted)
        assertEquals(2, fetches)
        assertNull(restarted.state.value.prompt)

        // A hotfix with the same version name and a new code prompts again.
        now += AppUpdateCoordinator.AUTOMATIC_CHECK_INTERVAL_MS
        restarted.checkAutomaticallyIfDue()
        awaitIdle(restarted)
        assertEquals(3, fetches)
        assertEquals(15uL, restarted.state.value.prompt?.versionCode)
    }

    @Test fun requiredUpdateIgnoresDismissedOptionalAndValidatesStoreUrls() = runBlocking {
        var online = true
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
                check(online)
                AppUpdateInfo("required", "1.0.0", "1.2.0", "1.1.0", "https://evil.example/apk", 14uL)
            },
        )
        updates.restore(JSONObject().put("dismissed_version_code", "14"))
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)

        assertEquals(true, updates.state.value.update?.required)
        assertEquals("1.2.0", updates.state.value.prompt?.version)
        assertEquals(true, updates.state.value.prompt?.required)
        assertEquals(AppUpdateCoordinator.PLAY_STORE_URL, updates.state.value.update?.storeUrl)

        updates.acknowledgeOpenStore()
        assertNull(updates.state.value.prompt)

        online = false
        updates.checkManually()
        awaitIdle(updates)
        assertTrue(updates.state.value.checkFailed)
        assertEquals(true, updates.state.value.update?.required)

        assertEquals(AppUpdateCoordinator.PLAY_STORE_URL, AppUpdateCoordinator.validatedStoreUrl("https://github.com/ldclabs/ic-panda/releases", hasGms = true))
        assertEquals("https://github.com/ldclabs/ic-panda/releases/tag/1.2.0", AppUpdateCoordinator.validatedStoreUrl("https://github.com/ldclabs/ic-panda/releases/tag/1.2.0", hasGms = false))
        assertEquals(AppUpdateCoordinator.DIRECT_RELEASE_URL, AppUpdateCoordinator.validatedStoreUrl("https://evil.example/dmsg.apk", hasGms = false))
        val duplicateId = AppUpdateCoordinator.PLAY_STORE_URL + "&id=com.other.app"
        assertEquals(AppUpdateCoordinator.PLAY_STORE_URL, AppUpdateCoordinator.validatedStoreUrl(duplicateId, hasGms = true))
    }

    @Test fun silentAutomaticFailureAndExplicitManualFailure() = runBlocking {
        var missing = false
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
                if (missing) AppUpdateInfo("up_to_date", "1.1.0", null, null, null, null) else error("offline")
            },
        )
        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertFalse(updates.state.value.checkFailed)
        assertNull(updates.state.value.prompt)

        updates.checkManually()
        awaitIdle(updates)
        assertTrue(updates.state.value.checkFailed)

        missing = true
        updates.checkManually()
        awaitIdle(updates)
        assertFalse(updates.state.value.upToDate)
        assertTrue(updates.state.value.checkFailed)
    }

    @Test fun fdroidManagedSuppressesAutomaticChecksAndRoutesManualUpdateToFdroid() = runBlocking {
        var fetches = 0
        val updates = AppUpdateCoordinator(
            scope = this,
            hasGms = false,
            automaticEnabled = false,
            currentVersion = "2.2.4",
            currentBuild = 27uL,
            persist = {},
            fdroidManaged = true,
            nowMs = { 1_700_000_000_000L },
            ioDispatcher = Dispatchers.Unconfined,
            fetch = { platform, _, _ ->
                assertEquals("android_direct", platform)
                fetches += 1
                AppUpdateInfo("available", "2.2.4", "2.3.0", null, AppUpdateCoordinator.DIRECT_RELEASE_URL, 28uL)
            },
        )
        assertTrue(AppUpdateCoordinator.isFdroidInstaller("org.fdroid.fdroid"))
        assertTrue(AppUpdateCoordinator.isFdroidInstaller("org.fdroid.basic"))
        assertFalse(AppUpdateCoordinator.isFdroidInstaller("com.android.vending"))
        assertFalse(AppUpdateCoordinator.isFdroidInstaller(null))

        updates.checkAutomaticallyIfDue()
        awaitIdle(updates)
        assertEquals(0, fetches)

        updates.checkManually()
        awaitIdle(updates)
        assertEquals(1, fetches)
        assertEquals(AppUpdateCoordinator.FDROID_STORE_URL, updates.state.value.update?.storeUrl)
        assertNull(updates.state.value.prompt)
        assertEquals(
            AppUpdateCoordinator.FDROID_STORE_URL,
            AppUpdateCoordinator.validatedStoreUrl("https://f-droid.org/packages/net.dmsg.android/", hasGms = false, fdroidManaged = true),
        )
        assertEquals(
            AppUpdateCoordinator.FDROID_STORE_URL,
            AppUpdateCoordinator.validatedStoreUrl(AppUpdateCoordinator.DIRECT_RELEASE_URL, hasGms = false, fdroidManaged = true),
        )
    }

    private suspend fun awaitIdle(updates: AppUpdateCoordinator) {
        for (i in 0 until 50) {
            if (!updates.state.value.checking) return
            kotlinx.coroutines.yield()
        }
    }
}
