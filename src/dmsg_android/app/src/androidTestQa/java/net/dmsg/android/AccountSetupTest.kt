package net.dmsg.android

import android.app.Activity
import android.graphics.Bitmap
import androidx.activity.compose.setContent
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import net.dmsg.android.core.ClientController
import net.dmsg.android.ui.DMsgApp
import net.dmsg.core.AccountSetupFixture
import net.dmsg.core.MobileEngine
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import java.io.File
import java.util.UUID

/** The host supplies a fresh PocketIC deployment and drops specific replies. */
class AccountSetupTest {
    @get:Rule val compose = createAndroidComposeRule<QaWorkspaceActivity>()

    @Test fun creationUsesTheSavedRegistration() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.containsKey("setupIcPort"))
        val fixture = AccountSetupFixture(
            args.getString("setupIcPort")!!.toUShort(), args.getString("setupRelayPort")!!.toUShort(),
            args.getString("setupHandle")!!, args.getString("setupRootKey")!!.chunked(2).map { it.toInt(16).toByte() }.toByteArray(),
            args.getString("setupSeed")!!.toUByte(),
        )
        val app = compose.activity.application
        val directory = File(app.cacheDir, "setup-" + UUID.randomUUID())
        lateinit var client: ClientController
        compose.runOnUiThread {
            client = ClientController(app) { _, platform ->
                MobileEngine.openAccountSetupFixture(File(directory, "home").path, File(directory, "staging").path,
                    OfflineAccountTest.FixtureHardware(platform), fixture)
            }
            client.start()
            compose.activity.setContent { DMsgApp(client, browser = {}, openLogin = {}, share = { _, _ -> }) }
        }
        try {
            compose.waitUntil(45_000) { client.state.value.session?.state == "no_account" && !client.state.value.busy }
            val originalDevice = client.state.value.session!!.deviceId
            fun label(id: Int) = compose.activity.getString(id)
            compose.onNodeWithText(label(R.string.join_create)).performScrollTo().performClick()
            if (args.getString("persistentOutage") == "true") {
                compose.waitUntil(90_000) { client.state.value.session?.setupPending == true && !client.state.value.busy }
                assertEquals("no_account", client.state.value.session!!.state)
                compose.onNodeWithText(label(R.string.access_setup_unconfirmed)).assertIsDisplayed()
                compose.onNodeWithText(label(R.string.access_existing_account)).assertDoesNotExist()
                compose.onNodeWithText(label(R.string.join_create)).assertDoesNotExist()
                captureAccountSetup(compose.activity, "interrupted")
                compose.onNodeWithText(label(R.string.text_continue_fd19155)).performScrollTo().performClick()
            }
            compose.waitUntil(90_000) { client.state.value.unlocked && !client.state.value.busy }
            val done = client.state.value.session!!
            assertEquals(originalDevice, done.deviceId)
            assertFalse(done.setupPending)
            val details = runBlocking { checkNotNull(client.scopedHandle()).use { JSONObject(it.devices().json) } }
            assertEquals(1, details.getLong("root_generation"))
            assertEquals(1, details.getJSONArray("devices").length())
        } finally {
            compose.runOnUiThread { compose.activity.setContent {} }
            runBlocking { withContext(Dispatchers.Main) { client.shutdown() } }
            directory.deleteRecursively()
        }
    }
}

internal fun captureAccountSetup(activity: Activity, name: String) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    instrumentation.waitForIdleSync()
    val image = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
    val file = File(activity.getExternalFilesDir(null), "account-setup-$name.png")
    file.outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
    image.recycle()
}
