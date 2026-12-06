package net.dmsg.android

import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.*
import net.dmsg.android.core.*
import net.dmsg.core.MobileEngine
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.UUID

@RunWith(AndroidJUnit4::class)
class ReminderVisibilityTest {
    @get:Rule val compose = createComposeRule()

    @Test fun coarseRouteTracksActiveTargetAndClearsWhenLocked() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        lateinit var native: MobileEngine
        lateinit var directory: File
        lateinit var client: ClientController
        compose.runOnUiThread {
            client = ClientController(app) { paths, platform ->
                directory = File(paths.workspace, "ui-fixtures/" + UUID.randomUUID())
                MobileEngine.openUiFixture(directory.path, paths.staging.path, platform).also { native = it }
            }
            client.start()
        }
        val channelId = "ab".repeat(32)
        try {
            compose.waitUntil(15_000) { client.state.value.unlocked }
            runBlocking { native.seedUiReminders() }
            compose.runOnIdle { client.navigation.push(Route("messages", id = channelId)) }
            assertEquals(NoticeTarget("channel", channelId), client.notifications.activeTarget())
            compose.runOnIdle { client.navigation.messageScope("email", "inbox") }
            assertEquals(NoticeTarget("email", null), client.notifications.activeTarget())
            compose.runOnIdle { client.lock(false) }
            compose.waitUntil(10_000) { !client.state.value.unlocked }
            assertNull(client.notifications.activeTarget())
        } finally {
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
            directory.deleteRecursively()
        }
    }
}
