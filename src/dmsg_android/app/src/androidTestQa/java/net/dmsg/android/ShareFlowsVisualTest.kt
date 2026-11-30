package net.dmsg.android

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.core.content.FileProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.ReadState
import net.dmsg.android.core.Route
import net.dmsg.android.core.decode
import net.dmsg.android.core.parseFiles
import net.dmsg.android.core.parseNearbyStatus
import net.dmsg.android.platform.AndroidSecurity
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.IncomingShare
import net.dmsg.android.platform.PresencePrompts
import net.dmsg.android.platform.PrivateFiles
import net.dmsg.android.platform.str
import net.dmsg.core.MobileEngine
import org.junit.After
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.UUID

/** Verifies unified File Detail sharing section and Vault Snapshot Composer (Link/Channel/Nearby). */
@RunWith(AndroidJUnit4::class)
class ShareFlowsVisualTest {
    @get:Rule val compose = createAndroidComposeRule<QaWorkspaceActivity>()

    @After fun restore() {
        compose.activityRule.scenario.onActivity { activity ->
            AppLanguage.choose(activity, "en")
            activity.qaClient.systemAppearance()
        }
    }

    private fun seedFile(name: String): String {
        val client = compose.activity.qaClient
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(app.cacheDir, "dmsg-shared/share-qa-${UUID.randomUUID()}").apply { mkdirs() }
        val file = File(dir, name)
        val bitmap = Bitmap.createBitmap(320, 240, Bitmap.Config.ARGB_8888)
        Canvas(bitmap).drawColor(Color.rgb(20, 92, 69))
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        bitmap.recycle()
        val uri = FileProvider.getUriForFile(app, app.packageName + ".files", file)
        compose.runOnIdle {
            client.navigation.open("files")
            assertTrue(client.transfers.beginImport("root"))
            client.transfers.importResult(uri)
        }
        compose.waitUntil(20_000) {
            client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } &&
                client.library.listing.value()?.files?.any { it.name == name } == true
        }
        dir.deleteRecursively()
        return client.library.listing.value()!!.files.first { it.name == name }.id
    }

    private fun switchLanguage(tag: String) {
        val previous = compose.activity
        val recreates = previous.resources.configuration.locales[0].toLanguageTag() != tag
        compose.activityRule.scenario.onActivity { AppLanguage.choose(it, tag) }
        compose.waitUntil(15_000) {
            (!recreates || compose.activity !== previous) &&
                AppLanguage.selected() == tag &&
                compose.activity.resources.configuration.locales[0].toLanguageTag() == tag &&
                compose.activity.hasWindowFocus()
        }
        compose.waitUntil(20_000) { compose.activity.qaClient.state.value.unlocked }
    }

    private fun verifyAndCapture(prefix: String, captureDark: Boolean) {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.state.value.unlocked }
        val fileId = seedFile("01-design-mockup-$prefix.png")
        compose.runOnIdle {
            client.dark(false)
            client.navigation.push(Route("files", id = fileId))
        }
        compose.waitUntil(10_000) { client.library.detail.value()?.file?.id == fileId }
        compose.onNodeWithText(str(R.string.share_section)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(str(R.string.nearby_share)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(str(R.string.text_share_by_link_05aafef)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(str(R.string.share_to_another_app)).performScrollTo().assertIsDisplayed()
        capture("share-file-$prefix-light")
        if (captureDark) {
            compose.runOnIdle { client.dark(true) }
            capture("share-file-$prefix-dark")
            compose.runOnIdle { client.dark(false) }
        }

        // Vault Detail -> single Share secret snapshot menu item -> switch Destination to Share nearby
        compose.runOnIdle { client.navigation.open("vault") }
        compose.waitUntil(10_000) { client.vault.listing.value()?.items?.any { it.title == "Studio account" } == true }
        compose.onNodeWithText("Studio account").performClick()
        compose.waitUntil(15_000) {
            client.navigation.state.value.current.let { it.page == "vault" && !it.id.isNullOrEmpty() } &&
                client.vault.detail.state.value is ReadState.Ready &&
                compose.onAllNodesWithContentDescription(str(R.string.more)).fetchSemanticsNodes().size == 1
        }
        compose.onNodeWithContentDescription(str(R.string.more)).performClick()
        compose.onNodeWithText(str(R.string.nearby_share)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.text_share_secret_snapshot_d4484d8)).performClick()
        compose.waitUntil(10_000) { client.secretSharing.draft.value != null }
        compose.onNodeWithText(str(R.string.text_share_link_b335ffa)).performClick()
        compose.onNodeWithText(str(R.string.nearby_share)).performClick()
        compose.waitUntil(5_000) { client.secretSharing.draft.value?.nearby == true }
        compose.onNodeWithText(str(R.string.text_create_link_2ae3b5b)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.nearby_scan_qr)).performScrollTo().assertIsDisplayed()
        capture("share-vault-nearby-$prefix-light")
        if (captureDark) {
            compose.runOnIdle { client.dark(true) }
            capture("share-vault-nearby-$prefix-dark")
            compose.runOnIdle { client.dark(false) }
        }
        compose.runOnIdle {
            client.secretSharing.discardDraft()
            client.navigation.back()
            client.navigation.back()
        }
    }

    @Test fun unifiedShareFlowsAcrossLanguagesThemesAndRtl() {
        verifyAndCapture("en", captureDark = true)
        switchLanguage("zh-Hans")
        verifyAndCapture("zh", captureDark = true)
        switchLanguage("ar")
        assertEquals(android.view.View.LAYOUT_DIRECTION_RTL, compose.activity.resources.configuration.layoutDirection)
        verifyAndCapture("ar", captureDark = false)
    }

    @Test fun unifiedShareFlowsAtLargeFontScale() {
        val previousScale = shell("settings get system font_scale").trim()
        try {
            shell("settings put system font_scale 2.0")
            compose.waitUntil(15_000) { compose.activity.resources.configuration.fontScale >= 1.99f && compose.activity.hasWindowFocus() }
            verifyAndCapture("200pct", captureDark = false)
        } finally {
            shell(if (previousScale == "null") "settings delete system font_scale" else "settings put system font_scale $previousScale")
        }
    }

    @Test fun stagedShareActionsFitChineseAndLargeRightToLeftText() {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.state.value.unlocked }
        val authority = InstrumentationRegistry.getInstrumentation().context.packageName + ".incoming-fixture"
        val intent = android.content.Intent(android.content.Intent.ACTION_SEND_MULTIPLE).apply {
            type = "image/png"
            putParcelableArrayListExtra(android.content.Intent.EXTRA_STREAM, arrayListOf(
                android.net.Uri.parse("content://$authority/First.png"), android.net.Uri.parse("content://$authority/Second.png")))
        }
        val scale = shell("settings get system font_scale").trim()
        assertEquals(2, net.dmsg.android.core.incomingPayload(intent)?.uris?.size)
        compose.runOnIdle { assertTrue(client.incoming.receive(intent)) }
        compose.waitUntil(10_000) { !client.incoming.intake.value.working }
        val intake = client.incoming.intake.value
        assertNull("Batch intake: $intake", intake.error)
        compose.waitUntil(10_000) { client.incoming.entries.value() != null }
        val entries = client.incoming.entries.value()!!.filter { it.batch == intake.batch }
        assertEquals(setOf("First.png", "Second.png"), entries.map { it.name }.toSet())
        try {
            for (lang in listOf("zh-Hans", "ar")) {
                switchLanguage(lang)
                if (lang == "ar") {
                    shell("settings put system font_scale 2.0")
                    compose.waitUntil(15_000) { compose.activity.resources.configuration.fontScale >= 1.99f && compose.activity.hasWindowFocus() }
                    assertEquals(android.view.View.LAYOUT_DIRECTION_RTL, compose.activity.resources.configuration.layoutDirection)
                }
                val share = str(R.string.nearby_share)
                compose.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(share))
                compose.onNodeWithText(share).assertIsDisplayed()
                capture("incoming-nearby-" + lang)
                compose.runOnIdle { client.dark(true) }
                capture("incoming-nearby-" + lang + "-dark")
                compose.runOnIdle { client.dark(false) }
            }
            shell(if (scale == "null") "settings delete system font_scale" else "settings put system font_scale " + scale)
            switchLanguage("zh-Hans")
            compose.onNodeWithText(str(R.string.nearby_share)).performScrollTo().performClick()
            compose.waitUntil(5_000) { client.nearby.selectedFiles.value.map { it.id } == entries.map { it.id } }
            sendToTestReceiver(client, entries)
            val next = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
                type = "image/png"
                putExtra(android.content.Intent.EXTRA_STREAM, android.net.Uri.parse("content://$authority/Third.png"))
            }
            compose.runOnIdle { assertTrue(client.incoming.receive(next)) }
            compose.waitUntil(10_000) { client.incoming.entries.value()?.singleOrNull()?.name == "Third.png" }
            assertNotEquals(entries.first().batch, client.incoming.entries.value()!!.single().batch)
            compose.onNodeWithText("Third.png").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("First.png").assertDoesNotExist()
            compose.onNodeWithText("Second.png").assertDoesNotExist()
            capture("incoming-next-zh-Hans")
        } finally {
            shell(if (scale == "null") "settings delete system font_scale" else "settings put system font_scale " + scale)
            compose.runOnIdle { client.incoming.discard(client.incoming.entries.value().orEmpty()) }
            compose.waitUntil(10_000) { client.incoming.entries.state.value is ReadState.Empty }
        }
    }

    private fun sendToTestReceiver(client: ClientController, files: List<IncomingShare>) {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(app.cacheDir, "batch-receiver-" + UUID.randomUUID())
        val staging = File(directory, "staging").apply { mkdirs() }
        val platform = OfflineAccountTest.FixtureHardware(AndroidSecurity(app, PrivateFiles(app), PresencePrompts()))
        val receiver = runBlocking { MobileEngine.openUiFixture(File(directory, "home").path, staging.path, platform) }
        try {
            val receive = checkNotNull(parseNearbyStatus(runBlocking { receiver.nearbyReceiveStart("Test receiver", false) }.decode()).receive)
            compose.runOnIdle { client.nearby.sendFiles(receive.offer, null, client.nearby.selectedFiles.value, false) }
            fun peers() = parseNearbyStatus(receiver.nearbyStatus().decode()).receive?.pendingPeers.orEmpty()
            compose.waitUntil(15_000) { peers().isNotEmpty() || client.nearby.status.value?.send?.state == "failed" }
            val peer = peers().single()
            assertEquals(files.map { it.name }, peer.files.map { it.name })
            receiver.nearbyReceiveAccept(peer.peerId, "root", listOf(peer.files.last().index), false)
            compose.waitUntil(15_000) { client.nearby.status.value?.send?.state == "done" && client.incoming.entries.state.value is ReadState.Empty }
            val received = parseFiles(runBlocking { receiver.files("root") }.json).second.single()
            assertEquals(files.last().name, received.name)
            assertEquals(files.last().digest, received.sha256)
        } finally {
            runBlocking { receiver.shutdown() }
            receiver.close()
            directory.deleteRecursively()
        }
    }

    private fun capture(name: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        compose.waitForIdle()
        instrumentation.waitForIdleSync()
        Thread.sleep(300)
        val bitmap = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
        val app = instrumentation.targetContext
        val file = File(app.getExternalFilesDir(null), "$name.png")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        bitmap.recycle()
        shell("mkdir -p /sdcard/Download/dmsg-share-qa")
        shell("cp ${file.absolutePath} /sdcard/Download/dmsg-share-qa/$name.png")
    }

    private fun shell(command: String): String = android.os.ParcelFileDescriptor.AutoCloseInputStream(
        InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(command)
    ).use { it.readBytes().toString(Charsets.UTF_8) }
}
