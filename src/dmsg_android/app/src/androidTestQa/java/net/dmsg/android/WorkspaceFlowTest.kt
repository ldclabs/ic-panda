package net.dmsg.android

import net.dmsg.android.core.decode
import net.dmsg.android.core.objectValue
import net.dmsg.android.core.rows
import net.dmsg.android.core.required
import android.graphics.Bitmap
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.*
import androidx.compose.runtime.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import net.dmsg.android.core.QrRequest
import net.dmsg.android.core.QrState
import net.dmsg.android.core.QrStep
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.ReadState
import net.dmsg.android.core.Route
import net.dmsg.android.core.valueOrNull
import net.dmsg.android.platform.str
import net.dmsg.android.ui.DMsgApp
import net.dmsg.android.ui.DMsgTheme
import net.dmsg.android.ui.ParticipantIdentity
import net.dmsg.android.ui.fileSize
import net.dmsg.core.DraftState
import net.dmsg.core.MobileEngine
import net.dmsg.core.MobileException
import net.dmsg.core.VaultEdit
import net.dmsg.core.FieldEdit
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.UUID
import java.util.concurrent.atomic.AtomicReference

/** Isolated QA variant only. Reads and writes use the real offline Rust database. */
@RunWith(AndroidJUnit4::class)
class WorkspaceFlowTest {
    @get:Rule val compose = createComposeRule()
    private lateinit var client: ClientController
    private lateinit var native: MobileEngine
    private lateinit var directory: File
    private lateinit var stagingDirectory: File
    private var uptime = 0L
    private var uiVersion by mutableStateOf(0)
    private var part by mutableStateOf<(@Composable () -> Unit)?>(null)

    @Before fun open() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        // Each fixture has its own native database. Installation navigation hints and
        // preferences must be fresh too; process-restart flows exercise persistence
        // within their own test instead of leaking it into the next test account.
        val preferences = File(net.dmsg.android.platform.PrivateFiles(app).root, "preferences.json")
        if (preferences.isFile) {
            val previous = org.json.JSONObject(preferences.readText())
            val pending = listOf("pending_connect", "pending_workspace", "pending_notice", "pending_reminder")
                .filter { previous.has(it) && !previous.isNull(it) }
            if (pending.isNotEmpty()) android.util.Log.i("dMsgQA", "Discarding prior fixture navigation keys: " + pending.joinToString())
            check(preferences.delete())
        }
        compose.runOnUiThread {
            uptime = android.os.SystemClock.elapsedRealtime()
            client = ClientController(app, uptime = { uptime }) { paths, platform ->
                directory = File(paths.workspace, "ui-fixtures/" + UUID.randomUUID())
                stagingDirectory = paths.staging
                val core = MobileEngine.openUiFixture(directory.absolutePath, paths.staging.absolutePath, platform).also { native = it }
                val item = core.vaultPage("", null, false, 0u, 100u).items.first { it.title == "Studio account" }
                val detail = core.vaultItem(item.id, null).item
                core.saveItem(item.id, item.revision, VaultEdit(detail.title, detail.kind, detail.notes, detail.favorite, detail.tags,
                    detail.fields.map { FieldEdit(it.id, it.kind, it.label, it.section, if (it.id == "password") "Sample-only password" else it.value) }, detail.files))
                core
            }
            client.start()
        }
        compose.setContent { key(uiVersion) {
            val only = part
            if (only != null) only() else DMsgApp(client, browser = { error("Unexpected external navigation") }, openLogin = { error("Unexpected login") }, share = { _, _ -> error("Unexpected external share") })
        } }
        compose.waitUntil(20_000) { client.state.value.unlocked }
        compose.runOnIdle { client.automaticSync(false); client.dark(false) }
        try { compose.waitUntil(10_000) { client.vault.listing.state.value is ReadState.Ready } }
        catch (error: Throwable) {
            throw AssertionError("Fixture vault not ready: page=${client.navigation.state.value.current.page}, " +
                "read=${client.vault.listing.state.value.javaClass.simpleName}, unlocked=${client.state.value.unlocked}, " +
                "concealed=${client.state.value.concealed}, operations=${client.state.value.operations}", error)
        }
    }

    @After fun close() {
        if (::client.isInitialized) runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        if (::directory.isInitialized) directory.deleteRecursively()
    }

    @Test fun newLoginExposesNamedInputsAndKeepsSaveWithinReach() {
        compose.onNodeWithContentDescription("New item").assertIsDisplayed().performClick()
        compose.onNodeWithTag("vault-editor-title").performTextInput("Travel login")
        compose.onNodeWithText("Username").performScrollTo().performTextInput("traveler")
        compose.onNode(hasSetTextAction() and hasText("Password")).performScrollTo().performTextInput("fixture-only")
        compose.onNodeWithTag("vault-editor-save").assertIsDisplayed()
        capture("ux-password-editor")
        compose.onNodeWithTag("vault-editor-save").performClick()
        compose.waitUntil(10_000) { client.vault.listing.value()?.items?.any { it.title == "Travel login" } == true }
        compose.onNodeWithText("Travel login").performClick()
        compose.onNodeWithText("traveler").assertExists()
        compose.onNodeWithText("fixture-only").assertDoesNotExist()
        capture("ux-new-login-saved")
    }

    @Test fun nearbyReceiverCanCompareCodesBeforeTheSenderReleasesItsOffer() {
        val entry = runBlocking { native.vaultPage("", null, false, 0u, 100u) }.items.first { it.title == "Studio account" }
        val item = runBlocking { native.vaultItem(entry.id, null) }.item
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("nearby-receive")) }
        compose.waitUntil(10_000) { client.nearby.status.value?.receive?.active == true }
        compose.onNodeWithText(net.dmsg.android.platform.str(R.string.nearby_allow_discovery))
            .performScrollTo().performClick()
        compose.waitUntil(10_000) { client.nearby.status.value?.receive?.discoverable == true }
        val recv = requireNotNull(client.nearby.status.value?.receive)
        val addr = requireNotNull(net.dmsg.android.platform.TransferAddress.parse(recv.addrs.first()))
        val route = net.dmsg.core.DiscoveredPeer(recv.advert, recv.alias, recv.pkHint, addr.host, addr.port, "lan", supportsPq = false)
        val peer = net.dmsg.core.nearbyGroupReceivers(listOf(route)).single()
        val selection = net.dmsg.core.SecretSnapshotInput(item.id, item.revision, listOf("password"), false, emptyList(), null, null)
        compose.runOnIdle { client.nearby.sendVault(null, peer, selection, false) }
        compose.waitUntil(10_000) {
            client.nearby.status.value?.receive?.verificationCodes?.isNotEmpty() == true || client.nearby.error.value != null
        }
        assertNull(client.nearby.error.value)
        val snapshot = requireNotNull(client.nearby.status.value)
        val sas = requireNotNull(snapshot.send?.sas)
        assertEquals(listOf(sas), snapshot.receive?.verificationCodes)
        assertTrue(snapshot.receive!!.pendingPeers.isEmpty())
        val code = compose.onNodeWithText(net.dmsg.android.core.groupedNearbySas(sas))
        code.performScrollTo().assertIsDisplayed()
        val layouts = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
        code.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
        val layout = layouts.single()
        assertTrue("The two groups must read in wire order", layout.getBoundingBox(0).left < layout.getBoundingBox(4).left)
        capture("nearby-sas-light")
        compose.runOnIdle { client.dark(true) }
        code.performScrollTo().assertIsDisplayed()
        capture("nearby-sas-dark")
        compose.runOnIdle { client.nearby.confirmSas() }
        compose.waitUntil(10_000) { client.nearby.status.value?.receive?.pendingPeers?.singleOrNull()?.kind == "secret_package" }
        val identity = compose.onNodeWithText(net.dmsg.android.platform.str(R.string.nearby_share_identity))
        identity.performScrollTo().assertIsOff().performClick().assertIsOn()
        val firstPeer = requireNotNull(client.nearby.status.value?.receive?.pendingPeers?.singleOrNull())
        compose.runOnIdle { client.nearby.reject(firstPeer.peerId) }
        compose.waitUntil(10_000) { client.nearby.status.value?.send?.active == false }
        compose.runOnIdle { client.nearby.sendVault(null, peer, selection, false) }
        compose.waitUntil(10_000) { client.nearby.status.value?.send?.state == "awaiting_sas" }
        compose.runOnIdle { client.nearby.confirmSas() }
        compose.waitUntil(10_000) { client.nearby.status.value?.receive?.pendingPeers?.singleOrNull()?.peerId?.let { it != firstPeer.peerId } == true }
        identity.performScrollTo().assertIsOff()
    }

    @Test fun browsingSearchCanClearSubmitAndCloseAcrossWorkspaces() {
        val entry = compose.onNodeWithTag("browse-search-entry")
        val editor = compose.onNodeWithTag("browse-search-editor")
        val cancel = compose.onNodeWithTag("browse-cancel")
        for (route in listOf("vault", "messages", "email", "files", "cloud-files")) {
            compose.runOnIdle { client.navigation.open(route) }
            val initialTop = entry.getUnclippedBoundsInRoot().top
            entry.performClick()
            cancel.assertIsDisplayed()
            assertTrue(route, editor.getUnclippedBoundsInRoot().top <= initialTop)
            editor.performTextInput("Studio")
            compose.onNodeWithContentDescription("Clear search").performClick()
            editor.assertIsFocused()
            editor.performTextInput("结果")
            editor.performImeAction()
            editor.assertDoesNotExist()
            entry.assertTextContains("结果")
            cancel.assertIsDisplayed().performClick()
            cancel.assertDoesNotExist()
            editor.assertDoesNotExist()
            assertEquals(initialTop, entry.getUnclippedBoundsInRoot().top)
            entry.performClick()
            editor.assertTextEquals("").assertIsFocused()
            cancel.performClick()
            editor.assertDoesNotExist()
        }
    }

    @Test fun vaultSearchReturnsToFilteredResultsWithoutReopeningTheKeyboard() {
        val entry = compose.onNodeWithTag("browse-search-entry")
        val editor = compose.onNodeWithTag("browse-search-editor")
        compose.onNodeWithText("Favorites").performClick()
        compose.onNode(hasText("Login") and isSelectable()).performClick()
        entry.performClick()
        editor.performTextInput("Studio")
        editor.performImeAction()
        compose.onNodeWithText("Studio account").performClick()
        compose.onNodeWithContentDescription("Back").performClick()
        entry.assertTextContains("Studio")
        editor.assertDoesNotExist()
        assertTrue(InstrumentationRegistry.getInstrumentation().uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK))
        compose.waitUntil(5_000) { compose.onAllNodesWithTag("browse-cancel").fetchSemanticsNodes().isEmpty() }
        editor.assertDoesNotExist()
        compose.runOnIdle {
            assertEquals("", client.vault.query.text)
            assertTrue(client.vault.query.favorites)
            assertEquals("login", client.vault.query.kind)
        }
    }

    @Test fun closingConversationSearchReturnsToTheSameConversation() {
        compose.runOnIdle { client.navigation.open("messages") }
        compose.waitUntil(10_000) { client.messages.channels.value()?.isNotEmpty() == true }
        val channel = client.messages.channels.value()!!.first()
        compose.onNodeWithText(channel.name).performClick()
        compose.onNodeWithContentDescription("Search messages").performClick()
        val editor = compose.onNodeWithTag("browse-search-editor")
        editor.assertIsFocused().performTextInput("Studio")
        editor.performImeAction()
        editor.assertDoesNotExist()
        compose.onNodeWithTag("browse-search-entry").assertTextContains("Studio")
        compose.onNodeWithTag("browse-cancel").performClick()
        compose.onNodeWithContentDescription("Search messages").assertIsDisplayed()
        compose.runOnIdle { assertEquals(channel.id, client.navigation.state.value.current.id) }
    }

    @Test fun directorySearchFindsVerifiedFileAndReturnsToTheSameQuery() {
        val meta = runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiReceivedFile().json) as kotlinx.serialization.json.JsonObject }
        val channel = (meta.getValue("channel") as kotlinx.serialization.json.JsonPrimitive).content
        compose.runOnIdle { client.navigation.open("messages") }
        compose.onNodeWithTag("browse-search-entry").performClick()
        compose.onNode(hasSetTextAction()).performTextInput("NoSuchFixtureResult")
        compose.waitUntil(10_000) { compose.onAllNodesWithText("No matching results").fetchSemanticsNodes().isNotEmpty() }
        capture("ux-search-no-matches")
        compose.onNode(hasSetTextAction()).performTextReplacement("Received image.png")
        compose.waitUntil(12_000) { client.messages.richMatches.value()?.singleOrNull()?.channelId == channel }
        capture("ux-search-across-conversations")
        val fileHit = hasClickAction() and hasText("Received image.png") and hasAnyAncestor(hasScrollToIndexAction())
        compose.onNode(fileHit).performScrollTo().performClick()
        compose.waitUntil(10_000) { client.messages.timeline.value()?.let { it.channel == channel && it.anchor == 1uL } == true }
        capture("ux-search-original")
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithTag("browse-search-entry").assertTextContains("Received image.png")
    }

    @Test fun searchKeepsFileBatchSelectionAvailable() {
        val ids = runBlocking {
            listOf("Matching one.txt", "Matching two.txt").map { name ->
                val file = net.dmsg.android.core.parseFileDetails(native.seedUiFileHistory().decode()).file
                native.renameFile(file.id, name)
                file.id
            }.toSet()
        }
        compose.runOnIdle { client.navigation.open("files") }
        compose.onNodeWithTag("browse-search-entry").performClick()
        val field = compose.onNodeWithTag("browse-search-editor")
        field.performTextInput("Matching")
        field.performImeAction()
        compose.waitUntil(10_000) { compose.onAllNodesWithText("Matching one.txt").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Select visible items").performClick()
        compose.runOnIdle { assertEquals(ids, client.library.selection.value) }
        compose.onNodeWithTag("browse-search-entry").assertTextContains("Matching")
    }

    @Test fun unbackedFilesReviewTheExactSelectedVersionsTogether() {
        val chosen = runBlocking {
            listOf("Alpha.txt", "Beta.txt", "Gamma.txt").map { name ->
                val data = net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiFileHistory().json))
                native.renameFile(data.file.id, name)
                data.file.id to data.versions.single { !it.current }
            }
        }
        compose.runOnIdle { client.navigation.open("files") }
        compose.waitUntil(10_000) { (client.accountWorkspace.local.value()?.unbacked ?: 0uL) >= 6uL }
        compose.onNodeWithText("Favorites").performScrollTo().performClick()
        compose.onNodeWithText("Unbacked file versions").assertDoesNotExist()
        compose.onNodeWithContentDescription("More file actions").assertIsDisplayed().performClick()
        compose.onNodeWithText("Unbacked file versions").performClick()
        compose.waitUntil(10_000) { client.cloudFiles.unbacked.value()?.size == 3 }
        chosen.take(2).forEach { (id, version) ->
            compose.onNodeWithTag("unbacked-version:" + id + ":" + version.id).performScrollTo().performClick()
        }
        compose.onNodeWithTag("backup-review-selection").assertIsEnabled().performClick()
        val selected = chosen.take(2).map { net.dmsg.android.core.BackupVersionKey(it.first, it.second.id) }
        compose.runOnIdle {
            val batch = client.cloudFiles.batch.value
            assertEquals(selected.toSet(), batch.review.map { it.key }.toSet())
            assertEquals(chosen.take(2).sumOf { it.second.size }, batch.review.sumOf { it.file.size })
        }
        compose.onNodeWithText("Alpha.txt").assertExists()
        compose.onNodeWithText("Beta.txt").assertExists()
        compose.onNodeWithText("Gamma.txt").assertDoesNotExist()
        compose.onNodeWithTag("backup-queue-selection").assertIsNotEnabled()
        capture("ux-batch-backup-review")
        // The test provides a display-only quota. Queue admission still uses the real offline core.
        compose.waitUntil(10_000) { client.cloudFiles.capacity.state.value is ReadState.Failed || client.cloudFiles.capacity.state.value is ReadState.Stale }
        compose.runOnIdle {
            client.cloudFiles.capacity.accept(client.cloudFiles.capacity.begin(), net.dmsg.android.core.BackupCapacity(1024uL, 1uL, 0uL, 0uL, null))
        }
        compose.onNodeWithTag("backup-queue-selection").assertIsNotEnabled()
        compose.runOnIdle {
            client.cloudFiles.capacity.accept(client.cloudFiles.capacity.begin(), net.dmsg.android.core.BackupCapacity(1024uL, 2048uL, 0uL, 0uL, null))
        }
        compose.onNodeWithTag("backup-queue-selection").assertIsEnabled().performClick()
        compose.waitUntil(20_000) { client.cloudFiles.batch.value.outcomes.size == 2 && !client.isWorking("cloud:backup-batch") }
        compose.runOnIdle { assertEquals(selected.toSet(), client.cloudFiles.batch.value.outcomes.keys) }
        capture("ux-batch-backup-results")
    }

    @Test fun receivingRulesOnlyOfferRelevantAccountsAndEdits() {
        compose.runOnIdle { client.navigation.open("inbox-settings") }
        compose.waitUntil(10_000) { client.safety.policy.state.value is ReadState.Failed || client.safety.policy.state.value is ReadState.Stale || client.safety.policy.value() != null }
        val saved = listOf("080g2081040g2081040g")
        compose.runOnIdle {
            client.safety.policy.accept(client.safety.policy.begin(), net.dmsg.android.core.ReceivingPolicy("closed", saved, 100u, 1u, false))
            client.safety.editReceiving(net.dmsg.android.core.ReceivingDraft("closed", saved))
        }
        compose.onNodeWithText("Add account").assertDoesNotExist()
        compose.onNodeWithText("Save receiving policy").performScrollTo().assertIsNotEnabled()
        capture("ux-closed-inbox")
        compose.onNodeWithText("Selected accounts").performScrollTo().performClick()
        compose.onNodeWithText(saved.single()).assertExists()
        compose.onNodeWithText("Save receiving policy").performScrollTo().assertIsEnabled()
    }

    @Test fun newVaultDraftSurvivesBackgroundAndFlushesBeforeImmediateLock() {
        compose.runOnIdle { client.vaultDrafts.open(null) }
        compose.waitUntil(5_000) { client.vaultDrafts.presented.value }
        compose.onNodeWithTag("vault-editor-title").performTextInput("Unfinished new item")
        compose.runOnIdle { client.background() }
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.concealed }
        compose.onNodeWithTag("vault-editor-title").assertTextContains("Unfinished new item")
        compose.runOnIdle {
            client.vaultDrafts.update { it.copy(title = "Final keystroke", tags = "unfinished,", notes = "Not yet submitted") }
            client.lock()
        }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertNull(client.vaultDrafts.current.value)
        compose.onNodeWithTag("vault-editor").assertDoesNotExist()
        compose.runOnIdle { client.perform({ it.unlockUiFixture() }, transition = true) }
        compose.waitUntil(10_000) { client.state.value.unlocked && client.vaultDrafts.presented.value }
        compose.onNodeWithTag("vault-editor-title").assertTextContains("Final keystroke")
        assertEquals("unfinished,", client.vaultDrafts.current.value!!.tags)
        capture("qa-vault-draft-after-lock")
    }

    @Test fun lastInputSurvivesRepeatedLockWhileTheDatabaseIsBusy() {
        compose.runOnIdle { client.vaultDrafts.open(null) }
        compose.waitUntil(5_000) { client.vaultDrafts.presented.value }
        val account = requireNotNull(client.state.value.session?.account)
        val workspace = File(directory, "accounts/$account")
        val database = android.database.sqlite.SQLiteDatabase.openDatabase(
            File(workspace, "workspace.sqlite").path, null,
            android.database.sqlite.SQLiteDatabase.OPEN_READWRITE or android.database.sqlite.SQLiteDatabase.ENABLE_WRITE_AHEAD_LOGGING)
        val previous = native.scoped(native.controlGeneration())
        val last = "最后输入的内容🔒"
        val id = net.dmsg.android.core.requestId()
        try {
            database.beginTransactionNonExclusive()
            compose.runOnIdle {
                client.vaultDrafts.update { it.copy(title = last, tags = "未完成,") }
                client.letters.update(net.dmsg.android.core.LetterDraft(id = id, text = last))
                // The background grace can already have fenced the UI's old handle.
                native.`suspend`()
                client.lock()
                client.lock()
                assertFalse(client.state.value.unlocked)
                assertNull(client.vaultDrafts.current.value)
                assertTrue(client.letters.drafts.value.isEmpty())
            }
            assertTrue(runCatching { runBlocking { previous.vaultDrafts() } }.isFailure)
            // Keep the writer longer than the old two-second deadline. Lock and
            // the encrypted checkpoint must finish without acquiring this writer.
            compose.waitUntil(10_000) { client.state.value.session?.state == "locked" && !client.state.value.busy }
            android.os.SystemClock.sleep(2_100)
            val checkpoint = File(workspace, "mobile-lock-drafts.v1")
            assertTrue(checkpoint.isFile)
            assertFalse(checkpoint.readText().contains(last))
        } finally {
            if (database.inTransaction()) database.endTransaction()
            database.close()
            previous.destroy()
        }
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        compose.runOnUiThread {
            client = ClientController(app, uptime = { uptime }) { paths, platform ->
                MobileEngine.reopenUiFixture(directory.absolutePath, paths.staging.absolutePath, platform).also { native = it }
            }
            uiVersion += 1
            client.start()
        }
        compose.waitUntil(20_000) { client.state.value.unlocked && client.vaultDrafts.presented.value }
        compose.onNodeWithTag("vault-editor-title").assertTextContains(last)
        assertEquals("未完成,", client.vaultDrafts.current.value!!.tags)
        assertEquals(last, runBlocking { net.dmsg.android.core.parseLetterDrafts(
            kotlinx.serialization.json.Json.parseToJsonElement(native.letterDrafts().json)) }.single { it.id == id }.text)
        assertFalse(File(workspace, "mobile-lock-drafts.v1").exists())
    }

    @Test fun unlockReturnsAnOversizedPasteToItsLetterEditor() {
        val id = net.dmsg.android.core.requestId()
        val pasted = "a".repeat(33 * 1024)
        compose.runOnIdle {
            client.letters.update(net.dmsg.android.core.LetterDraft(id = id, text = pasted))
            client.lock()
        }
        compose.waitUntil(10_000) { client.state.value.session?.state == "locked" && !client.state.value.busy }
        compose.runOnIdle { client.perform({ it.unlockUiFixture() }, transition = true) }
        compose.waitUntil(10_000) { client.state.value.unlocked && client.letters.drafts.value[id]?.text == pasted }
        compose.runOnIdle { client.letters.update(client.letters.drafts.value.getValue(id).copy(text = "可继续编辑")) }
        compose.waitUntil(10_000) { client.letters.pending().isEmpty() }
        val current = native.scoped(native.controlGeneration())
        try { assertTrue(runBlocking { current.letterDrafts() }.json.contains("可继续编辑")) }
        finally { current.destroy() }
        assertFalse(File(directory, "accounts/${client.state.value.session?.account}/mobile-lock-drafts.v1").exists())
    }

    @Test fun unreadableDraftCheckpointLeavesTheUnlockedWorkspaceUsable() {
        val account = requireNotNull(client.state.value.session?.account)
        compose.runOnIdle {
            client.letters.update(net.dmsg.android.core.LetterDraft(text = "Latest unsaved input"))
            client.lock()
        }
        compose.waitUntil(10_000) { client.state.value.session?.state == "locked" && !client.state.value.busy }
        val checkpoint = File(directory, "accounts/$account/mobile-lock-drafts.v1")
        assertTrue(checkpoint.isFile)
        checkpoint.writeText("unreadable checkpoint fixture")
        compose.runOnIdle { client.perform({ it.unlockUiFixture() }, transition = true) }
        compose.waitUntil(10_000) { client.state.value.unlocked && client.vault.listing.state.value is ReadState.Ready }
        compose.onNodeWithText("Studio account").assertIsDisplayed()
        assertEquals("unreadable checkpoint fixture", checkpoint.readText())
    }

    @Test fun lockContinuationWaitsForAReadyForeground() {
        var resumed = 0
        compose.runOnIdle {
            client.lock { resumed++ }
            client.background()
        }
        compose.waitUntil(10_000) { !client.state.value.busy && client.state.value.concealed }
        assertEquals(0, resumed)
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { resumed == 1 }
        assertEquals("locked", client.state.value.session?.state)
    }

    @Test fun existingVaultDraftSurvivesTimeoutAndNativeControllerRestart() {
        val summary = runBlocking { native.vaultPage("", null, false, 0u, 100u) }.items.first { it.title == "Studio account" }
        val item = runBlocking { native.vaultItem(summary.id, null) }.item
        compose.runOnIdle { client.vaultDrafts.open(item) }
        compose.waitUntil(5_000) { client.vaultDrafts.presented.value }
        compose.onNodeWithTag("vault-editor-title").performTextReplacement("Edited after restart")
        compose.runOnIdle { client.background(); uptime += 181_000; client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        compose.runOnUiThread {
            client = ClientController(app, uptime = { uptime }) { paths, platform ->
                MobileEngine.reopenUiFixture(directory.absolutePath, paths.staging.absolutePath, platform).also { native = it }
            }
            uiVersion += 1; client.start()
        }
        compose.waitUntil(20_000) { client.state.value.unlocked && client.vaultDrafts.presented.value }
        compose.onNodeWithTag("vault-editor-title").assertTextContains("Edited after restart")
        assertEquals(item.revision, client.vaultDrafts.current.value!!.revision)
        assertNull(client.vaultDrafts.current.value!!.fields.first { it.id == "password" }.edit().value)
        val input = client.vaultDrafts.input()
        compose.onNodeWithTag("vault-editor-save").assertIsDisplayed().performClick()
        compose.waitUntil(10_000) { !client.vaultDrafts.presented.value }
        val saved = runBlocking { native.vaultItem(item.id, null) }
        assertEquals("Edited after restart", saved.item.title)
        assertFalse(saved.item.conflict)
        assertEquals("Sample-only password", runBlocking { native.revealField(saved.item.id, saved.item.revision, "password") }.value)
        assertEquals(DraftState.CONSUMED, runBlocking { native.checkpointVaultDraft(input) })
        compose.runOnIdle { client.background(); client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.concealed }
        compose.onNodeWithTag("vault-editor").assertDoesNotExist()
        capture("qa-vault-draft-committed-after-restart")
    }

    private fun capture(name: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        compose.waitForIdle()
        instrumentation.waitForIdleSync()
        Thread.sleep(250) // System-bar appearance is applied by SystemUI after the Compose frame.
        val bitmap = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
        val app = instrumentation.targetContext
        val file = File(app.getExternalFilesDir(null), "$name.png")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        bitmap.recycle()
        android.os.ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand("mkdir -p /sdcard/Download/dmsg-qa")).use { it.readBytes() }
        android.os.ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand("cp " + file.absolutePath + " /sdcard/Download/dmsg-qa/$name.png")).use { it.readBytes() }
    }

    private fun capturePermissionFailure(name: String) {
        capture(name)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        val nodes = StringBuilder("flags=" + instrumentation.uiAutomation.serviceInfo.flags +
            " unlocked=" + client.state.value.unlocked + " concealed=" + client.state.value.concealed +
            " qrStep=" + (client.qr.state.value as? QrRequest)?.step + "\n")
        fun inspect(node: android.view.accessibility.AccessibilityNodeInfo?, depth: Int = 0) {
            if (node == null || depth > 20) return
            val bounds = android.graphics.Rect().also(node::getBoundsInScreen)
            nodes.append(" ".repeat(depth)).append(node.packageName).append(" | ").append(node.className)
                .append(" | ").append(node.viewIdResourceName).append(" | ").append(node.text?.take(200))
                .append(" | enabled=").append(node.isEnabled).append(" | ").append(bounds).append("\n")
            for (i in 0 until node.childCount) inspect(node.getChild(i), depth + 1)
        }
        inspect(instrumentation.uiAutomation.rootInActiveWindow)
        val file = File(app.getExternalFilesDir(null), name + "-tree.txt").apply { writeText(nodes.toString()) }
        android.os.ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand(
            "cp " + file.absolutePath + " /sdcard/Download/dmsg-qa/" + file.name
        )).use { it.readBytes() }
    }

    @Test fun coalescedChannelRefreshAllowsLaterRefreshesAfterFailure() {
        val channel = "ab".repeat(32)
        compose.runOnIdle {
            client.messages.load(channel, refresh = false)
            client.messages.refresh(channel)
            client.messages.refresh(channel)
        }
        compose.waitUntil(15_000) { !client.isWorking("message:refresh") }
        compose.runOnIdle {
            client.messages.refresh(channel)
            assertTrue("A coalesced refresh must not leave the channel permanently busy", client.isWorking("message:refresh"))
        }
        compose.waitUntil(15_000) { !client.isWorking("message:refresh") }
    }

    @Test fun nativePresentationUsesAGenericInAppBannerWithoutMarkingBusinessContentRead() {
        compose.waitUntil(15_000) { client.state.value.operations.none { it.startsWith("notices:") } }
        val account = client.state.value.session!!.account!!
        val original = runBlocking { native.notificationPreferences(account) }
        val preferences = net.dmsg.android.core.parseNoticePreferences(kotlinx.serialization.json.Json.parseToJsonElement(original.json))
        runBlocking {
            native.notificationSetGlobal(preferences.global.revision, preferences.global.copy(enabled = true).json())
            native.notificationSetAccount(account, preferences.account!!.revision, preferences.account.copy(enabled = true).json())
            native.seedUiReminders()
        }
        compose.runOnIdle { client.notices.refresh() }
        compose.waitUntil(10_000) { client.notices.presented.value != null }
        val plan = client.notices.presented.value!!
        compose.onNodeWithText("Open reminder").assertIsDisplayed()
        compose.onNodeWithText("Sample-only password").assertDoesNotExist()
        val snapshot = runBlocking { native.notificationReference(account, plan.target.json()) }
        val unchanged = net.dmsg.android.core.parseReminder(kotlinx.serialization.json.Json.parseToJsonElement(snapshot.json))
        assertTrue(unchanged.open)
        capture("qa-notice-foreground-banner")
        compose.runOnIdle { client.notices.dismiss() }
        compose.onNodeWithText("Open reminder").assertDoesNotExist()
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("notifications")) }
        compose.waitUntil(10_000) { client.notifications.preferences.value() != null }
        capture("qa-notice-android-settings")
        compose.runOnIdle { client.background() }
        assertNull(client.notices.presented.value)
    }

    @Test fun reminderAccountChoiceSurvivesLockAndANewerIntentDismissesItWithoutReading() {
        val seeded = runBlocking { native.seedUiReminders() }
        val rows = kotlinx.serialization.json.Json.parseToJsonElement(seeded.json) as kotlinx.serialization.json.JsonArray
        val item = rows.map { net.dmsg.android.core.parseReminder(it) }.first { it.target.kind == "channel" }
        val account = client.state.value.session!!.account
        val foreign = item.copy(account = "081040g2081040g20810")
        compose.runOnIdle { client.notifications.open(foreign) }
        compose.onNodeWithText("This reminder belongs to another account").assertIsDisplayed()
        assertEquals(account, client.state.value.session!!.account)
        val saved = client.noticeNavigation.save()!!
        capture("qa-notice-account-choice")
        compose.runOnIdle {
            client.noticeNavigation.clear(discard = true)
            client.noticeNavigation.restore(saved)
            client.routePendingNotice()
        }
        compose.onNodeWithText("This reminder belongs to another account").assertIsDisplayed()
        val current = runBlocking { native.notificationReference(item.account, item.target.json()) }
        val untouched = net.dmsg.android.core.parseReminder(kotlinx.serialization.json.Json.parseToJsonElement(current.json))
        assertTrue(untouched.open)
        compose.runOnIdle { client.lock(false) }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.onNodeWithText("This reminder belongs to another account").assertIsDisplayed()
        compose.runOnIdle { client.requestWorkspace(net.dmsg.android.core.WorkspaceLink("files")) }
        compose.onNodeWithText("This reminder belongs to another account").assertDoesNotExist()
        assertNull(client.noticeNavigation.save())
    }

    @Test fun missingOpaqueReminderAndChangedRecoveryNeverFallThroughToAnotherRequest() {
        val approvals = runBlocking { native.approvals().json }
        compose.runOnIdle { client.requestNotice(net.dmsg.android.core.NoticeRoute.parse("local:" + "fa".repeat(32))!!) }
        compose.waitUntil(10_000) { client.noticeNavigation.destination.state.value is ReadState.Failed }
        compose.onNodeWithText("Reminder unavailable").assertIsDisplayed()
        compose.onNodeWithText("Close").performClick()
        assertEquals(approvals, runBlocking { native.approvals().json })
        val expected = "bb".repeat(32)
        val actual = "cc".repeat(32)
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("recovery", id = expected)) }
        compose.waitUntil(10_000) { client.account.recovery.state.value is ReadState.Failed }
        val now = System.currentTimeMillis().toULong()
        compose.runOnIdle {
            client.account.recovery.accept(client.account.recovery.begin(), net.dmsg.android.core.RecoveryStatus(client.state.value.session!!.account!!, true, true, false, 86_400_000u,
                net.dmsg.android.core.RecoveryPending("dd".repeat(32), now + 10_000u, now + 20_000u, false, actual)))
        }
        compose.onNodeWithText("This recovery request is no longer pending").assertIsDisplayed()
        compose.onNodeWithText("Review cancelling recovery").assertDoesNotExist()
        capture("qa-notice-old-recovery")
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("recovery", id = actual)) }
        compose.onNodeWithText("Pending recovery").assertIsDisplayed()
        assertEquals(approvals, runBlocking { native.approvals().json })
    }

    @Test fun passwordPickerUsesTheUnlockedVaultWithoutManualPublication() {
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("system-autofill")) }
        compose.onNodeWithText("Choose a login when an app or website asks for a password.").assertExists()
        compose.onNodeWithText("Select login items").assertDoesNotExist()
        val catalog = runBlocking { native.autofillCatalog("", false) }
        val logins = kotlinx.serialization.json.Json.parseToJsonElement(catalog.json).objectValue().rows("entries")
        assertTrue(logins.any { it.required("title") == "Studio account" && it.required("id").isNotEmpty() })
        compose.onNodeWithText("Sample-only password").assertDoesNotExist()
        compose.runOnIdle { client.lock(false) }
        compose.waitUntil(10_000) { !client.state.value.unlocked }
        assertNull(client.systemExports.status.value())
    }

    @Test fun anUnapprovedPeerDoesNotLockThisWorkspace() {
        compose.runOnIdle {
            client.perform<Unit>({ throw MobileException.Failure("DEVICE_NOT_APPROVED") }, key = "qa:peer-transfer")
        }
        compose.waitUntil(10_000) { client.state.value.error == "DEVICE_NOT_APPROVED" }
        assertTrue(client.state.value.unlocked)
    }

    @Test fun workspaceEntryWaitsForUnlockAndCannotApproveOrOverrideALaterIntent() {
        val before = runBlocking { native.approvals().json }
        compose.runOnIdle { client.acceptCallback("dmsg://open/approvals") }
        assertEquals("approvals", client.navigation.state.value.current.page)
        assertEquals(before, runBlocking { native.approvals().json })
        compose.runOnIdle { client.acceptCallback("dmsg://open/approvals?approve=true") }
        assertEquals(before, runBlocking { native.approvals().json })
        compose.runOnIdle { client.background() }
        compose.runOnIdle { client.acceptCallback("dmsg://open/files") }
        assertEquals("approvals", client.navigation.state.value.current.page)
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.concealed && client.navigation.state.value.current.page == "files" }
        val refreshed = native.scoped(client.state.value.session!!.generation)
        try { assertEquals(before, runBlocking { refreshed.approvals().json }) } finally { refreshed.destroy() }
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.runOnIdle { client.acceptCallback("dmsg://open/imports") }
        assertEquals("files", client.navigation.state.value.current.page)
        compose.onNodeWithText("Import into this account").assertDoesNotExist()
    }

    @Test fun crossApplicationDropReleasesItsReadGrantAndWaitsForExplicitImport() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        val authority = instrumentation.context.packageName + ".drag-fixture"
        val sample = UUID.randomUUID().toString()
        val uri = android.net.Uri.parse("content://$authority/sample").buildUpon().appendQueryParameter("sample", sample).build()
        val provider = app.packageManager.resolveContentProvider(authority, 0)!!
        assertNotEquals(android.os.Process.myUid(), provider.applicationInfo.uid)
        fun accessDenied(): Boolean = try {
            app.contentResolver.query(uri, null, null, null, null)?.close(); false
        } catch (_: SecurityException) { true }
        assertTrue("The source is private before the OS drag grant", accessDenied())
        val root = File(app.noBackupFilesDir, "system/incoming")
        val storage = net.dmsg.android.platform.IncomingShareStore(root, net.dmsg.android.platform.IncomingKeys(app, root))
        assertTrue(storage.list().isEmpty())
        val baseline = runBlocking { native.files("root").json }
        compose.runOnIdle { client.navigation.open("files") }
        compose.waitForIdle()
        val bounds = compose.onRoot().fetchSemanticsNode().boundsInWindow
        app.startActivity(android.content.Intent().setClassName(instrumentation.context.packageName, "net.dmsg.android.DragFixtureActivity")
            .putExtra("sample", sample).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))
        try {
            var source: android.graphics.Rect? = null
            var stableSince = android.os.SystemClock.elapsedRealtime()
            compose.waitUntil(10_000) {
                val observed = instrumentation.uiAutomation.rootInActiveWindow?.findAccessibilityNodeInfosByText("Drag sample file")
                    ?.firstOrNull()?.let { android.graphics.Rect().also(it::getBoundsInScreen) }
                if (observed != source) { source = observed; stableSince = android.os.SystemClock.elapsedRealtime() }
                source != null && android.os.SystemClock.elapsedRealtime() - stableSince >= 250
            }
            val start = checkNotNull(source)
            val x = start.exactCenterX(); val y = start.exactCenterY()
            val endX = bounds.left + bounds.width * 0.25f; val endY = bounds.top + bounds.height * 0.65f
            val down = android.os.SystemClock.uptimeMillis()
            fun motion(action: Int, px: Float, py: Float) {
                val event = android.view.MotionEvent.obtain(down, android.os.SystemClock.uptimeMillis(), action, px, py, 0)
                event.source = android.view.InputDevice.SOURCE_TOUCHSCREEN
                try { assertTrue(instrumentation.uiAutomation.injectInputEvent(event, true)) } finally { event.recycle() }
            }
            motion(android.view.MotionEvent.ACTION_DOWN, x, y)
            Thread.sleep(android.view.ViewConfiguration.getLongPressTimeout().toLong() + 250)
            for (step in 1..20) {
                motion(android.view.MotionEvent.ACTION_MOVE, x + (endX - x) * step / 20f, y + (endY - y) * step / 20f)
                Thread.sleep(16)
            }
            instrumentation.waitForIdleSync()
            motion(android.view.MotionEvent.ACTION_UP, endX, endY)
            try { compose.waitUntil(15_000) { !client.incoming.intake.value.working && client.incoming.entries.value()?.size == 1 } }
            catch (error: Throwable) {
                capturePermissionFailure("qa-drag-failure")
                throw AssertionError("Drop intake=${client.incoming.intake.value}; route=${client.navigation.state.value.current}; source=$start; target=$endX,$endY", error)
            }
            compose.waitUntil(5_000) { accessDenied() }
            assertEquals(baseline, runBlocking { native.files("root").json })
            assertEquals("incoming-shares", client.navigation.state.value.current.page)
            assertEquals("External sample.txt", storage.list().single().name)
            for (file in root.walkTopDown().filter(File::isFile)) {
                assertFalse(file.readBytes().toString(Charsets.ISO_8859_1).contains("External sample share"))
            }
            capture("qa-cross-app-file-drop-review")
        } finally { storage.list().forEach { storage.remove(it.id) } }
    }

    @Test fun sharingOneGalleryImageWithTwoUrisKeepsOnePreviewableCopy() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = app.contentResolver
        val name = "Screenshot-${UUID.randomUUID()}.png"
        val metadata = android.content.ContentValues().apply {
            put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(android.provider.MediaStore.MediaColumns.MIME_TYPE, "image/png")
        }
        val uri = checkNotNull(resolver.insert(android.provider.MediaStore.Images.Media.EXTERNAL_CONTENT_URI, metadata))
        val root = File(app.noBackupFilesDir, "system/incoming")
        val store = net.dmsg.android.platform.IncomingShareStore(root, net.dmsg.android.platform.IncomingKeys(app, root))
        try {
            val bitmap = Bitmap.createBitmap(16, 16, Bitmap.Config.ARGB_8888)
            try { checkNotNull(resolver.openOutputStream(uri)).use { assertTrue(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) } }
            finally { bitmap.recycle() }
            fun share(delivery: Int) {
                val intent = android.content.Intent(android.content.Intent.ACTION_SEND).setType("image/png")
                    .putExtra(android.content.Intent.EXTRA_STREAM, uri.buildUpon().appendQueryParameter("delivery", delivery.toString()).build())
                compose.runOnIdle { assertTrue(client.incoming.receive(intent)) }
                compose.waitUntil(10_000) { !client.incoming.intake.value.working && client.incoming.entries.value()?.any { it.name == name } == true }
                assertNull(client.incoming.intake.value.error)
            }
            share(1)
            val entry = store.list().single { it.name == name }
            share(2)
            assertTrue(client.incoming.intake.value.duplicate)
            assertEquals(entry.id, store.list().single { it.name == name }.id)
            compose.onNodeWithText(name).performScrollTo().performClick()
            compose.waitUntil(5_000) { client.incoming.images.value.containsKey(entry.id) }
        } finally {
            resolver.delete(uri, null, null)
            store.list().filter { it.name == name }.forEach { store.remove(it.id) }
        }
    }

    @Test fun externalProviderShareStaysEncryptedUntilExplicitAccountImportAndIsDeduplicated() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        val authority = instrumentation.context.packageName + ".incoming-fixture"
        val provider = app.packageManager.resolveContentProvider(authority, 0)
        assertNotNull(provider)
        assertNotEquals(android.os.Process.myUid(), provider!!.applicationInfo.uid)
        val uri = android.net.Uri.parse("content://$authority/sample").buildUpon().appendQueryParameter("sample", UUID.randomUUID().toString()).build()
        val intent = android.content.Intent(android.content.Intent.ACTION_SEND).apply { type = "text/plain"; putExtra(android.content.Intent.EXTRA_STREAM, uri) }
        val root = File(app.noBackupFilesDir, "system/incoming")
        val storage = net.dmsg.android.platform.IncomingShareStore(root, net.dmsg.android.platform.IncomingKeys(app, root))
        assertTrue(storage.list().isEmpty())
        val baseline = runBlocking { native.files("root").json }
        try {
            val finished = java.util.concurrent.atomic.AtomicInteger()
            compose.runOnIdle { assertTrue(client.incoming.receive(intent) { finished.incrementAndGet() }) }
            compose.waitUntil(10_000) { !client.incoming.intake.value.working && client.incoming.entries.value()?.size == 1 }
            compose.waitUntil(5_000) { finished.get() == 1 }
            val entry = client.incoming.entries.value()!!.single()
            assertEquals("External sample.txt", entry.name)
            for (file in root.walkTopDown().filter(File::isFile)) assertFalse(file.readBytes().toString(Charsets.ISO_8859_1).contains("External sample share"))
            assertEquals(baseline, runBlocking { native.files("root").json })
            compose.onNodeWithText(entry.name).performScrollTo().performClick()
            compose.waitUntil(10_000) { client.incoming.previews.value[entry.id] != null }
            compose.onNodeWithText("Preview · up to 128 KiB").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("External sample share, never a real secret.").performScrollTo().assertIsDisplayed()
            capture("qa-incoming-encrypted-review")
            compose.onNodeWithText("Share nearby").performScrollTo().assertIsDisplayed()
            for (dark in listOf(false, true)) {
                compose.runOnIdle { client.dark(dark) }
                capture(if (dark) "qa-incoming-actions-dark" else "qa-incoming-actions-light")
            }
            compose.onNodeWithText("Share nearby").performClick()
            compose.onNodeWithText("Files to send").assertIsDisplayed()
            assertEquals(entry, client.nearby.selectedFiles.value.single().staged)
            compose.runOnIdle { client.navigation.back() }
            assertEquals(entry, storage.list().single())
            assertEquals(baseline, runBlocking { native.files("root").json })
            compose.onNodeWithText("Import into this account").performScrollTo().performClick()
            compose.onNodeWithText("Cancel", useUnmergedTree = true).performClick()
            assertEquals(baseline, runBlocking { native.files("root").json })
            compose.onNodeWithText("Import into this account").performScrollTo().performClick()
            compose.onNodeWithText("Import", useUnmergedTree = true).performClick()
            compose.waitUntil(10_000) { client.incoming.entries.state.value is ReadState.Empty && !client.state.value.working("incoming:import:" + entry.batch) }
            val files = net.dmsg.android.core.parseFiles(runBlocking { native.files("root").json }).second
            assertEquals(1, files.size)
            assertEquals(entry.digest, files.single().sha256)
            compose.runOnIdle { assertTrue(client.incoming.receive(intent)) }
            compose.waitUntil(10_000) { !client.incoming.intake.value.working && client.incoming.intake.value.duplicate }
            assertTrue(storage.list().isEmpty())
            assertEquals(files.single().id, net.dmsg.android.core.parseFiles(runBlocking { native.files("root").json }).second.single().id)
            capture("qa-incoming-imported-once")
        } finally { storage.list().forEach { storage.remove(it.id) } }
    }

    @Test fun incomingShareRejectsOwnProviderAndNeverInterpretsSenderAccountOrApprovalFields() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val root = File(app.noBackupFilesDir, "system/incoming")
        val storage = net.dmsg.android.platform.IncomingShareStore(root, net.dmsg.android.platform.IncomingKeys(app, root))
        assertTrue(storage.list().isEmpty())
        val approvals = runBlocking { native.approvals().json }
        val own = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
            type = "text/plain"
            putExtra(android.content.Intent.EXTRA_STREAM, android.net.Uri.parse("content://" + app.packageName + ".files/private-data"))
        }
        compose.runOnIdle { assertTrue(client.incoming.receive(own)) }
        assertEquals("INVALID_INPUT", client.incoming.intake.value.error)
        assertTrue(storage.list().isEmpty())
        assertEquals(approvals, runBlocking { native.approvals().json })
        val text = "Locked intake sample " + UUID.randomUUID().toString()
        val share = android.content.Intent(android.content.Intent.ACTION_SEND).apply {
            type = "text/plain"; putExtra(android.content.Intent.EXTRA_TEXT, text)
            data = android.net.Uri.parse("dmsg://connect/request?approve=true")
            putExtra("account", "foreign-account"); putExtra("approve", true)
        }
        try {
            compose.runOnIdle { client.lock() }
            compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
            compose.runOnIdle { assertTrue(client.incoming.receive(share)) }
            compose.waitUntil(10_000) { !client.incoming.intake.value.working && client.incoming.intake.value.count == 1 }
            assertNull(client.incoming.entries.value())
            assertNull(storage.list().single().account)
            compose.onNodeWithText(text).assertDoesNotExist()
            for (file in root.walkTopDown().filter(File::isFile)) assertFalse(file.readBytes().toString(Charsets.ISO_8859_1).contains(text))
            capture("qa-incoming-locked")
        } finally { storage.list().forEach { storage.remove(it.id) } }
    }

    @Test fun anOldNotificationPauseCannotCancelTheRetriedTransfer() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val store = checkNotNull(net.dmsg.android.platform.cipherStore(app))
        val account = client.state.value.session!!.account!!
        val id = "3c".repeat(32)
        val now = System.currentTimeMillis().toULong()
        val part = net.dmsg.android.platform.CipherPart("0", 1, "ab".repeat(32),
            "https://relay.example.test/mobile-transfer/v1/$account/$id/0?token=" + "bc".repeat(32))
        val plan = net.dmsg.android.platform.CipherPlan(id, account, client.state.value.session!!.deviceId!!,
            "GET", "ef".repeat(32), now + 60_000u, listOf(part))
        fun deliver(action: android.app.PendingIntent) {
            val finished = java.util.concurrent.CountDownLatch(1)
            action.send(app, 0, null, { _, _, _, _, _ -> finished.countDown() }, null)
            assertTrue(finished.await(5, java.util.concurrent.TimeUnit.SECONDS))
        }
        val initial = store.start(plan, now)
        try {
            val first = store.retry(initial, now)
            val old = net.dmsg.android.platform.CipherTransferService.pauseIntent(app, id, first.attempt)
            assertTrue(store.pause(id, first.attempt))
            val next = store.retry(store.snapshot()!!, now)
            val current = net.dmsg.android.platform.CipherTransferService.pauseIntent(app, id, next.attempt)
            assertNotEquals(old, current)
            deliver(old)
            assertEquals(next, store.snapshot())
            deliver(current)
            compose.waitUntil(5_000) { store.snapshot()?.phase == net.dmsg.android.platform.CipherPhase.PAUSED }
        } finally { store.discard(plan) }
    }

    @Test fun expiredCipherGrantStopsInTheRealSystemJobWithoutOpeningOrFinishingAFile() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val store = checkNotNull(net.dmsg.android.platform.cipherStore(app))
        assertNull(store.snapshot())
        val bytes = "sample encrypted bytes only".toByteArray()
        val id = "9a".repeat(32)
        val account = client.state.value.session!!.account!!
        val now = System.currentTimeMillis().toULong()
        val part = net.dmsg.android.platform.CipherPart("0", bytes.size.toLong(), net.dmsg.android.platform.CipherTransferStore.digest(bytes), "https://relay.example.test/mobile-transfer/v1/" + account + "/" + id + "/0?token=" + "bc".repeat(32))
        val plan = net.dmsg.android.platform.CipherPlan(id, account, client.state.value.session!!.deviceId!!, "GET", "de".repeat(32), now - 1000u, listOf(part))
        val scheduler = net.dmsg.android.platform.CipherScheduler(app)
        val filesBefore = runBlocking { native.files("root").json }
        try {
            val initial = store.start(plan, now - 2000u)
            val active = store.retry(initial, now - 1500u)
            compose.runOnIdle { scheduler.schedule(active) }
            compose.waitUntil(15_000) { store.snapshot()?.error == "TRANSFER_EXPIRED" }
            assertEquals(net.dmsg.android.platform.CipherPhase.FAILED, store.snapshot()!!.phase)
            assertTrue(store.snapshot()!!.completed.isEmpty())
            assertEquals(filesBefore, runBlocking { native.files("root").json })
            compose.runOnIdle { client.navigation.open("file-transfers"); client.backgroundFiles.load() }
            compose.waitUntil(10_000) { client.backgroundFiles.current.value()?.plan?.id == id }
            compose.onNodeWithText("Verify and finish").assertDoesNotExist()
            compose.onNodeWithText("No pending transfers").assertDoesNotExist()
            capture("qa-background-expired-grant")
        } finally { scheduler.cancel(); store.discard(plan) }
    }

    @Test fun deviceReceiverStopsInBackgroundAndResumesTheOriginalSessionWithoutExportApproval() {
        val before = runBlocking { native.approvals().json }
        compose.runOnIdle { client.navigation.open("device-transfer") }
        compose.waitUntil(10_000) { client.deviceTransfers.status.state.value is ReadState.Empty && client.accountWorkspace.local.state.value is ReadState.Ready }
        compose.onNodeWithText("Receive here").performScrollTo().performClick()
        compose.waitForIdle()
        try { compose.waitUntil(10_000) { client.deviceTransfers.status.value()?.state == "waiting" } }
        catch (error: Throwable) {
            capture("qa-device-receiver-failure")
            throw AssertionError("receiver status=" + client.deviceTransfers.status.state.value + " notice=" + client.deviceTransfers.notice.value + " native=" + native.transferStatus().json, error)
        }
        val started = client.deviceTransfers.status.value()!!
        assertTrue(started.port!! > 0u)
        capture("qa-device-receiver")
        compose.runOnIdle { client.background() }
        compose.waitUntil(10_000) {
            net.dmsg.android.core.parseDeviceTransfer(kotlinx.serialization.json.Json.parseToJsonElement(native.transferStatus().json))?.running == false
        }
        assertNull(client.deviceTransfers.status.value())
        assertTrue(client.deviceTransfers.suspended.value)
        assertTrue(runCatching { java.net.Socket().use { it.connect(java.net.InetSocketAddress("127.0.0.1", started.port.toInt()), 500) } }.isFailure)
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { client.deviceTransfers.status.value()?.state == "waiting" && !client.state.value.concealed }
        assertEquals(started.session, client.deviceTransfers.status.value()!!.session)
        val refreshed = native.scoped(client.state.value.session!!.generation)
        try { assertEquals(before, runBlocking { refreshed.approvals().json }) } finally { refreshed.destroy() }
        compose.onNodeWithText("Stop transfer").performClick()
        compose.waitUntil(10_000) { client.deviceTransfers.status.value()?.state == "cancelled" }
        assertFalse(client.deviceTransfers.suspended.value)
        compose.onNodeWithText("Resume transfer").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.deviceTransfers.status.value()?.state == "waiting" }
        assertEquals(started.session, client.deviceTransfers.status.value()!!.session)
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertNull(client.deviceTransfers.status.value())
        assertFalse(net.dmsg.android.core.parseDeviceTransfer(kotlinx.serialization.json.Json.parseToJsonElement(native.transferStatus().json))!!.running)
    }

    @Test fun malformedHandoverRequestNeverCreatesApprovalAndKeepsTheAuthoredToken() {
        val before = runBlocking { native.approvals().json }
        compose.runOnIdle { client.navigation.open("handover-review"); client.handovers.editToken("not-a-valid-request") }
        compose.onNodeWithText("Check request").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.handovers.review.state.value is ReadState.Failed }
        assertEquals("not-a-valid-request", client.handovers.token.value)
        compose.onNodeWithText("Review replacement approval").assertIsNotEnabled()
        assertEquals(before, runBlocking { native.approvals().json })
        capture("qa-handover-invalid-request")
    }

    @Test fun localAgentPermissionsNeedReviewAndManagedPrivateKeyCannotBeRevealed() {
        // An offline workspace can manage an existing key and must not manufacture a new seat.
        assertTrue(runBlocking { runCatching { native.createAgent("offline") }.isFailure })
        runBlocking { native.seedUiHostedAgent("research") }
        compose.runOnIdle { client.navigation.open("agents") }
        compose.waitUntil(10_000) { client.agents.listing.value()?.size == 1 }
        val agent = client.agents.listing.value()!!.single()
        assertTrue(agent.id.startsWith("did:agent:"))
        assertNotEquals(agent.id, agent.label)
        assertFalse(agent.resident)
        compose.onNodeWithText("research").performClick()
        compose.waitUntil(10_000) { client.agents.grants.state.value is ReadState.Empty }
        compose.onNodeWithTag("Pause this agent").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.agents.listing.value()?.single()?.paused == true }
        compose.onNodeWithTag("agent-permission-picker").performScrollTo().performClick()
        compose.onNodeWithTag("permission-option:vault.list").performScrollTo().performClick()
        compose.onNodeWithTag("agent-permission-add").performScrollTo().performClick()
        capture("ux-agent-permissions")
        compose.onNodeWithText("Review permissions").performClick()
        compose.waitUntil(10_000) { client.approvals.detail.state.value is ReadState.Ready }
        val approval = client.approvals.detail.value()!!
        assertEquals("grant", approval.kind)
        assertEquals("awaiting_user", approval.state)
        assertEquals("[]", runBlocking { native.agentGrants().json })
        capture("qa-agent-permissions-review")
        val key = runBlocking { native.vaultPage("", null, false, 0u, 100u).items.first { it.reserved && it.tags.contains("dmsg-agent") } }
        val detail = runBlocking { native.vaultItem(key.id, null).item }
        assertTrue(runBlocking { runCatching { native.revealField(key.id, detail.revision, "key") }.isFailure })
        compose.runOnIdle { client.navigation.open("vault"); client.navigation.push(net.dmsg.android.core.Route("vault", key.id)) }
        compose.waitUntil(10_000) { client.vault.detail.value()?.id == key.id }
        compose.onNodeWithText("Share secret snapshot").assertDoesNotExist()
        compose.onNodeWithText("This key is managed by dMsg. Its private fields cannot be revealed, edited or copied.").performScrollTo().assertIsDisplayed()
        capture("qa-agent-managed-key")
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("agent", agent.id)) }
        compose.waitUntil(10_000) { client.agents.listing.value()?.size == 1 }
        compose.onNodeWithText("Remove this local agent").performScrollTo().performClick()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(1, net.dmsg.android.core.parseManagedAgents(kotlinx.serialization.json.Json.parseToJsonElement(runBlocking { native.agents().json })).size)
        compose.onNodeWithText("Remove this local agent").performScrollTo().performClick()
        compose.onNodeWithText("Remove", useUnmergedTree = true).performClick()
        compose.waitUntil(10_000) { client.agents.listing.state.value is ReadState.Empty }
    }

    @Test fun unreadableAgentPrincipalDoesNotOfferEnableOrCreateCredentials() {
        val approvalsBefore = runBlocking { native.approvals().json }
        compose.runOnIdle { client.navigation.open("agent-delegations") }
        compose.waitUntil(10_000) { client.agents.principal.state.value is ReadState.Failed }
        compose.onNodeWithText("Review enabling a principal").assertDoesNotExist()
        compose.onNodeWithText("No credentials").assertDoesNotExist()
        compose.onNodeWithText("Grant delegation").assertDoesNotExist()
        assertEquals(approvalsBefore, runBlocking { native.approvals().json })
        capture("qa-agent-principal-unavailable")
    }

    @Test fun browserDeepLinkRequiresTheMatchingAccountAndNeverApproves() {
        val foreign = "080g2081040g2081040g"
        val baseline = runBlocking { native.approvals().json }
        val link = net.dmsg.android.core.ConnectLink("request", foreign, "ab".repeat(32))
        compose.runOnIdle { client.acceptCallback(link.url()) }
        compose.onNodeWithText("Choose account").assertExists()
        compose.onNodeWithText(foreign).assertExists()
        compose.onNodeWithText("Approve").assertDoesNotExist()
        assertEquals(ReadState.Idle, client.browserConnections.request.state.value)
        assertEquals(baseline, runBlocking { native.approvals().json })
        capture("qa-browser-wrong-account")
        compose.onNodeWithText("Dismiss request").performClick()
        compose.runOnIdle { client.acceptCallback(link.url() + "&approve=true") }
        assertNotEquals("browser-request", client.navigation.state.value.current.page)
        assertEquals(baseline, runBlocking { native.approvals().json })
        compose.runOnIdle { client.dismissConnectLink(); client.clearNotice() }
    }

    @Test fun serviceDeletionRequiresDependencyReviewAndCancelHasNoEffect() {
        val account = client.state.value.session!!.account!!
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("account-delete")) }
        compose.waitUntil(10_000) { client.accountDeletion.status.state.value is ReadState.Failed && !client.state.value.working("account:devices") }
        val review = net.dmsg.android.core.AccountDeletionPreview("ab".repeat(32), account, 3u, false,
            listOf(net.dmsg.android.core.AccountDeletionChannel("cd".repeat(32), "Owned conversation")), emptyList(), false)
        compose.runOnIdle {
            client.accountDeletion.status.accept(client.accountDeletion.status.begin(), net.dmsg.android.core.AccountDeletionStatus(null))
            client.accountDeletion.preview.accept(client.accountDeletion.preview.begin(), review)
            client.account.devices.accept(client.account.devices.begin(), net.dmsg.android.core.AccountDevices(account, "aaaaa-aa", 1u, 1u, "Ready", 1u, listOf(
                net.dmsg.android.core.AccountDevice("aa".repeat(32), "Administrator", listOf("RootManage"), 1u, null, null, true))))
            client.accountDeletion.edit(net.dmsg.android.core.AccountDeletionDraft(account, false))
            client.clearNotice()
        }
        compose.onNodeWithText("Request account deletion").assertIsNotEnabled()
        compose.runOnIdle { client.accountDeletion.preview.accept(client.accountDeletion.preview.begin(), review.copy(channels = emptyList())) }
        compose.onNodeWithText("Request account deletion").assertIsNotEnabled()
        compose.runOnIdle { client.accountDeletion.edit(net.dmsg.android.core.AccountDeletionDraft(account, true)) }
        compose.onNodeWithText("Request account deletion").assertIsEnabled().performClick()
        compose.onNodeWithText("Permanently delete this service account?").assertExists()
        capture("qa-service-deletion-review")
        compose.onNodeWithText("Cancel").performClick()
        assertTrue(client.state.value.unlocked)
        assertNull(client.accountDeletion.status.value()!!.deletion)
        compose.runOnIdle { client.accountDeletion.status.fail(client.accountDeletion.status.begin(), "UNAVAILABLE") }
        compose.onNodeWithText("Request account deletion").assertIsNotEnabled()
    }

    @Test fun walletViewerCannotProposeAndUnverifiedAddressesCannotBeCopied() {
        val wallet = "aaaaa-aa"
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("wallet", wallet)) }
        compose.waitUntil(10_000) { client.wallets.details.state.value is ReadState.Failed }
        compose.runOnIdle {
            client.wallets.details.accept(client.wallets.details.begin(), net.dmsg.android.core.WalletDetails(wallet, "Reviewed wallet", false,
                net.dmsg.android.core.WalletMember("owner", "", "Viewer", "Active"), emptyList(),
                listOf(net.dmsg.android.core.WalletAddress(0u, "unverified-destination", "Account", "Icp", false, "chain_key", false, null)),
                emptyList(), net.dmsg.android.core.WalletPolicy(2u, 2u, kotlinx.serialization.json.JsonObject(emptyMap()))))
            client.wallets.history.accept(client.wallets.history.begin(), net.dmsg.android.core.WalletProposalPage(emptyList(), null))
            client.clearNotice()
        }
        compose.onNodeWithText("Propose transfer").assertDoesNotExist()
        compose.onNodeWithText("Address verification failed").assertExists()
        compose.onNodeWithText("Copy verified address").assertDoesNotExist()
        capture("qa-wallet-viewer")
    }

    @Test fun transferAmountPrecisionRejectsUnreviewedSubmission() {
        val wallet = "aaaaa-aa"
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("wallet-transfer", wallet)) }
        compose.waitUntil(10_000) { client.wallets.assets.state.value is ReadState.Failed && client.wallets.details.state.value is ReadState.Failed }
        compose.runOnIdle {
            client.wallets.details.accept(client.wallets.details.begin(), net.dmsg.android.core.WalletDetails(wallet, "Reviewed wallet", false,
                net.dmsg.android.core.WalletMember("owner", "", "Admin", "Active"), emptyList(),
                listOf(net.dmsg.android.core.WalletAddress(0u, "verified-source", "Account", "Icp", true, "chain_key", false, null)),
                emptyList(), net.dmsg.android.core.WalletPolicy(2u, 2u, kotlinx.serialization.json.JsonObject(emptyMap()))))
            client.wallets.assets.accept(client.wallets.assets.begin(), listOf(net.dmsg.android.core.WalletAsset("icp", "ICP", 8, null)))
            client.wallets.edit(net.dmsg.android.core.WalletTransferDraft(wallet, 0u, "icp", "reviewed-recipient", "1.00000001"))
            client.clearNotice()
        }
        compose.onNodeWithText("100000001").assertExists()
        val input = client.wallets.input(client.wallets.transfers.value.getValue(wallet))!!
        assertEquals("100000001", input.amount)
        assertEquals("reviewed-recipient", input.recipient)
        compose.onNodeWithText("Amount").performTextClearance()
        compose.onNodeWithText("Amount").performTextInput("1.000000001")
        assertNull(client.wallets.input(client.wallets.transfers.value.getValue(wallet)))
        compose.onNodeWithText("Preview transfer").assertIsNotEnabled()
        capture("qa-wallet-exact-amount")
        // No preview means no submission; neither a request journal nor proposal is invented.
        compose.runOnIdle { client.wallets.submitTransfer(wallet) }
        assertNull(client.wallets.submissions.value["transfer:" + wallet])
        assertTrue(runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.pendingWalletProposals().json) as kotlinx.serialization.json.JsonArray }.isEmpty())
    }

    @Test fun emptyWorkspaceExplainsTheNextActionAndLeavesFeedbackOnItsOwnPage() {
        val channel = client.messages
        compose.runOnIdle { client.navigation.open("messages") }
        compose.waitUntil(10_000) { channel.channels.state.value is ReadState.Ready }
        compose.runOnIdle { channel.channels.accept(channel.channels.begin(), emptyList()) }
        compose.onNodeWithText(net.dmsg.android.platform.str(R.string.no_conversations_yet)).assertIsDisplayed()
        capture("qa-messages-empty")
        compose.runOnIdle { client.showError("INVALID_INPUT") }
        compose.onNodeWithText(net.dmsg.android.ui.errorText("INVALID_INPUT")).assertExists()
        compose.onNodeWithContentDescription(net.dmsg.android.platform.str(R.string.text_new_conversation_8687862)).performClick()
        compose.waitUntil(1_500) { compose.onAllNodesWithText(net.dmsg.android.ui.errorText("INVALID_INPUT")).fetchSemanticsNodes().isEmpty() }
        compose.onNodeWithText(net.dmsg.android.platform.str(R.string.text_conversation_name_428c56e)).assertIsDisplayed()
        compose.runOnIdle { client.navigation.open("files") }
        compose.onNodeWithText("Project materials").performClick()
        compose.onNodeWithText(net.dmsg.android.platform.str(R.string.empty_folder)).assertIsDisplayed()
        capture("qa-files-empty")
    }

    @Test fun enteringAPromoCodeRequiresAnEligiblePreviewBeforeRedemption() {
        compose.runOnIdle { client.navigation.open("account"); client.navigation.open("membership") }
        compose.waitUntil(15_000) { client.membership.usage.state.value !is ReadState.Idle && !client.state.value.working("membership:promo") }
        val list = compose.onNodeWithTag("membership-list")
        list.performScrollToNode(hasTestTag("promo-redeem-btn"))
        compose.onNodeWithTag("promo-redeem-btn").assertIsNotEnabled()
        compose.runOnIdle { client.membership.editPromoCode("SAMPLE-CODE") }
        compose.onNodeWithTag("promo-preview-btn").assertIsEnabled()
        compose.onNodeWithTag("promo-redeem-btn").assertIsNotEnabled()
        capture("qa-membership-promo")
        compose.runOnIdle { client.dark(true) }
        capture("qa-membership-promo-dark")
    }

    @Test fun membershipOverviewUsesTheUsageLimitAndKeepsComparisonOnItsOwnPage() {
        val membership = client.membership
        compose.runOnIdle {
            client.navigation.messageScope("email")
            client.navigation.open("account")
            client.navigation.open("membership")
        }
        compose.waitUntil(10_000) { membership.usage.state.value !is ReadState.Idle && client.state.value.operations.none { it.startsWith("membership:") } }
        compose.runOnIdle {
            val mib = 1024uL * 1024uL
            val limits = net.dmsg.android.core.PlanLimits(100uL * mib, 5u, 5u, 2u)
            membership.plan.accept(membership.plan.begin(), net.dmsg.android.core.MembershipPlan("Free", "Free", null, null, limits, null))
            membership.usage.accept(membership.usage.begin(), net.dmsg.android.core.MembershipUsage(
                net.dmsg.android.core.MembershipCloudUsage(25uL * mib, 5uL * mib, 120uL * mib, 2u, 5u),
                net.dmsg.android.core.MembershipExecutionUsage(202611u, 1u, 0u, 1u, ULong.MAX_VALUE), null, null))
        }
        val list = compose.onNodeWithTag("membership-list")
        list.performScrollToNode(hasTestTag("membership-storage-highlight-used"))
        val storage = compose.onNodeWithContentDescription(net.dmsg.android.platform.str(R.string.text_cloud_storage_3a75090))
        assertEquals(0.25f, storage.fetchSemanticsNode().config[androidx.compose.ui.semantics.SemanticsProperties.ProgressBarRangeInfo].current, 0.001f)
        compose.onNodeWithTag("membership-storage-highlight-used").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("membership-storage-highlight-available").performScrollTo().assertIsDisplayed()
        assertTrue(membership.breakdown.state.value is ReadState.Idle)
        list.performScrollToNode(hasText("Free"))
        compose.onNodeWithText("Free").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("plan-card-Free").assertDoesNotExist()
        list.performScrollToNode(hasTestTag("membership-storage-breakdown-toggle"))
        compose.onNodeWithTag("membership-storage-breakdown-toggle").performScrollTo().performClick()
        compose.waitUntil(10_000) { membership.breakdown.state.value !is ReadState.Idle && !client.isWorking("membership:breakdown") }
        compose.runOnIdle {
            val mib = 1024uL * 1024uL
            val links = 3_984_588uL
            val email = 1_363_149uL
            val zero = net.dmsg.android.core.CloudStorageCategory(0uL, 0uL, 0uL)
            membership.breakdown.accept(
                membership.breakdown.begin(),
                net.dmsg.android.core.CloudStorageBreakdown(
                    reserved = 0uL,
                    committed = links + email,
                    storageLimit = 256uL * mib,
                    available = 256uL * mib - links - email,
                    status = "within_limit",
                    backups = zero,
                    links = net.dmsg.android.core.CloudStorageCategory(0uL, links, 3uL),
                    vault = zero,
                    email = net.dmsg.android.core.CloudStorageCategory(0uL, email, 2uL),
                    channels = zero,
                    fileRequests = zero,
                    pendingRelease = zero,
                    other = zero,
                    cleanupErrors = 0uL,
                    reconciled = true,
                ),
            )
        }
        compose.onNodeWithTag("membership-storage-highlight-used").assertTextEquals(
            net.dmsg.android.platform.str(R.string.storage_used_format, fileSize(5_347_737uL)))
        compose.onNodeWithTag("membership-storage-breakdown-row-links").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("membership-storage-breakdown-row-email").performScrollTo().assertIsDisplayed()
        capture("qa-membership-overview")
        compose.runOnIdle { client.dark(true) }
        capture("qa-membership-overview-dark")
        compose.onNodeWithTag("membership-storage-breakdown-row-channels").performScrollTo().performClick()
        compose.runOnIdle { assertEquals(Route("messages"), client.navigation.state.value.current) }
    }

    @Test fun cloudBackupsShowHighlightedStorageAndOnDemandBreakdown() {
        val mib = 1024uL * 1024uL
        val links = 3_984_588uL
        val email = 1_363_149uL
        val zero = net.dmsg.android.core.CloudStorageCategory(0uL, 0uL, 0uL)
        compose.runOnIdle {
            client.dark(false)
            client.navigation.open("files")
            client.navigation.push(Route("cloud-files"))
        }
        compose.waitUntil(10_000) { client.cloudFiles.capacity.state.value !is ReadState.Idle && !client.isWorking("cloud:capacity") }
        compose.runOnIdle {
            client.cloudFiles.inventory.accept(client.cloudFiles.inventory.begin(), net.dmsg.android.core.CloudInventory(emptyList(), true, 1_793_000_100_000uL))
            client.cloudFiles.capacity.accept(client.cloudFiles.capacity.begin(), net.dmsg.android.core.BackupCapacity(100uL * mib, 256uL * mib, 10uL * mib, 0uL, null))
        }
        compose.onNodeWithTag("cloud-files-storage-highlight-used").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("cloud-files-storage-highlight-available").performScrollTo().assertIsDisplayed()
        assertTrue(client.cloudFiles.breakdown.state.value is ReadState.Idle)
        compose.onNodeWithTag("cloud-files-storage-breakdown-toggle").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.cloudFiles.breakdown.state.value !is ReadState.Idle && !client.isWorking("cloud:breakdown") }
        compose.runOnIdle {
            client.cloudFiles.breakdown.accept(
                client.cloudFiles.breakdown.begin(),
                net.dmsg.android.core.CloudStorageBreakdown(
                    reserved = 0uL,
                    committed = links + email,
                    storageLimit = 256uL * mib,
                    available = 256uL * mib - links - email,
                    status = "within_limit",
                    backups = zero,
                    links = net.dmsg.android.core.CloudStorageCategory(0uL, links, 3uL),
                    vault = zero,
                    email = net.dmsg.android.core.CloudStorageCategory(0uL, email, 2uL),
                    channels = zero,
                    fileRequests = zero,
                    pendingRelease = zero,
                    other = zero,
                    cleanupErrors = 0uL,
                    reconciled = true,
                ),
            )
        }
        compose.onNodeWithTag("cloud-files-storage-highlight-used").assertTextEquals(
            net.dmsg.android.platform.str(R.string.storage_used_format, fileSize(links + email)))
        compose.onNodeWithTag("cloud-files-storage-breakdown-row-links").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("cloud-files-storage-breakdown-row-email").performScrollTo().assertIsDisplayed()
        capture("qa-cloud-backups-storage")
        compose.runOnIdle { client.dark(true) }
        capture("qa-cloud-backups-storage-dark")
        compose.onNodeWithTag("cloud-files-storage-breakdown-toggle").performScrollTo().performClick()
        compose.runOnIdle { client.cloudFiles.capacity() }
        compose.waitUntil(10_000) { !client.isWorking("cloud:capacity") }
        compose.runOnIdle { assertTrue(client.cloudFiles.breakdown.state.value is ReadState.Idle) }
    }

    @Test fun searchPrecedesScopeAndReturningKeepsTheOriginalDirectory() {
        compose.onAllNodesWithText("Messages").onLast().performClick()
        val entry = compose.onNodeWithTag("browse-search-entry")
        val email = compose.onNodeWithText("Email")
        assertTrue(entry.getUnclippedBoundsInRoot().bottom <= email.getUnclippedBoundsInRoot().top)
        entry.performClick()
        val editor = compose.onNodeWithTag("browse-search-editor")
        editor.performTextInput("test")
        editor.performImeAction()
        compose.onNodeWithText("All").performClick()
        compose.onNodeWithText("Current").performClick()
        entry.assertTextContains("test")
        compose.onNodeWithTag("browse-cancel").performClick()
        email.performClick()
        compose.onNodeWithText(str(R.string.text_conversations_23a085e)).performClick()
        compose.onAllNodesWithText("Files").onLast().performClick()
        compose.onNodeWithText("Project materials").performClick()
        compose.onNodeWithText("Cloud backups").performClick()
        compose.onNodeWithText("On this device").performClick()
        assertTrue(client.library.folder != "root")
        compose.onNodeWithContentDescription("Sort by").performClick()
        compose.onNodeWithText("Largest").performClick()
        compose.onNodeWithText("Largest").assertIsDisplayed()
    }

    @Test fun membershipKeepsUnverifiedRightsUnknownAndComparesAllFourTiers() {
        // Synthetic display values only; no certified remote entitlement is claimed.
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("membership")) }
        compose.waitUntil(10_000) { client.state.value.operations.none { it.startsWith("membership:") } }
        compose.runOnIdle {
            val limits = net.dmsg.android.core.PlanLimits(100uL * 1024u * 1024u, 2u, 5u, 2u)
            val plan = net.dmsg.android.core.MembershipPlan("Max", "Unverifiable", "Unverifiable", 1u, limits, null)
            client.membership.plan.accept(client.membership.plan.begin(), plan)
            client.membership.usage.accept(client.membership.usage.begin(), net.dmsg.android.core.MembershipUsage(null, null, "UNAVAILABLE", "AUTH_REQUIRED"))
            client.membership.catalog.accept(client.membership.catalog.begin(), net.dmsg.android.core.MembershipCatalog(
                net.dmsg.android.core.membershipTiers.mapIndexed { index, tier -> net.dmsg.android.core.PlanBenefit(tier, limits.copy(storage = limits.storage * (index + 1).toULong(), agentIds = listOf(1uL, 3uL, 5uL, 10uL)[index]), 100uL * 1024u * 1024u, index.toULong() * 10u) }))
            client.clearNotice()
        }
        compose.onNodeWithText("Status needs updating").assertExists()
        compose.onNodeWithText("Some usage is unavailable. Unknown values are not zero.").assertExists()
        capture("qa-membership-unverified")
        compose.onNodeWithTag("membership-list").performScrollToNode(hasText("Compare all plans"))
        compose.onNodeWithText("Compare all plans").performClick()
        compose.onNodeWithTag("membership-list").performScrollToNode(hasTestTag("plan-card-Max"))
        compose.onNodeWithTag("plan-card-Max").assertExists()
        compose.onNode(hasText("Hosted Agent IDs") and hasText("10") and hasAnyAncestor(hasTestTag("plan-card-Max"))).assertExists()
        compose.onAllNodesWithText("Current plan").assertCountEquals(0)
        capture("qa-membership-comparison")
    }

    @Test fun notificationChoicesUseIndependentConsentAndKeepConflictingEdits() {
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("notifications")) }
        compose.waitUntil(10_000) { client.notifications.preferences.state.value is ReadState.Ready }
        assertFalse(client.notifications.draft.value!!.global.enabled)
        assertFalse(client.notifications.draft.value!!.account!!.enabled)
        compose.onNodeWithTag("notification-settings").performScrollToNode(hasTestTag("Enable notifications"))
        compose.onNodeWithTag("Enable notifications").performClick()
        compose.waitUntil(10_000) { !client.state.value.working("notices:save") && client.notifications.preferences.value()?.global?.enabled == true }
        assertFalse(client.notifications.preferences.value()!!.account!!.enabled)
        compose.onNodeWithTag("notification-settings").performScrollToNode(hasTestTag("Notify for this account"))
        compose.onNodeWithTag("Notify for this account").performClick()
        compose.onNodeWithText("Cancel").performClick()
        assertFalse(client.notifications.preferences.value()!!.account!!.enabled)
        compose.onNodeWithTag("Notify for this account").performClick()
        compose.onNodeWithText("Enable for this account").performClick()
        compose.waitUntil(10_000) { client.notifications.preferences.value()?.account?.enabled == true && !client.state.value.working("notices:save") }
        val old = client.notifications.preferences.value()!!
        runBlocking { native.notificationSetGlobal(old.global.revision, old.global.copy(badge = "off").json()) }
        compose.runOnIdle { client.notifications.edit(global = old.global.copy(enabled = false)) }
        compose.waitUntil(10_000) { client.notifications.saveError.value == "VERSION_CONFLICT" && client.notifications.preferences.value()?.global?.badge == "off" }
        assertFalse(client.notifications.draft.value!!.global.enabled)
        compose.onNodeWithTag("notification-settings").performScrollToNode(hasText("Review and retry saved edits"))
        compose.onNodeWithText("Review and retry saved edits").performClick()
        compose.onNodeWithText("Apply").performClick()
        compose.waitUntil(10_000) { !client.state.value.working("notices:save") && client.notifications.saveError.value == null && client.notifications.preferences.value()?.global?.enabled == false }
        val stored = runBlocking { net.dmsg.android.core.parseNoticePreferences(kotlinx.serialization.json.Json.parseToJsonElement(native.notificationPreferences(null).json)) }
        assertFalse(stored.global.enabled); assertTrue(stored.account!!.enabled)
        capture("qa-notification-preferences")
    }

    @Test fun actionCenterShowsOnlyActionableItemsAndSnoozePreservesOpenState() {
        val seeded = runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiReminders().json) as kotlinx.serialization.json.JsonArray }
        val action = net.dmsg.android.core.parseReminder(seeded[0])
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("reminders")) }
        compose.waitUntil(10_000) { client.notifications.reminders.value()?.items?.any { it.id == action.id } == true }
        assertEquals(1, client.notifications.reminders.value()!!.items.size)
        assertEquals(9007199254740993uL, client.notifications.reminders.value()!!.items.single().version)
        compose.onNodeWithText("Recent").assertDoesNotExist()
        compose.onNodeWithText("Mark reminder read").assertDoesNotExist()
        compose.onNodeWithText("Mark reminders for all accounts as read").assertDoesNotExist()
        compose.onNodeWithText("Remind later").performClick()
        compose.onNodeWithText("In 15 minutes").performClick()
        compose.waitUntil(10_000) { client.notifications.reminders.value()?.items?.find { it.id == action.id }?.snoozedUntil != null }
        assertTrue(client.notifications.reminders.value()!!.items.single().open)
        capture("qa-reminders-action")
        compose.runOnIdle { client.dark(true) }
        capture("qa-reminders-action-dark")
        compose.runOnIdle { client.dark(false) }
        compose.onNodeWithTag("reminder-unsnooze").performClick()
        compose.waitUntil(10_000) { client.notifications.reminders.value()?.items?.single()?.snoozedUntil == null }
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked }
        assertNull(client.notifications.reminders.value())
    }

    @Test fun separateVaultDetailAndLockConcealTheDecryptedContent() {
        capture("qa-vault-light")
        compose.onNodeWithText("Studio account").performClick()
        compose.waitUntil(10_000) { client.vault.detail.state.value is ReadState.Ready }
        compose.onNodeWithText("Offline QA fixture · no real credentials").assertExists()
        capture("qa-vault-detail-light")
        compose.runOnIdle { client.dark(true) }
        capture("qa-vault-detail-dark")
        compose.onNodeWithContentDescription("Reveal · Password").performClick()
        compose.waitUntil(10_000) { compose.onAllNodesWithText("Sample-only password").fetchSemanticsNodes().isNotEmpty() }
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.onNodeWithText("Offline QA fixture · no real credentials").assertDoesNotExist()
        compose.onNodeWithText("Studio account").assertDoesNotExist()
        compose.onNodeWithText("Sample-only password").assertDoesNotExist()
        assertEquals("locked", runBlocking { native.sessionState() }.state)
    }

    @Test fun queuedTransferSupersedesAnOutstandingIdleRead() {
        compose.waitUntil(10_000) { client.fileWork.jobs.value()?.isEmpty() == true }
        compose.runOnIdle {
            client.perform<Unit>({ kotlinx.coroutines.awaitCancellation() }, key = "files:jobs", replace = true, quiet = true)
            assertTrue(client.isWorking("files:jobs"))
            client.fileWork.queued()
            assertTrue(client.fileWork.jobs.state.value is ReadState.Loading)
        }
        compose.waitUntil(10_000) { !client.isWorking("files:jobs") }
        assertTrue(client.fileWork.jobs.state.value is ReadState.Empty)
    }

    @Test fun automaticReadsAndTransferPollingDoNotExtendTheIdleUnlockWindow() {
        compose.runOnIdle { client.activity(); uptime += 14 * 60_000L + 30_000 }
        var read = false
        compose.runOnIdle { client.perform({ it.accounts() }, key = "test:automatic-read", quiet = true) { read = true } }
        compose.waitUntil(10_000) { read }
        val clipboard = InstrumentationRegistry.getInstrumentation().targetContext.getSystemService(android.content.ClipboardManager::class.java)
        compose.runOnIdle {
            client.clipboard.copy("fixture-only clipboard")
            assertEquals("fixture-only clipboard", clipboard.primaryClip?.getItemAt(0)?.text)
            uptime += 30_001
            client.checkInactivity()
            assertFalse(clipboard.hasPrimaryClip())
        }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertEquals("locked", runBlocking { native.sessionState() }.state)
    }

    @Test fun operationTimeoutAllowsAnImmediateRetryWithTheSameKey() {
        var result: String? = null
        var error: String? = null
        compose.runOnIdle {
            client.perform({ kotlinx.coroutines.withTimeout(10) { kotlinx.coroutines.delay(500) } }, key = "test:retry", quiet = true, onError = { code ->
                error = code
                client.perform({ "second" }, key = "test:retry") { result = it }
            })
        }
        compose.waitUntil(10_000) { result == "second" }
        assertEquals("TIMEOUT", error)
    }

    @Test fun openingAWorkspaceLinkAtColdStartKeepsTheSavedLockAndAppearanceSettings() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val preferences = File(net.dmsg.android.platform.PrivateFiles(app).root, "preferences.json")
        fun saved() = org.json.JSONObject(preferences.readText())
        compose.runOnIdle { client.immediateLock(true); client.dark(true) }
        compose.waitUntil(10_000) { preferences.isFile && saved().optString("appearance") == "dark" && saved().optBoolean("immediate_lock") }
        runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        compose.runOnUiThread {
            client = ClientController(app) { paths, platform ->
                MobileEngine.reopenUiFixture(directory.path, paths.staging.path, platform).also { native = it; it.lockNow() }
            }
            client.requestWorkspace(net.dmsg.android.core.WorkspaceLink("files"))
            uiVersion++
            client.start()
        }
        compose.waitUntil(15_000) { client.state.value.session?.state == "locked" && saved().optString("pending_workspace") == "dmsg://open/files" }
        val persisted = saved()
        assertEquals("dark", persisted.getString("appearance"))
        assertTrue(persisted.getBoolean("immediate_lock"))
    }

    @Test fun discardingFeedbackCancelsItsDelayedSave() {
        compose.runOnIdle { client.feedback.load() }
        compose.waitUntil(10_000) { client.feedback.draft.value != null }
        compose.runOnIdle { client.feedback.update(client.feedback.draft.value!!.copy(text = "First draft")) }
        compose.waitUntil(10_000) { client.feedback.report.value()?.text == "First draft" }
        val draft = client.feedback.draft.value!!
        compose.runOnIdle {
            client.feedback.update(draft.copy(text = "Discard this edit"))
            client.feedback.discard()
            assertFalse(client.isWorking("feedback:save"))
        }
        compose.waitUntil(10_000) { client.feedback.draft.value?.let { it.id != draft.id } == true }
        assertNull(runBlocking { net.dmsg.android.core.parseFeedback(native.feedback().decode()) })
    }

    @Test fun feedbackCannotSendAReportThatReplacedTheReviewedDraft() {
        compose.runOnIdle { client.feedback.load() }
        compose.waitUntil(10_000) { client.feedback.draft.value != null }
        compose.runOnIdle { client.feedback.update(client.feedback.draft.value!!.copy(text = "Reviewed report")) }
        compose.waitUntil(10_000) { client.feedback.report.value()?.text == "Reviewed report" }
        val reviewed = client.feedback.report.value()!!
        val other = net.dmsg.core.FeedbackDraftInput(net.dmsg.android.core.requestId(), 0u, "Different report", "", emptyList())
        runBlocking { native.clearFeedback(reviewed.id, reviewed.revision); native.saveFeedback(other) }
        compose.runOnIdle { client.feedback.send() }
        compose.waitUntil(10_000) { client.feedback.report.value()?.id == other.id }
        assertEquals("draft", client.feedback.report.value()?.state)
    }

    @Test fun cloudInventoryAndVerificationProgressRemainDistinctFromCompletedTransfers() {
        // Synthetic display states only. No remote upload/download is claimed here.
        compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("cloud-files")) }
        compose.waitUntil(10_000) { !client.state.value.operations.any { it.startsWith("cloud:list:") } }
        compose.runOnIdle {
            client.cloudFiles.inventory.accept(client.cloudFiles.inventory.begin(), net.dmsg.android.core.CloudInventory(listOf(
                net.dmsg.android.core.CloudBackup("qa-cloud", "file-one", "version-one", "Design archive.zip", listOf("Studio"), 42uL * 1024u * 1024u,
                    "application/zip", "01".repeat(32), "Other authorized device", 4u, null, 1_800_000_000_000u, 44uL * 1024u * 1024u, false, false),
                net.dmsg.android.core.CloudBackup("qa-locked-cloud", null, null, null, emptyList(), null, null, null,
                    "Other authorized device", 3u, null, 1_800_000_000_000u, 18uL * 1024u * 1024u, true, false)
            ), true, 1_800_000_000_000u))
            client.clearNotice()
        }
        compose.onNodeWithText("Design archive.zip").assertExists()
        capture("qa-cloud-inventory")
        compose.onNodeWithText("Encrypted backup").performClick()
        compose.onNodeWithText("Synchronize the account to obtain the content key before restoring this copy.").assertExists()
        compose.onNodeWithText("Restore this copy").assertDoesNotExist()
        capture("qa-cloud-missing-key")
        compose.runOnIdle { client.fileWork.pause(); client.navigation.push(net.dmsg.android.core.Route("file-transfers")) }
        compose.waitUntil(10_000) { !client.state.value.working("files:jobs") }
        compose.runOnIdle {
            client.fileWork.stop()
            client.clearNotice()
            client.fileWork.jobs.accept(client.fileWork.jobs.begin(), listOf(net.dmsg.android.core.DurableFileJob(
                "qa-download", "download", "Design archive.zip", null, null, "verifying", 42u, 42u, 42uL * 1024u * 1024u, 42uL * 1024u * 1024u, null, null)))
        }
        compose.onNodeWithText("Restore · Verifying all contents").assertExists()
        compose.onNodeWithText("Verified and complete").assertDoesNotExist()
        capture("qa-file-verifying")
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/version-fixture/" + UUID.randomUUID() + ".txt")
        source.parentFile!!.mkdirs(); source.writeText("Version navigation fixture, no personal content")
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); client.transfers.importResult(uri) }
        compose.waitUntil(15_000) { client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } }
        source.delete()
        val local = runBlocking { net.dmsg.android.core.parseFiles(native.files("root").json).second.single() }
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("files", id = local.id, revision = "missing-version")) }
        compose.waitUntil(10_000) { client.library.detail.state.value is ReadState.Ready }
        compose.onNodeWithText("The requested version is unavailable on this device. Choose another version explicitly.").assertExists()
        compose.onNodeWithText("Share to another app").assertDoesNotExist()
        capture("qa-file-version-missing")
        compose.onNodeWithText("View the current version").performClick()
        compose.onNodeWithText(local.name).assertExists()
    }

    @Test fun fileLinkReviewDefaultsToAnonymousAndRetriesOneFixedVersion() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/link-fixture/Reviewed version.txt")
        source.parentFile!!.mkdirs(); source.writeText("Public QA sample for fixed-version sharing")
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); client.transfers.importResult(uri) }
        compose.waitUntil(15_000) { client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } }
        source.delete()
        val file = runBlocking { net.dmsg.android.core.parseFiles(native.files("root").json).second.single() }
        compose.runOnIdle { client.clearNotice(); client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("file-link-compose", id = file.id, revision = file.version)) }
        compose.waitUntil(10_000) { client.fileLinks.target.state.value is ReadState.Ready }
        compose.onNodeWithTag("file-link-profile").performScrollTo().assertIsOff()
        capture("qa-file-link-privacy")
        compose.onNodeWithText("Optional password").performScrollTo().performTextInput("QA-only optional password")
        compose.onNodeWithText("Share by link").assertIsDisplayed()
        compose.waitUntil(5_000) { compose.onNodeWithText("Optional password").isDisplayed() }
        capture("qa-file-link-compose")
        compose.runOnIdle { client.fileLinks.create() }
        compose.waitUntil(20_000) { client.fileLinks.intents.value()?.size == 1 && !client.state.value.operations.any { it.startsWith("links:run:") || it == "links:prepare" } }
        val original = client.fileLinks.intents.value()!!.single()
        assertEquals(file.version, original.version); assertFalse(original.showProfile); assertTrue(original.password)
        assertEquals("", client.fileLinks.draft.value.password)
        compose.runOnIdle { client.clearNotice(); client.fileLinks.resume(original.id) }
        compose.waitUntil(20_000) { !client.state.value.working("links:run:${original.id}") }
        val persisted = runBlocking { native.fileLinkIntents().json }
        val rows = kotlinx.serialization.json.Json.parseToJsonElement(persisted) as kotlinx.serialization.json.JsonArray
        assertEquals(1, rows.size)
        assertEquals(original.id, net.dmsg.android.core.parseFileLinkIntent(rows.single()).id)
        assertFalse(persisted.contains("QA-only optional password"))
        compose.runOnIdle { client.clearNotice() }
        capture("qa-file-link-original-task")
    }

    @Test fun requestBatchRetriesOriginalRecipientsAndKeepsUnpublishedKeysPrivate() {
        compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("file-request-compose")) }
        compose.onNodeWithText("What do you need?").performTextInput("Signed project documents")
        compose.onNodeWithText("Instructions (optional)").performTextInput("Upload the signed copy, please.")
        compose.onNodeWithText("Who is it for? (optional)").performTextInput("Ada\nLee")
        capture("qa-file-request-compose")
        compose.runOnIdle { client.fileRequests.create() }
        compose.waitUntil(20_000) { client.fileRequests.intents.value()?.size == 2 && !client.state.value.working("requests:prepare") && !client.state.value.working("requests:publish") }
        val original = client.fileRequests.intents.value()!!
        val batch = original.first().batch
        assertEquals(setOf("Ada", "Lee"), original.map { it.label }.toSet())
        assertTrue(original.all { it.batch == batch && it.link == null })
        compose.runOnIdle { client.clearNotice(); client.fileRequests.resumeBatch(batch) }
        compose.waitUntil(20_000) { !client.state.value.working("requests:publish") }
        val persisted = runBlocking { native.fileRequestIntents().json }
        val rows = (kotlinx.serialization.json.Json.parseToJsonElement(persisted) as kotlinx.serialization.json.JsonArray).map { net.dmsg.android.core.parseFileRequestIntent(it) }
        assertEquals(original.map { it.id }.toSet(), rows.map { it.id }.toSet())
        assertFalse(persisted.contains("hpke_seed")); assertFalse(persisted.contains("page_key"))
        compose.runOnIdle { client.clearNotice() }
        capture("qa-file-request-original-batch")
    }

    @Test fun receivedFileStatesNeverAutomaticallyImportAndDowngradeKeepsSaveAvailable() {
        // Display fixtures only: no remote receipt, download or deletion is claimed.
        val before = runBlocking { native.files("root").json }
        compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("file-requests")) }
        compose.waitUntil(10_000) { !client.state.value.operations.any { it.startsWith("requests:list:") || it == "cloud:capacity" } }
        val id = "ca".repeat(32)
        val now = System.currentTimeMillis().toULong()
        val request = net.dmsg.android.core.FileRequest(id, "https://dmsg.net/r/qa-only#synthetic", "Project delivery", "One link per collaborator", "Ada", now + 14uL * 86_400_000u, 500uL * 1024u * 1024u, now, "paused", 3u, 900u, true, now)
        compose.runOnIdle {
            client.fileRequests.links.accept(client.fileRequests.links.begin(), listOf(request))
            client.cloudFiles.capacity.accept(client.cloudFiles.capacity.begin(), net.dmsg.android.core.BackupCapacity(100uL * 1024u * 1024u, 1_000_000u, 900u, 0u, 0u))
            client.clearNotice()
        }
        compose.onNodeWithText("New collection link").assertIsNotEnabled()
        compose.onNodeWithText("Project delivery").performClick()
        compose.waitUntil(10_000) { !client.state.value.working("requests:files") }
        val incoming = net.dmsg.android.core.ReceivedFile("cb".repeat(32), id, "received", "Signed agreement.pdf", "application/pdf", 300u, "Ada", "Please review", null, now, 320u, null)
        compose.runOnIdle {
            client.fileRequests.received.accept(client.fileRequests.received.begin(), net.dmsg.android.core.FileRequestsCoordinator.Received(id, listOf(incoming,
                incoming.copy(id = "cc".repeat(32), state = "unreadable", name = null, mime = null, size = null, senderName = null, senderNote = null),
                incoming.copy(id = "cd".repeat(32), state = "withdrawn", name = "Withdrawn draft.pdf"))))
            client.clearNotice()
        }
        compose.onNodeWithText("Save to library").performScrollTo().assertIsEnabled()
        capture("qa-file-request-received")
        compose.onNodeWithText("Save to library").performClick()
        compose.onNodeWithText("Save into folder").assertExists()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(before, runBlocking { native.files("root").json })
        assertTrue(client.fileRequests.saving.value.isEmpty())
    }

    @Test fun multipleAttachmentsStayInTheDraftThenQueueTogetherWithoutErasingNewTyping() {
        val channel = "ab".repeat(32)
        compose.runOnIdle { client.navigation.open("messages"); client.navigation.select(channel) }
        compose.waitUntil(10_000) { client.messages.draftsReady.value }
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val sources = listOf("First attachment.txt", "Second attachment.txt").map { name ->
            File(app.cacheDir, "dmsg-shared/composer-${UUID.randomUUID()}/$name").apply { parentFile!!.mkdirs(); writeText("Synthetic attachment contents") }
        }
        val uris = sources.map { androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", it) }
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root", channel)); client.transfers.importResults(uris) }
        compose.waitUntil(15_000) { client.messages.composer(channel).attachments.size == 2 && client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } }
        sources.forEach(File::delete)
        assertTrue(runBlocking { native.outbox(channel).items }.isEmpty())
        compose.onNode(hasSetTextAction() and hasText("Continue the conversation")).performTextReplacement("Review both files before Friday.")
        compose.waitUntil(10_000) { runBlocking { native.messageComposers().json }.contains("Review both files before Friday.") }
        val before = client.messages.composer(channel)
        assertEquals(2, before.attachments.size)
        compose.runOnIdle { client.navigation.open("files"); client.navigation.open("messages"); client.clearNotice() }
        assertEquals(before, client.messages.composer(channel))
        capture("qa-message-multiple-attachments")
        compose.runOnIdle {
            client.messages.send(channel)
            client.messages.edit(channel, before.copy(text = "Next draft while the queue commits"))
        }
        compose.waitUntil(20_000) { !client.state.value.working("message:queue:$channel") && client.messages.composer(channel).attachments.isEmpty() }
        val queued = runBlocking { native.outbox(channel).items }
        assertEquals(2, queued.size)
        assertEquals("Review both files before Friday.", queued[0].text)
        assertTrue(queued[1].text.isEmpty())
        assertEquals(listOf("First attachment.txt", "Second attachment.txt"), queued.map { it.attachmentName })
        assertEquals("Next draft while the queue commits", client.messages.composer(channel).text)
        compose.waitUntil(10_000) { runBlocking { native.messageComposers().json }.contains("Next draft while the queue commits") }
        compose.runOnIdle { client.clearNotice() }
        capture("qa-message-persistent-outbox")
    }

    @Test fun lockingRevokesAndDeletesAnUnfinishedCameraCapture() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val paths = net.dmsg.android.platform.PrivateFiles(app)
        val owner = checkNotNull(client.state.value.session?.account)
        assertTrue(runCatching { runBlocking { paths.stage(android.net.Uri.fromFile(File(app.filesDir, "private-file")), owner) { true } } }.isFailure)
        lateinit var uri: android.net.Uri
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); uri = checkNotNull(client.transfers.beginCapture()) }
        val image = Bitmap.createBitmap(4, 4, Bitmap.Config.ARGB_8888)
        checkNotNull(app.contentResolver.openOutputStream(uri)).use { image.compress(Bitmap.CompressFormat.JPEG, 90, it) }; image.recycle()
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertTrue(runCatching { app.contentResolver.openInputStream(uri)?.use { it.read() } }.isFailure)
        compose.runOnIdle { client.transfers.captureResult(true) }
        assertTrue(client.transfers.tasks.value.isEmpty())
    }

    @Test fun documentPickerCancellationReturnsThroughThePrivacyCover() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        compose.runOnIdle { client.navigation.open("files") }
        compose.waitUntil(10_000) { client.library.listing.value()?.folder == "root" }
        capture("qa-file-picker-launch")
        compose.onNodeWithContentDescription("Import files").performClick()
        compose.onNodeWithText("Choose documents").performClick()
        compose.waitUntil(10_000) { instrumentation.uiAutomation.rootInActiveWindow?.packageName?.toString()?.contains("documentsui") == true }
        compose.runOnUiThread { client.background() }
        assertTrue(client.state.value.concealed)
        assertNotNull(client.transfers.pendingImportStamp())
        assertTrue(instrumentation.uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK))
        instrumentation.waitForIdleSync()
        compose.runOnUiThread { client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.concealed && client.transfers.pendingImportStamp() == null }
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); client.transfers.importResult(null) }
    }

    private fun previewVerifiedFile(file: net.dmsg.android.core.LibraryFile) {
        compose.runOnIdle { client.clearNotice(); client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("files", id = file.id)) }
        compose.waitUntil(10_000) { client.library.detail.value()?.file?.id == file.id }
        compose.onNodeWithText(str(R.string.text_preview_verified_contents_49f2c13)).performScrollTo().performClick()
    }

    @Test fun previewAndExportRequireTheCompleteVerifiedFileAndClearOnLock() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/preview-${UUID.randomUUID()}/Review notes.txt")
        val content = "Only verified file contents appear here.\n中文与 emoji 🧪 remain intact."
        source.parentFile!!.mkdirs(); source.writeText(content)
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); client.transfers.importResult(uri) }
        compose.waitUntil(15_000) { client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } }
        source.delete()
        val file = runBlocking { net.dmsg.android.core.parseFiles(native.files("root").json).second.single() }
        previewVerifiedFile(file)
        compose.waitUntil(10_000) { client.fullscreenPreview.session.value?.content is net.dmsg.android.core.LoadedPreviewContent.Text }
        compose.onNodeWithText(content).assertIsDisplayed()
        capture("qa-file-verified-text")
        compose.onNodeWithTag("preview-actions").performClick()
        compose.onNode(hasText(str(R.string.text_copy_d6e9651)) and hasAnyAncestor(isPopup())).performClick()
        val clipboard = app.getSystemService(android.content.ClipboardManager::class.java)
        compose.runOnIdle {
            assertEquals(content, clipboard.primaryClip?.getItemAt(0)?.text)
            assertTrue(clipboard.primaryClipDescription?.extras?.getBoolean(android.content.ClipDescription.EXTRA_IS_SENSITIVE) == true)
        }
        val target = File(app.cacheDir, "dmsg-shared/export-${UUID.randomUUID()}/Saved copy.txt")
        target.parentFile!!.mkdirs(); target.createNewFile()
        val destination = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", target)
        compose.runOnIdle { assertTrue(client.transfers.beginExport(file)); client.transfers.exportResult(destination) }
        compose.waitUntil(10_000) { client.transfers.tasks.value["file:export:${file.id}"]?.phase == "done" }
        assertEquals(content, target.readText())
        val blob = directory.walkTopDown().filter { it.isFile && it.name.matches(Regex("[0-9a-f]{64}")) && it.parentFile?.parentFile?.name == "blobs" }.single()
        val original = blob.readBytes()
        blob.writeBytes(original.copyOf().apply { this[0] = (this[0].toInt() xor 64).toByte() })
        compose.runOnIdle { client.fullscreenPreview.retry() }
        compose.waitUntil(10_000) { client.fullscreenPreview.session.value?.content is net.dmsg.android.core.LoadedPreviewContent.Failed }
        compose.onNodeWithText(content).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.text_retry_563171c)).assertIsDisplayed()
        capture("qa-file-verification-failed")
        blob.writeBytes(original)
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertNull(client.fullscreenPreview.session.value)
    }

    @Test fun verifiedImagePreviewRespectsOrientationAndBoundsItsBitmap() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/preview-${UUID.randomUUID()}/Reference image.jpg")
        source.parentFile!!.mkdirs()
        val image = Bitmap.createBitmap(3200, 1600, Bitmap.Config.ARGB_8888)
        val canvas = android.graphics.Canvas(image)
        canvas.drawColor(android.graphics.Color.rgb(245, 247, 239))
        val paint = android.graphics.Paint().apply { color = android.graphics.Color.rgb(49, 91, 64) }
        canvas.drawRoundRect(300f, 300f, 2900f, 1300f, 100f, 100f, paint)
        source.outputStream().use { image.compress(Bitmap.CompressFormat.JPEG, 90, it) }; image.recycle()
        android.media.ExifInterface(source).apply {
            setAttribute(android.media.ExifInterface.TAG_ORIENTATION, android.media.ExifInterface.ORIENTATION_ROTATE_90.toString())
            saveAttributes()
        }
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { assertTrue(client.transfers.beginImport("root")); client.transfers.importResult(uri) }
        compose.waitUntil(15_000) { client.transfers.tasks.value.values.any { it.kind == "import" && it.phase == "done" } }
        val file = runBlocking { net.dmsg.android.core.parseFiles(native.files("root").json).second.single() }
        previewVerifiedFile(file)
        compose.waitUntil(10_000) { client.fullscreenPreview.session.value?.content is net.dmsg.android.core.LoadedPreviewContent.Image }
        val bitmap = (client.fullscreenPreview.session.value!!.content as net.dmsg.android.core.LoadedPreviewContent.Image).bitmap
        assertEquals(1280 to 2560, bitmap.width to bitmap.height)
        capture("qa-file-verified-image")
        source.delete()
    }

    @Test fun fileMetadataConflictsKeepInputAndHistoryUsesItsOwnMediaType() {
        val detail = runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiFileHistory().json)) }
        val id = detail.file.id
        val original = detail.versions.first { !it.current }
        assertEquals("text/plain", original.mime)
        assertEquals("image/png", detail.file.mime)
        compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("files", id = id)) }
        compose.waitUntil(10_000) { client.library.detail.value()?.file?.id == id }
        compose.onNodeWithText("Edit notes, tags and favorite").performScrollTo().performClick()
        compose.onNodeWithText("Note", substring = false).performTextInput("My reviewed note")
        runBlocking { native.updateFileMetadata(id, net.dmsg.core.FileMetadata(emptyList(), "", false), net.dmsg.core.FileMetadata(listOf("added elsewhere"), "Concurrent stored note", true)) }
        compose.onNodeWithText("Save", substring = false).performClick()
        compose.waitUntil(10_000) { client.library.editorError.value == "VERSION_CONFLICT" && client.library.detail.value()?.file?.note == "Concurrent stored note" }
        compose.onNodeWithText("My reviewed note").assertExists()
        compose.onNodeWithText("Use my edits after reviewing this update").performScrollTo().performClick()
        compose.onNodeWithText("Save", substring = false).performClick()
        compose.waitUntil(10_000) { client.library.editor.value == null && client.library.detail.value()?.file?.note == "My reviewed note" }
        assertEquals(listOf("added elsewhere"), client.library.detail.value()!!.file.tags)
        assertTrue(client.library.detail.value()!!.file.starred)
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("files", id = id, revision = original.id)) }
        compose.onNodeWithText("Make this the current version").performScrollTo().assertExists()
        capture("qa-file-version-review")
        compose.onNodeWithText("Make this the current version").performClick()
        compose.onNodeWithText("Confirm").performClick()
        compose.waitUntil(10_000) { client.library.detail.value()?.file?.version == original.id }
        assertEquals("text/plain", client.library.detail.value()!!.file.mime)
        compose.onNodeWithText("Preview verified contents").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.fullscreenPreview.session.value?.content is net.dmsg.android.core.LoadedPreviewContent.Text }
        assertEquals("$id@${original.id}", client.fullscreenPreview.session.value!!.activeId)
        compose.onNodeWithText("Original reviewed text version").assertIsDisplayed()
    }

    @Test fun batchFileActionsKeepFailuresSelectedAndPurgeOnlyTrashedFiles() {
        val detail = runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiFileHistory().json)) }
        val id = detail.file.id
        val folder = runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.createFolder("root", "Batch target").json) as kotlinx.serialization.json.JsonObject }
        val folderId = (folder["id"] as kotlinx.serialization.json.JsonPrimitive).content
        compose.runOnIdle { client.navigation.open("files"); client.library.browse("root") }
        compose.waitUntil(10_000) { client.library.listing.value()?.files?.any { it.id == id } == true }
        compose.runOnIdle {
            client.library.choose(id); client.library.choose(folderId)
            client.library.batch("move", listOf(net.dmsg.android.core.FileActionTarget(id, detail.file.name, false), net.dmsg.android.core.FileActionTarget(folderId, "Batch target", true)), folderId)
        }
        compose.waitUntil(10_000) { !client.state.value.working("files:batch") && client.library.results.value.size == 2 }
        assertNull(client.library.results.value.first { it.id == id }.error)
        assertNotNull(client.library.results.value.first { it.id == folderId }.error)
        assertTrue(folderId in client.library.selection.value)
        val moved = runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.fileDetails(id).json)) }
        assertEquals(folderId, moved.file.folder)
        assertTrue(runCatching { runBlocking { native.purgeFile(folderId) } }.isFailure)
        compose.runOnIdle { client.library.clearSelection(); client.library.batch("trash", listOf(net.dmsg.android.core.FileActionTarget(folderId, "Batch target", true))) }
        compose.waitUntil(10_000) { !client.state.value.working("files:batch") }
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("file-trash")) }
        compose.waitUntil(10_000) { client.library.listing.value()?.trash == true && client.library.listing.value()?.folders?.any { it.id == folderId } == true }
        capture("qa-file-trash-risk")
        compose.onNodeWithText("Empty local trash").performScrollTo().performClick()
        compose.onNodeWithText("Delete permanently").performClick()
        compose.waitUntil(10_000) { !client.state.value.working("files:batch") && client.library.results.value.any { it.id == folderId && it.action == "purge" && it.error == null } }
        assertTrue(runCatching { runBlocking { native.fileDetails(id) } }.isFailure)
        compose.onNodeWithText("Review operation results").performScrollTo().performClick()
        compose.onNodeWithText("Operation results").assertExists()
    }

    @Test fun aSavedMessageAttachmentUsesItsLocalVerifiedCopyWithoutDownloading() {
        // Message metadata is synthetic; image import, local lookup and preview use the core.
        val seeded = runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiReceivedFile().json) as kotlinx.serialization.json.JsonObject }
        val channel = (seeded["channel"] as kotlinx.serialization.json.JsonPrimitive).content
        val id = (seeded["file"] as kotlinx.serialization.json.JsonPrimitive).content
        compose.runOnIdle { client.navigation.open("messages"); client.navigation.select(channel) }
        compose.waitUntil(10_000) { client.messageAttachments.states.value["$channel:1"]?.file?.id == id }
        compose.onNodeWithText("Local copy saved to Files").assertExists()
        assertFalse(client.state.value.operations.any { it.startsWith("message:file-save:") })
        capture("qa-message-saved-attachment")
        val message = compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsActions.OnLongClick) and hasText("Local copy saved to Files"))
        compose.onRoot().performKeyInput { pressKey(Key.Tab) }
        message.performSemanticsAction(SemanticsActions.RequestFocus) { it() }
        message.assertIsFocused().performKeyInput { pressKey(Key.Enter) }
        compose.onNodeWithText("Report message").assertIsDisplayed()
        assertTrue(InstrumentationRegistry.getInstrumentation().uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK))
        compose.onNodeWithText("Preview", substring = false).performScrollTo().performClick()
        compose.waitUntil(10_000) { client.fullscreenPreview.session.value?.content is net.dmsg.android.core.LoadedPreviewContent.Image }
        compose.onNodeWithContentDescription("Close").assertExists()
    }

    @Test fun freshWorkspaceRestoresTheEncryptedMailEditor() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val composer = net.dmsg.android.core.MailComposition(to = "peer@example.test", key = "reply:original",
            inReplyTo = "message-id", threadId = "thread")
        val draft = net.dmsg.android.core.MailDraft(to = composer.to, bcc = "private@example.test", subject = "Agenda",
            body = "Last paragraph before locking.", attachments = listOf(net.dmsg.android.core.EmailLibraryAttachment("file", "v1", "notes.txt", 54u)))
        compose.runOnIdle { client.email.editors.open(composer) }
        compose.waitUntil(10_000) { client.email.editors.composition.value == composer }
        compose.runOnIdle { client.email.editors.edit(composer.key, draft); client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        assertNull(client.email.editors.composition.value)
        assertNull(client.email.editors.draft(composer.key))
        runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        compose.runOnUiThread {
            client = ClientController(app, uptime = { uptime }) { paths, platform ->
                MobileEngine.reopenUiFixture(directory.path, paths.staging.path, platform).also { native = it }
            }
            uiVersion++
            client.start()
        }
        compose.waitUntil(15_000) { client.state.value.unlocked && client.email.editors.composition.value == composer }
        assertEquals(draft, client.email.editors.draft(composer.key))
        compose.onNodeWithTag("mail-subject").assertTextContains("Agenda")
        compose.onNodeWithTag("mail-body").assertTextContains(draft.body)
    }

    @Test fun savedLetterDraftOpensInTheEmailComposer() {
        val id = net.dmsg.android.core.requestId()
        val text = "Last authored line · 中文 🧪"
        compose.runOnIdle {
            client.letters.update(net.dmsg.android.core.LetterDraft(id, recipient = "040g2081040g2081040g", text = text))
        }
        compose.waitUntil(10_000) { client.letters.pending().isEmpty() }
        compose.runOnIdle {
            client.navigation.messageScope("email")
            client.navigation.push(net.dmsg.android.core.Route("email-draft", id = id))
        }
        compose.onNode(hasSetTextAction() and hasText(text)).assertExists()
        compose.onNode(hasSetTextAction() and hasText("040g2081040g2081040g")).assertExists()
    }

    @Test fun qrAcceptsOnlyTheChosenSourceAndDeliversItsResultOnce() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val file = File(app.cacheDir, "dmsg-shared/qr-fixture/" + UUID.randomUUID() + ".png")
        file.parentFile!!.mkdirs()
        val text = "Offline QR fixture"
        file.writeBytes(android.util.Base64.decode(net.dmsg.core.qrPng(text).substringAfter(','), android.util.Base64.DEFAULT))
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", file)
        val qr = client.qr
        try {
            compose.runOnIdle {
                qr.open("old")
                val old = (qr.state.value as QrRequest).id
                assertTrue(qr.chooseImage(old))
                qr.open("current")
                val current = (qr.state.value as QrRequest).id
                assertTrue(qr.chooseImage(current))
                qr.image(app, old, null)
                qr.cameraResult(current, "late frame")
                assertEquals(QrStep.PICKING_IMAGE, (qr.state.value as QrRequest).step)
                qr.image(app, current, uri)
                qr.cameraResult(old, "old scan")
                qr.image(app, current, null)
            }
            compose.waitUntil(10_000) { qr.state.value.result?.text == text }
            compose.runOnIdle {
                assertNull(qr.consume("old"))
                assertEquals(text, qr.consume("current"))
                assertNull(qr.consume("current"))
                qr.open("camera")
                val current = (qr.state.value as QrRequest).id
                qr.permission(current)
                qr.cameraResult(current, "camera frame")
                assertEquals("camera frame", qr.consume("camera"))
                qr.open("cancel")
                val cancelled = (qr.state.value as QrRequest).id
                assertTrue(qr.chooseImage(cancelled))
                qr.image(app, cancelled, null)
                assertEquals(QrState.Idle, qr.state.value)
            }
            java.io.RandomAccessFile(file, "rw").use { it.setLength(8L * 1024 * 1024 + 1) }
            compose.runOnIdle {
                qr.open("large")
                val current = (qr.state.value as QrRequest).id
                assertTrue(qr.chooseImage(current))
                qr.image(app, current, uri)
            }
            compose.waitUntil(10_000) { qr.state.value == QrState.Idle && client.state.value.error == "FILE_LIMIT" }
        } finally { file.delete() }
    }

    @Test fun enrollmentReviewTakesOneRequestAndKeepsTheDeviceIdOutOfTextEntry() {
        compose.runOnIdle { client.navigation.open("key-enrollment") }
        compose.onNodeWithText("Device request").assertIsDisplayed()
        compose.onNodeWithText("Scan device request").assertIsDisplayed()
        compose.onNodeWithText("Review request").assertIsNotEnabled()
        compose.onAllNodes(hasSetTextAction()).assertCountEquals(1)
        compose.onNodeWithText("Device request").performTextInput("unsigned request")
        compose.onNodeWithText("Review request").assertIsEnabled()
        assertTrue(client.approvals.receipts.value.isEmpty())
    }

    @Test fun deniedCameraRetainsPasteAndDoesNotCreateAnApproval() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        instrumentation.uiAutomation.serviceInfo = instrumentation.uiAutomation.serviceInfo.apply {
            flags = flags or android.accessibilityservice.AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
        }
        instrumentation.uiAutomation.revokeRuntimePermission(app.packageName, android.Manifest.permission.CAMERA)
        android.os.ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand(
            "pm clear-permission-flags " + app.packageName + " android.permission.CAMERA user-set user-fixed"
        )).use { it.readBytes() }
        compose.runOnIdle { client.navigation.open("pair-approve") }
        compose.onNodeWithText("Scan device request").performClick()
        // Advance Compose's test clock so the scanner's LaunchedEffect requests permission
        // before polling the separate system window.
        compose.waitForIdle()
        instrumentation.uiAutomation.waitForIdle(200, 5000)
        val deadline = android.os.SystemClock.elapsedRealtime() + 8000
        var deniedBySystem = false
        var denyRequested = false
        while (android.os.SystemClock.elapsedRealtime() < deadline) {
            fun denied(node: android.view.accessibility.AccessibilityNodeInfo?): Boolean {
                node ?: return false
                val id = node.viewIdResourceName?.substringAfter(":id/")
                if (id == "permission_deny_button" || id == "permission_deny_and_dont_ask_again_button")
                    return node.isEnabled && node.isVisibleToUser && node.performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK)
                for (i in 0 until node.childCount) if (denied(node.getChild(i))) return true
                return false
            }
            val root = instrumentation.uiAutomation.rootInActiveWindow
            val owner = root?.packageName?.toString()
            if (denyRequested && owner == app.packageName &&
                app.checkSelfPermission(android.Manifest.permission.CAMERA) == android.content.pm.PackageManager.PERMISSION_DENIED) {
                deniedBySystem = true
                break
            }
            if (owner != null && owner != app.packageName && owner != instrumentation.context.packageName && denied(root)) denyRequested = true
            Thread.sleep(50)
        }
        if (!deniedBySystem) capturePermissionFailure("qa-camera-permission-not-denied")
        assertTrue("The system permission dialog was explicitly denied", deniedBySystem)
        try {
            compose.waitUntil(10_000) { runCatching { compose.onAllNodesWithText("Use pasted text").fetchSemanticsNodes().isNotEmpty() }.getOrDefault(false) }
        } catch (error: Throwable) {
            capturePermissionFailure("qa-camera-permission-return")
            throw error
        }
        compose.onNodeWithText("Read from an image").assertExists()
        assertTrue(client.approvals.receipts.value.isEmpty())
        capture("qa-camera-denied")
        compose.onNodeWithText("Use pasted text").performClick()
        compose.onNodeWithText("Device request").performTextInput("untrusted QR text")
        compose.onNodeWithText("Review request").assertExists()
        assertTrue(client.approvals.receipts.value.isEmpty())
    }

    @Test fun liveCodesRefreshAndHistoricalCodesExpireWithoutRefreshing() {
        val id = client.vault.listing.value()!!.items.first { it.title == "Studio account" }.id
        val saved = runBlocking {
            val item = native.vaultItem(id, null).item
            val otp = FieldEdit("otp", "otp", "QA code", "", "otpauth://totp/Test?secret=GEZDGNBVGY3TQOJQ&period=3")
            native.saveItem(id, item.revision, VaultEdit(item.title, item.kind, "", false, emptyList(), listOf(otp), emptyList())).item
        }
        fun countdown(seconds: String = "") =
            compose.onAllNodesWithText("Expires in $seconds", substring = true).fetchSemanticsNodes().isNotEmpty()
        compose.onNodeWithText("Studio account").performClick()
        compose.waitUntil(10_000) { countdown() }
        capture("qa-otp-light")
        compose.runOnIdle { client.dark(true) }
        capture("qa-otp-dark")
        compose.waitUntil(10_000) { countdown("1") }
        compose.waitUntil(5_000) { countdown("3") || countdown("2") }
        compose.runOnIdle { client.navigation.push(Route("vault-version", id, revision = saved.revision)) }
        compose.waitUntil(10_000) { client.vaultHistory.historical.value()?.revision == saved.revision }
        compose.waitForIdle()
        assertFalse(countdown())
        // A historical code has no automatic retry. Leave enough of its period
        // for the native read and for Compose to display it before it expires.
        compose.waitUntil(5_000) { System.currentTimeMillis() % 3_000L < 500L }
        compose.onNodeWithTag("vault-field:otp").performClick()
        compose.waitUntil(5_000) { countdown() }
        capture("qa-otp-history")
        compose.waitUntil(5_000) { !countdown() }
    }

    @Test fun historicalReadsCannotReplaceTheCurrentDetailOrEditorRevision() {
        val id = client.vault.listing.value()!!.items.first { it.title == "Studio account" }.id
        val previous = runBlocking { native.vaultItem(id, null).item }
        val current = runBlocking { native.saveItem(id, previous.revision, VaultEdit("Updated studio account", previous.kind, "Current notes", previous.favorite, previous.tags,
            previous.fields.map { FieldEdit(it.id, it.kind, it.label, it.section, if (it.concealed) null else it.value) }, previous.files)).item }
        compose.runOnIdle { client.vault.browse() }
        compose.waitUntil(10_000) { client.vault.listing.value()?.items?.any { it.title == "Updated studio account" } == true }
        compose.onNodeWithText("Updated studio account").performClick()
        compose.onNodeWithContentDescription("More").performClick()
        compose.onNodeWithText("Version history").performClick()
        compose.waitUntil(10_000) { client.vaultHistory.history.value()?.versions?.size == 3 }
        compose.runOnIdle {
            val changes = client.vaultHistory.history.value()!!.versions.first().changes
            assertEquals(setOf("title", "notes"), changes.toSet())
        }
        compose.onNodeWithText("Current notes").assertDoesNotExist()
        compose.onNodeWithTag("vault-version-device:" + current.revision).performClick()
        compose.onNode(hasSetTextAction()).performTextInput("Studio phone")
        compose.onNodeWithText("Save").performClick()
        compose.waitUntil(10_000) { client.vaultHistory.history.value()?.versions?.all { it.alias == "Studio phone" } == true }
        capture("qa-vault-history")
        compose.onNodeWithTag("vault-version:" + previous.revision).performClick()
        compose.waitUntil(10_000) { client.vaultHistory.historical.value()?.revision == previous.revision }
        compose.onNodeWithText(previous.title).assertIsDisplayed()
        compose.onNodeWithText("You are viewing an immutable historical version.").assertExists()
        compose.onNodeWithText("Offline QA fixture · no real credentials").assertExists()
        assertEquals(current.revision, client.vault.detail.value()?.revision)
        compose.runOnIdle { client.navigation.back(); client.navigation.back() }
        compose.onNodeWithText("Current notes").assertExists()
    }

    @Test fun privacyAndSavedAccountMetadataRemainAvailableWhileLocked() {
        val account = client.state.value.session!!.account!!
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.onNodeWithText("Privacy policy").performScrollTo().performClick()
        compose.onNodeWithText("Android app").assertExists()
        compose.waitUntil(10_000) { compose.onAllNodesWithText("dMsg Privacy Policy").fetchSemanticsNodes().isNotEmpty() }
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        assertEquals(23, app.assets.list("privacy")!!.size)
        capture("qa-offline-privacy")
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("Saved accounts").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.accountWorkspace.accounts.value()?.any { it.id == account } == true }
        compose.onAllNodesWithText(account).onLast().assertExists()
        compose.onNodeWithContentDescription("Current account").assertExists()
        assertFalse(client.state.value.unlocked)
        assertEquals("locked", runBlocking { native.sessionState() }.state)
        compose.onNodeWithText("Sign in to another account").performClick()
        compose.onNodeWithText("Use a login already linked to the account you want to open.").assertExists()
        compose.onNodeWithText("Sign in with Internet Identity").assertExists()
        compose.onNodeWithText("Unlock workspace").assertDoesNotExist()
        compose.onNodeWithText("Cancel").performClick()
        assertEquals(account, runBlocking { native.sessionState() }.account)
    }

    @Test fun publishedAvatarAppearsInMessagesAndProfile() {
        val image = Bitmap.createBitmap(64, 64, Bitmap.Config.ARGB_8888)
        val color = android.graphics.Color.rgb(72, 70, 158)
        image.eraseColor(color)
        android.graphics.Canvas(image).drawCircle(32f, 32f, 18f, android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply {
            this.color = android.graphics.Color.rgb(247, 200, 116)
        })
        val bytes = java.io.ByteArrayOutputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it); it.toByteArray() }
        image.recycle()
        val channel = runBlocking {
            native.seedUiAvatars(bytes)
            native.seedUiReceivedFile().decode().objectValue().required("channel")
        }
        compose.runOnIdle { client.navigation.open("messages"); client.navigation.select(channel) }
        compose.waitUntil(10_000) { compose.onAllNodesWithTag("participant-avatar", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("participant-avatar", useUnmergedTree = true).assertIsDisplayed()
        val account = checkNotNull(client.state.value.session?.account)
        val messageAvatar = checkNotNull(client.participants.people.value[account]?.avatar)
        capture("qa-avatar-messages")

        compose.runOnIdle { client.navigation.open("account") }
        compose.waitUntil(10_000) { client.profile.bitmap.value?.getPixel(0, 0) == color }
        val profileAvatar = client.profile.bitmap.value
        assertEquals(ReadState.Idle, client.profile.publication.state.value)
        capture("qa-avatar-account")
        compose.onNodeWithText("Public profile").performClick()
        compose.onNodeWithContentDescription("Complete image to publish").performScrollTo().assertIsDisplayed()
        compose.waitUntil(10_000) { !client.isWorking("profile:cached") && !client.isWorking("profile:read") && !client.isWorking("profile:avatar") }
        assertSame(profileAvatar, client.profile.bitmap.value)
        capture("qa-avatar-profile")

        compose.runOnIdle { client.navigation.open("messages"); client.navigation.select(channel) }
        compose.waitUntil(10_000) { compose.onAllNodesWithTag("participant-avatar", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("participant-avatar", useUnmergedTree = true).assertIsDisplayed()
        assertSame(messageAvatar, client.participants.people.value[account]?.avatar)
        assertFalse(client.state.value.working("participant:avatar:$account"))
    }

    @Test fun publicProfileDraftAndOrientedAvatarStayLocalAndCacheClearKeepsLibraryFiles() {
        runBlocking { native.seedUiProfile() }
        val file = runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiFileHistory().json)) }
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("profile")) }
        compose.waitUntil(10_000) { client.profile.saved.value()?.name == "Mina's workspace" }
        compose.onNodeWithText("Name", substring = false).performTextReplacement("Reviewed local name")
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/profile-orientation.jpg").apply { parentFile!!.mkdirs() }
        val picture = Bitmap.createBitmap(1600, 800, Bitmap.Config.ARGB_8888).apply { eraseColor(android.graphics.Color.rgb(49, 91, 64)) }
        val jpg = java.io.ByteArrayOutputStream().use { picture.compress(Bitmap.CompressFormat.JPEG, 90, it); it.toByteArray() }
        picture.recycle()
        val exif = "ffe1002245786966000049492a0008000000010012010300010000000600000000000000".chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        source.writeBytes(jpg.take(2).toByteArray() + exif + jpg.drop(2).toByteArray())
        val normalized = net.dmsg.android.platform.ProfileImages.prepare(source)
        val bounds = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
        android.graphics.BitmapFactory.decodeByteArray(normalized, 0, normalized.size, bounds)
        assertEquals(256, bounds.outWidth); assertEquals(512, bounds.outHeight)
        assertTrue(normalized.size <= 512 * 1024); normalized.fill(0)
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { assertTrue(client.profile.beginPhoto()); client.profile.photoResult(uri) }
        compose.waitUntil(10_000) { client.profile.bitmap.value != null && client.profile.form.value.avatarChanged }
        val cached = runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.cachedDisplay("profile-editor", "").json) as kotlinx.serialization.json.JsonObject }
        val savedProfile = cached["data"] as kotlinx.serialization.json.JsonObject
        assertEquals("Mina's workspace", (savedProfile["name"] as kotlinx.serialization.json.JsonPrimitive).content)
        assertEquals(kotlinx.serialization.json.JsonNull, savedProfile["avatar_url"])
        compose.onNodeWithText("Public avatar", substring = false).performScrollTo().assertExists()
        capture("qa-profile-local-avatar")
        compose.runOnIdle { client.navigation.back(); client.navigation.push(net.dmsg.android.core.Route("profile")) }
        compose.onNodeWithText("Reviewed local name").assertExists()
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("display-cache")) }
        compose.waitUntil(10_000) { (client.accountWorkspace.cache.value()?.bytes ?: 0u) > 0u }
        compose.onNodeWithText("Clear cached data").performClick()
        compose.onNodeWithText("Clear", substring = false).performClick()
        compose.waitUntil(10_000) { client.accountWorkspace.cache.value()?.bytes == 0uL }
        assertEquals(file.file.id, runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.fileDetails(file.file.id).json)) }.file.id)
        source.delete()
    }

    @Test fun removingLocalDataRequiresTheActualRiskListAndConfirmation() {
        runBlocking { native.seedUiFileHistory() }
        val account = client.state.value.session!!.account!!
        compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route("account-remove")) }
        compose.waitUntil(10_000) { client.accountWorkspace.local.value()?.unbacked == 2uL }
        compose.onNodeWithText("Unbacked file versions").assertExists()
        capture("qa-local-removal-risk")
        compose.onNodeWithText("Remove this account's local data").performScrollTo().performClick()
        compose.onNodeWithText("Remove local data permanently?").assertExists()
        compose.onNodeWithText("Cancel").performClick()
        assertTrue(client.state.value.unlocked)
        compose.onNodeWithText("Remove this account's local data").performClick()
        compose.onNode(hasText("Remove local data", substring = false) and hasClickAction()).performClick()
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        val scoped = native.scoped(runBlocking { native.sessionState() }.generation)
        val accounts = try { runBlocking { net.dmsg.android.core.parseSavedAccounts(kotlinx.serialization.json.Json.parseToJsonElement(scoped.accounts().json)) } } finally { scoped.destroy() }
        assertTrue(accounts.none { it.id == account })
        assertFalse(client.accountNames.value.containsKey(account))
    }

    @Test fun anUnpostedInvitationCanBeFoundAfterTheUiFormIsLost() {
        val channel = "ab".repeat(32)
        compose.runOnIdle { client.navigation.open("messages"); client.channels.editInvite(channel, net.dmsg.android.core.ChannelInvite("040g2082040g2082040g")); client.navigation.push(net.dmsg.android.core.Route("channel-invite", channel = channel)) }
        compose.onNodeWithText("Create invitation").performScrollTo().performClick()
        compose.waitUntil(15_000) { !client.state.value.working("channel:invite:" + channel) && client.channels.invitationAttempts.value()?.items?.size == 1 }
        val original = client.channels.invitationAttempts.value()!!.items.single()
        compose.runOnIdle { client.channels.clear(); client.channels.loadInvites(channel) }
        compose.waitUntil(10_000) { client.channels.invitationAttempts.value()?.items?.size == 1 }
        compose.onNodeWithText("Continue original invitation").performScrollTo().performClick()
        compose.waitUntil(15_000) { !client.state.value.working("channel:invite:" + channel) }
        assertEquals(original.request, client.channels.invites.value[channel]?.request)
        assertEquals(listOf(original), client.channels.invitationAttempts.value()!!.items)
    }

    @Test fun localBlocksApplyEvenWhenOnlineSynchronizationFailsAndUnblockIsExplicit() {
        val target = "040g2082040g2082040g"
        compose.runOnIdle { client.navigation.open("messages"); client.safety.openBlock(target) }
        compose.onNodeWithText("Block account").performScrollTo().performClick()
        compose.onNodeWithText("Block this account?").assertExists()
        compose.onNodeWithText("Confirm").performClick()
        compose.waitUntil(10_000) { client.safety.blocked.value()?.contains(target) == true }
        assertTrue(runBlocking { native.blockedAccounts() }.contains(target))
        compose.waitUntil(15_000) { client.safety.blockSyncError.value != null }
        compose.onNodeWithText("Unblock").performScrollTo().assertExists()
        capture("qa-local-block-offline")
        compose.onNodeWithText("Unblock").performClick()
        compose.onNodeWithText("Unblock this account?").assertExists()
        compose.onNodeWithText("Cancel").performClick()
        assertTrue(runBlocking { native.blockedAccounts() }.contains(target))
        compose.onNodeWithText("Unblock").performClick()
        compose.onNodeWithText("Confirm").performClick()
        compose.waitUntil(10_000) { client.safety.blocked.value()?.isEmpty() == true }
        assertTrue(runBlocking { native.blockedAccounts() }.isEmpty())
    }

    @Test fun reportingReviewsOnlyChosenEvidenceAndOfflineRetriesKeepTheSameReport() {
        val channel = "ab".repeat(32)
        runBlocking { native.seedUiReceivedFile() }
        val account = client.state.value.session!!.account!!
        compose.runOnIdle { client.navigation.open("messages"); client.safety.openReport(net.dmsg.android.core.ReportTarget("channel", account, channel, 1u)) }
        compose.onNodeWithText("Describe the issue").performTextInput("Only this reviewed explanation")
        InstrumentationRegistry.getInstrumentation().uiAutomation.waitForIdle(200, 5000)
        compose.onNodeWithText("Review report").assertIsDisplayed().performClick()
        compose.waitUntil(10_000) { client.safety.report.value() != null }
        val original = client.safety.report.value()!!.report.id
        assertNull(client.safety.report.value()!!.disclosedText)
        compose.onNodeWithText("No message text is included.").assertExists()
        compose.onNodeWithText("A file already saved on this device").assertDoesNotExist()
        capture("qa-report-disclosure-review")
        compose.onNodeWithText("Submit this report").performScrollTo().performClick()
        compose.waitUntil(15_000) { !client.state.value.working("safety:report:submit:$original") && client.safety.submissionErrors.value[original] != null }
        assertEquals("pending", client.safety.report.value()!!.report.state)
        compose.runOnIdle { client.clearNotice() }
        compose.onNodeWithText("Submit this report").performScrollTo().performClick()
        compose.waitUntil(15_000) { !client.state.value.working("safety:report:submit:$original") }
        val reports = runBlocking { net.dmsg.android.core.parseContentReports(kotlinx.serialization.json.Json.parseToJsonElement(native.reportHistory(false).json)) }
        assertEquals(listOf(original), reports.map { it.id })
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("reports", id = original)) }
        compose.waitUntil(10_000) { client.safety.report.value()?.report?.id == original }
        compose.onNodeWithText("Only this reviewed explanation").assertExists()
        compose.onNodeWithText("No message text is included.").assertExists()
        assertFalse(client.safety.report.value()!!.report.state in setOf("received", "reviewed"))
    }

    /** A verified name belongs to one account; the next account must not borrow it for even one frame. */
    @Test fun changedParticipantNeverShowsThePreviousName() {
        val mina = "040g2082040g2082040g"
        val other = checkNotNull(client.state.value.session?.account)
        runBlocking { native.seedUiChannelMembers("owner") }
        var account by mutableStateOf(mina)
        compose.runOnIdle { part = { DMsgTheme(false) { ParticipantIdentity(client, account) } } }
        compose.waitUntil(10_000) { client.participants.people.value[mina]?.name == "Mina" }
        compose.onNodeWithText("Mina").assertIsDisplayed()
        compose.mainClock.autoAdvance = false
        compose.runOnUiThread { account = other }
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithText("Mina").assertDoesNotExist()
    }

    @Test fun channelSettingsKeepNameDraftsAndMuteDoesNotPublishAnUnfinishedRename() {
        val channel = "ab".repeat(32)
        runBlocking { native.seedUiChannelMembers("owner") }
        compose.runOnIdle { client.navigation.open("messages"); client.navigation.push(net.dmsg.android.core.Route("channel-settings", channel = channel)) }
        compose.waitUntil(10_000) { client.channels.review.value()?.details?.members?.size == 3 }
        compose.onNodeWithText(str(R.string.text_conversation_name_428c56e)).performTextReplacement("Name still being edited")
        compose.onNodeWithText("15 minutes").performClick()
        compose.waitUntil(10_000) { client.channels.review.value()?.details?.muted == true }
        assertEquals("test channel", client.channels.review.value()!!.details.name)
        compose.onNodeWithText("Name still being edited").assertExists()
        assertEquals("Name still being edited", client.channels.names.value[channel])
        compose.onNodeWithText("Save name").performClick()
        compose.waitUntil(10_000) { client.channels.review.value()?.details?.name == "Name still being edited" }
        // The lazy member row may not be composed while the name editor/IME is visible.
        compose.onNode(hasScrollAction()).performScrollToNode(hasText("040g2082040g2082040g"))
        compose.onNodeWithText("040g2082040g2082040g").assertIsDisplayed()
        compose.waitUntil(10_000) { client.participants.people.value["040g2082040g2082040g"]?.name == "Mina" }
        capture("qa-channel-member-identity")
        compose.onNodeWithContentDescription("More · 040g2082040g2082040g").performClick()
        compose.onNodeWithText("Allow key updates").performScrollTo().performClick()
        compose.onNodeWithText("Apply these permissions to this exact account.").assertIsDisplayed()
        compose.onNodeWithText("Cancel").performClick()
        compose.onNode(hasScrollAction()).performScrollToNode(hasText(str(R.string.text_archive_conversation_c2331b7)))
        compose.onNodeWithText(str(R.string.text_archive_conversation_c2331b7)).performClick()
        compose.onNodeWithText(str(R.string.text_archive_this_conversation_5b3cbfa)).assertExists()
        compose.onNodeWithText("Confirm change").assertExists()
        capture("qa-channel-archive-review")
        compose.onNodeWithText("Cancel").performClick()
        assertTrue(runBlocking { kotlinx.serialization.json.Json.parseToJsonElement(native.pendingChannelOperations(channel).json) as kotlinx.serialization.json.JsonArray }.isEmpty())
        compose.runOnIdle { client.channels.hide(channel, true) }
        compose.waitUntil(10_000) { client.channels.review.value()?.details?.hidden == true }
        assertTrue(runBlocking { native.channels() }.items.none { it.id == channel })
        compose.runOnIdle { client.navigation.push(net.dmsg.android.core.Route("channel-hidden")) }
        compose.waitUntil(10_000) { client.channels.hidden.value()?.singleOrNull()?.id == channel }
        compose.onNodeWithText("Show again").performClick()
        compose.waitUntil(10_000) { client.channels.hidden.value()?.isEmpty() == true }
        assertTrue(runBlocking { native.channels() }.items.any { it.id == channel })
    }

    @Test fun channelMemberCannotReachOwnerActionsAndInviteIsReviewedBeforeJoining() {
        val channel = "ab".repeat(32)
        runBlocking { native.seedUiChannelMembers("member") }
        compose.runOnIdle { client.navigation.open("messages"); client.navigation.push(net.dmsg.android.core.Route("channel-settings", channel = channel)) }
        compose.waitUntil(10_000) { client.channels.review.value()?.details?.members?.size == 3 }
        compose.onNode(hasScrollToIndexAction()).performScrollToNode(hasText(str(R.string.text_leave_conversation_fc5eb24)))
        compose.onNodeWithText(str(R.string.text_leave_conversation_fc5eb24)).assertIsDisplayed()
        compose.onNodeWithText(str(R.string.text_archive_conversation_c2331b7)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.text_update_conversation_keys_66bc367)).assertDoesNotExist()
        compose.onNodeWithText("Remove member").assertDoesNotExist()
        val invitation = """{"format":"dmsg-channel-invitation/1","channel":"${"ab".repeat(32)}","genesis":"${"bc".repeat(32)}","head":"${"cd".repeat(32)}","invitation":"${"de".repeat(32)}","account":"040g2082040g2082040g","name":"Invitation for Mina","expires_at":${System.currentTimeMillis() + 60_000}}"""
        val link = "dmsg://channel/join#" + java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(invitation.toByteArray())
        compose.runOnIdle { client.acceptCallback(link) }
        compose.onNodeWithText("Invitation for Mina").performScrollTo().assertExists()
        compose.onNodeWithText("Switch to the invited account before joining.").performScrollTo().assertExists()
        compose.onNodeWithText(str(R.string.text_join_conversation_2b8512c)).performScrollTo().assertIsNotEnabled()
        assertFalse(client.state.value.working("channel:setup"))
        capture("qa-channel-invitation-account-review")
    }

    @Test fun offlineChannelCreationKeepsItsOriginalSealedAttempt() {
        compose.runOnIdle { client.navigation.open("messages"); client.channels.openSetup(false) }
        compose.onNodeWithText(str(R.string.text_conversation_name_428c56e)).performTextInput("Original creation attempt")
        compose.onNodeWithText("Announcements").performClick()
        compose.onNodeWithText(str(R.string.text_create_conversation_e2ac99b)).performScrollTo().assertIsDisplayed().assertIsEnabled().performClick()
        try { compose.waitUntil(15_000) { !client.state.value.working("channel:setup") && client.channels.creations.value()?.size == 1 } }
        catch (error: Throwable) {
            capturePermissionFailure("qa-channel-creation-failure")
            throw AssertionError("Creation setup=${client.channels.setup.value}; operations=${client.state.value.operations}; creations=${client.channels.creations.state.value}", error)
        }
        val original = client.channels.creations.value()!!.single()
        compose.onNodeWithText("Retry original creation").performScrollTo().performClick()
        compose.waitUntil(15_000) { !client.state.value.working("channel:setup") }
        assertEquals(original, client.channels.creations.value()!!.single())
        assertEquals("distribution", original.kind)
        capture("qa-channel-original-creation-retry")
        compose.onNodeWithText("Discard if not yet signed").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.channels.creations.value()?.isEmpty() == true }
        assertNull(client.channels.setup.value.request)
    }

    @Test fun folderNavigationAndComposerRetainTheAuthoredInput() {
        compose.onAllNodesWithText("Files").onLast().performClick()
        compose.waitUntil(10_000) { client.library.listing.value()?.folders?.isNotEmpty() == true }
        compose.onNodeWithText("Project materials").performClick()
        compose.waitUntil(10_000) { client.library.folder != "root" }
        compose.onNodeWithContentDescription("All files").performClick()
        compose.waitUntil(10_000) { client.library.folder == "root" }
        assertFalse(client.navigation.state.value.canGoBack)
        compose.onNodeWithText("Project materials").assertExists()
        compose.onAllNodesWithText("Messages").onLast().performClick()
        compose.waitUntil(10_000) { client.messages.channels.value()?.isNotEmpty() == true }
        compose.onNodeWithText("test channel").performClick()
        compose.onNodeWithText("Continue the conversation").assertExists()
        compose.runOnIdle { client.messages.edit("ab".repeat(32), client.messages.composer("ab".repeat(32)).copy(text = "Still here")) }
        compose.runOnIdle { client.navigation.back() }
        compose.onNodeWithText("test channel").performClick()
        compose.onNodeWithText("Still here").assertExists()
        capture("qa-conversation")
    }

    @Test fun fieldReferencesAndRotationKeepSecretsConcealedAndRequireAChangedRevision() {
        compose.onNodeWithText("Studio account").performClick()
        compose.waitUntil(10_000) { client.vault.detail.state.value is ReadState.Ready }
        val item = client.vault.detail.value()!!
        compose.onNodeWithTag("vault-field:password").performTouchInput { longClick() }
        compose.onNodeWithText("Field reference and rotation").performClick()
        compose.waitUntil(10_000) { client.secretTools.reference.state.value is ReadState.Ready }
        compose.onNodeWithText("Sample-only password").assertDoesNotExist()
        compose.onNodeWithText("No dependencies recorded on this device.").assertExists()
        capture("qa-secret-reference")
        compose.onNodeWithText("Start a rotation checklist").performClick()
        compose.onNodeWithText("Start checklist").performClick()
        compose.waitUntil(10_000) { client.secretTools.rotation.state.value is ReadState.Ready }
        val rotation = client.secretTools.rotation.value()!!.rotation
        // No provider action has happened. The core refuses the owner's first step
        // until the actual field has changed, even if another metadata revision exists.
        assertTrue(runCatching { runBlocking { native.secretRotationUpdate(rotation.id, "created", null) } }.isFailure)
        assertFalse(client.secretTools.rotation.value()!!.rotation.created)
        val changed = runBlocking {
            native.saveItem(item.id, item.revision, VaultEdit(item.title, item.kind, item.notes, item.favorite, item.tags,
                item.fields.map { FieldEdit(it.id, it.kind, it.label, it.section, if (it.id == "password") "Rotated sample-only password" else null) }, item.files))
        }
        runBlocking { native.secretRotationUpdate(rotation.id, "created", null); native.secretRotationUpdate(rotation.id, "tested", null) }
        compose.runOnIdle { client.secretTools.rotation(rotation.id) }
        compose.waitUntil(10_000) { client.secretTools.rotation.value()?.rotation?.tested == true }
        assertEquals(changed.item.revision, client.secretTools.rotation.value()!!.rotation.next)
        assertFalse(client.secretTools.rotation.value()!!.rotation.referencesChecked)
        capture("qa-secret-rotation")
        compose.runOnIdle { client.navigation.open("secret-health") }
        compose.waitUntil(10_000) { client.secretTools.health.state.value is ReadState.Ready }
        assertEquals(rotation.id, client.secretTools.health.value()!!.rotations.single().id)
        compose.onNodeWithText("Rotated sample-only password").assertDoesNotExist()
        capture("qa-secret-health")
    }

    @Test fun snapshotReusesItsJobOnlyWithinTheOriginalDestination() {
        compose.onNodeWithText("Studio account").performClick()
        compose.waitUntil(10_000) { client.vault.detail.state.value is ReadState.Ready }
        val item = client.vault.detail.value()!!
        compose.waitUntil(5_000) { compose.onAllNodesWithContentDescription("More").fetchSemanticsNodes().size == 1 }
        compose.onNodeWithContentDescription("More").performClick()
        compose.onNodeWithText("Share secret snapshot").performClick()
        compose.waitUntil(10_000) { client.secretSharing.draft.value != null }
        assertTrue(client.secretSharing.draft.value!!.selected)
        val label = item.fields.first { it.id == "password" }.label.ifBlank { net.dmsg.android.platform.str(R.string.text_password_347d7fc) }
        compose.onNodeWithText(label, substring = false).performClick()
        assertFalse("password" in client.secretSharing.draft.value!!.fields)
        compose.onNodeWithText(label, substring = false).performClick()
        assertTrue("password" in client.secretSharing.draft.value!!.fields)
        capture("qa-secret-compose")
        compose.onNodeWithText("Create link").performScrollTo().performClick()
        compose.waitUntil(15_000) { client.secretSharing.draft.value?.prepared != null }
        val jobId = requireNotNull(client.secretSharing.draft.value?.prepared)
        val job = net.dmsg.android.core.parseSecretShare(kotlinx.serialization.json.Json.parseToJsonElement(runBlocking { native.secretShare(jobId, false).json }))
        assertNull(job.request)
        assertNull(client.secretSharing.link.value)
        assertTrue(runBlocking { native.approvals().json }.let { it == "[]" })
        val saved = runBlocking { native.secretShare(job.id, false).json }
        assertFalse(saved.contains("Sample-only password"))
        compose.runOnIdle { client.navigation.back() }
        compose.onNodeWithText("Open prepared snapshot").performScrollTo().performClick()
        compose.waitUntil(10_000) { client.secretSharing.job.value()?.id == job.id }
        assertEquals(job.id, client.secretSharing.draft.value!!.prepared)
        val channel = "ab".repeat(32)
        compose.runOnIdle { client.navigation.push(Route("secret-compose", item.id, channel = channel)) }
        compose.waitUntil(10_000) { client.secretSharing.draft.value?.channel == channel }
        assertNull(client.secretSharing.draft.value!!.prepared)
    }

    @Test fun failedBrowserLaunchKeepsImmediateBackgroundLock() {
        compose.runOnIdle {
            client.immediateLock(true)
            assertTrue(client.transfers.beginImport("root"))
            client.transfers.importResult(null)
            assertTrue(client.mailDocuments.begin())
            assertFalse(client.launchExternal("FILE_UNAVAILABLE", onFailure = client.mailDocuments::clear) {
                throw android.content.ActivityNotFoundException()
            })
            assertEquals("FILE_UNAVAILABLE", client.state.value.error)
            assertTrue(client.mailDocuments.begin())
            client.mailDocuments.clear()
            client.launchExternal { throw android.content.ActivityNotFoundException() }
            assertEquals("UNAVAILABLE", client.state.value.error)
            client.background()
        }
        assertEquals("locked", runBlocking { native.sessionState() }.state)
    }

    @Test fun failedConcealedTransitionRevealsWorkspaceAndRestartsWork() {
        compose.runOnUiThread {
            client.beginExternalInteraction()
            client.background()
            client.foreground()
            client.perform({ throw MobileException.Failure("CANCELLED") }, transition = true)
        }
        compose.waitUntil(10_000) { !client.state.value.concealed && client.state.value.error == "CANCELLED" }
        assertTrue(client.state.value.unlocked)
    }

    @Test fun externalPickerResultWaitsForForegroundAndCannotCrossLock() {
        var deliveries = 0
        val stamp = client.currentStamp()!!
        compose.runOnIdle {
            client.beginExternalInteraction(); client.background()
            client.deliverExternalResult("test-picker", stamp) { deliveries += 1 }
        }
        compose.waitForIdle()
        assertEquals(0, deliveries)
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { deliveries == 1 }
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.runOnIdle { client.deliverExternalResult("late-picker", stamp) { deliveries += 1 } }
        compose.waitUntil(10_000) { !client.state.value.operations.contains("external-result:late-picker") }
        assertEquals(1, deliveries)
    }

    @Test fun portableBackupPreparesCiphertextBeforeOpeningTheSavePicker() {
        val backup = client.vaultBackup
        compose.runOnIdle { client.navigation.open("vault-backup") }
        compose.onNodeWithText("Export encrypted backup").performClick()
        compose.waitUntil(15_000) { backup.form.value.step == "export" }
        val form = backup.form.value
        val picks = form.view["inventory"]!!.objectValue().rows("items").map { it.required("id") }
        compose.runOnIdle { backup.request(picks, false, "123456", "123456") }
        compose.waitUntil(15_000) { client.navigation.state.value.current.page == "approvals" }
        val approval = backup.form.value.approval!!
        runBlocking {
            val digest = native.approval(approval).decode().objectValue().required("digest")
            net.dmsg.core.OperationToken().use { native.decide(approval, digest, true, it) }
        }
        compose.runOnIdle { client.navigation.back() }
        compose.waitUntil(60_000) { backup.form.value.step == "ready" }
        val produced = AtomicReference<File>()
        compose.runOnIdle {
            backup.prepareSave {
                produced.set(File(backup.form.value.output!!).also { assertTrue(it.length() > 0) })
            }
        }
        compose.waitUntil(15_000) { produced.get() != null }
        val staged = produced.get()
        compose.runOnIdle { backup.destination(null); backup.clear() }
        compose.waitUntil(15_000) { !staged.exists() }
    }

    @Test fun portableBackupAuthenticatesBeforePreviewAndRestoresTheSelectedFiles() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext
        val source = File(app.cacheDir, "dmsg-shared/import-fixture/" + UUID.randomUUID() + ".dmsgvault")
        source.parentFile!!.mkdirs()
        try {
            instrumentation.context.assets.open("cross-account-vault.dmsgvault").use { input ->
                source.outputStream().use { input.copyTo(it) }
            }
            val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
            val backup = client.vaultBackup
            compose.runOnIdle { client.navigation.open("vault-backup") }
            compose.onNodeWithText("Import from backup").performClick()
            compose.waitUntil(15_000) { backup.form.value.step == "pick" }
            compose.runOnIdle { assertTrue(backup.external()); backup.picked(uri) }
            compose.waitUntil(15_000) { backup.form.value.input != null }
            val password = compose.onNode(hasSetTextAction())
            password.performTextReplacement("wrong")
            compose.onNodeWithText("Review").performScrollTo().performClick()
            compose.waitUntil(60_000) { backup.form.value.failure == "INTEGRITY_FAILED" }
            assertEquals("pick", backup.form.value.step)
            password.performTextReplacement("123456")
            compose.onNodeWithText("Review").performScrollTo().performClick()
            compose.waitUntil(60_000) { backup.form.value.step == "preview" }
            assertNull(backup.form.value.failure)
            compose.onNodeWithText("Cannot unlock this backup.", substring = true).assertDoesNotExist()
            assertNotEquals(backup.form.value.view.required("source"), backup.form.value.view.required("account"))
            val titles = backup.form.value.view.rows("items").map { it.required("title") }
            assertEquals(2, titles.size)
            compose.onNodeWithText("synthetic non-wallet test words", substring = true).assertDoesNotExist()
            capture("qa-vault-backup-preview")
            compose.onNodeWithText("Import from backup (", substring = true).performScrollTo().performClick()
            compose.waitUntil(60_000) { backup.form.value.step == "done" }
            val entries = runBlocking { native.vaultPage("", null, false, 0u, 100u) }.items.filter { it.title in titles }
            assertEquals(2, entries.size)
            val files = runBlocking { entries.map { native.vaultItem(it.id, null).item.files } }
            assertEquals(1, files.first().size)
            assertEquals(files.first(), files.last())
        } finally { source.delete() }
    }

    @Test fun passwordImportChecksTheStagedDigestAndWritesOnlySelectedRecords() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val source = File(app.cacheDir, "dmsg-shared/import-fixture/" + UUID.randomUUID() + ".csv")
        source.parentFile!!.mkdirs()
        source.writeText("name,url,username,password\nChosen record,https://example.test,reader,import-only secret\nExcluded record,https://example.net,other,not imported\n")
        val uri = androidx.core.content.FileProvider.getUriForFile(app, app.packageName + ".files", source)
        compose.runOnIdle { client.navigation.open("vault-import"); assertTrue(client.vaultImport.begin()); client.vaultImport.result(uri) }
        compose.waitUntil(15_000) { client.vaultImport.preview.state.value is ReadState.Ready }
        val preview = client.vaultImport.preview.value()!!
        assertEquals(2, preview.items.size)
        assertTrue(client.vaultImport.form.value!!.selected.isEmpty())
        compose.onNodeWithText("import-only secret").assertDoesNotExist()
        compose.onNodeWithText("Chosen record").performScrollTo().performClick()
        val handle = client.vaultImport.form.value!!.handle
        val staged = File(stagingDirectory, handle)
        val original = staged.readBytes()
        staged.appendText("\n")
        net.dmsg.core.OperationToken().use { token ->
            assertTrue(runCatching { runBlocking { native.vaultImportSelected(handle, preview.digest, listOf(0u), token) } }.isFailure)
        }
        staged.writeBytes(original); original.fill(0)
        capture("qa-password-import")
        compose.onNodeWithText("Import selected records").assertIsDisplayed().performClick()
        compose.waitUntil(15_000) { client.vaultImport.form.value?.completed != null }
        assertEquals(1, client.vaultImport.form.value!!.completed!!.size)
        val items = runBlocking { native.vaultPage("", null, false, 0u, 100u).items }
        assertTrue(items.any { it.title == "Chosen record" })
        assertFalse(items.any { it.title == "Excluded record" })
        compose.waitUntil(10_000) { !staged.exists() }
        source.delete()
    }

    @Test fun menusAndRedesignedDetailsRenderInLightAndDark() {
        val args = InstrumentationRegistry.getArguments()
        val prefix = args.getString("wave1Prefix") ?: "wave1"
        val lightOnly = args.getString("wave1LightOnly") == "true"
        fun captureLook(name: String) {
            compose.runOnIdle { client.dark(false) }
            capture("$prefix-$name-light")
            if (!lightOnly) {
                compose.runOnIdle { client.dark(true) }
                capture("$prefix-$name-dark")
                compose.runOnIdle { client.dark(false) }
            }
        }
        try {
            // 1. Activity bell menu
            compose.runOnIdle { client.navigation.open("vault") }
            compose.onNodeWithContentDescription(net.dmsg.android.platform.str(R.string.text_activity_1d8edfa)).performClick()
            captureLook("activity-menu")
            InstrumentationRegistry.getInstrumentation().uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK)
            compose.waitForIdle()

            // 2. Vault overflow menu
            compose.onNodeWithContentDescription(net.dmsg.android.platform.str(R.string.text_vault_tools_14fe2cc)).performClick()
            captureLook("vault-menu")
            InstrumentationRegistry.getInstrumentation().uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK)
            compose.waitForIdle()

            // 3. Files overflow menu
            compose.runOnIdle { client.navigation.open("files") }
            compose.onNodeWithContentDescription(net.dmsg.android.platform.str(R.string.text_more_file_actions_65e84ee)).performClick()
            captureLook("files-menu")
            InstrumentationRegistry.getInstrumentation().uiAutomation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK)
            compose.waitForIdle()

            // 4. Channel settings
            val channel = "ab".repeat(32)
            runBlocking { native.seedUiChannelMembers("owner") }
            compose.runOnIdle { client.navigation.open("messages"); client.navigation.push(net.dmsg.android.core.Route("channel-settings", channel = channel)) }
            compose.waitUntil(10_000) { client.channels.review.value()?.details?.members?.size == 3 }
            captureLook("channel-settings")

            // 5. Cloud backup detail
            val backupName = "Contacts archive from the design team for November 2026 with the verified local copy.vcf"
            compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("cloud-files")) }
            compose.waitUntil(10_000) { !client.state.value.operations.any { it.startsWith("cloud:list:") } }
            compose.runOnIdle {
                client.cloudFiles.inventory.accept(client.cloudFiles.inventory.begin(), net.dmsg.android.core.CloudInventory(listOf(
                    net.dmsg.android.core.CloudBackup("qa-cloud", "file-one", "version-one", backupName, listOf("my"), 1_150_000uL,
                        "text/vcard", "0eda56e5f9c49699ae9a9dfd69c9dc2a2377c4fec3921bc078d9328b64c69cad",
                        "42b1cd0238b01ee3b6e354a9e476a08bbd6af695d99a7c6c0dfecc4af77c018c", 4u, null, 1_800_000_000_000u, 1_150_000uL, false, true)
                ), true, 1_800_000_000_000u))
                client.navigation.select("qa-cloud")
            }
            compose.onNodeWithText(backupName).performSemanticsAction(SemanticsActions.GetTextLayoutResult) { getLayout ->
                val layouts = mutableListOf<androidx.compose.ui.text.TextLayoutResult>()
                assertTrue(getLayout(layouts))
                assertFalse(layouts.single().hasVisualOverflow)
            }
            captureLook("cloud-detail")

            // 6. File detail
            val detail = runBlocking { net.dmsg.android.core.parseFileDetails(kotlinx.serialization.json.Json.parseToJsonElement(native.seedUiFileHistory().json)) }
            compose.runOnIdle { client.navigation.open("files"); client.navigation.push(net.dmsg.android.core.Route("files", id = detail.file.id)) }
            compose.waitUntil(10_000) { client.library.detail.value()?.file?.id == detail.file.id }
            captureLook("file-detail")

            // 7. Mailbox
            compose.runOnIdle { client.navigation.messageScope("email") }
            compose.onNodeWithTag("email-folder").assertExists()
            captureLook("mailbox")
        } finally {
            compose.runOnIdle { client.systemAppearance() }
        }
    }

    @Test fun subpagesAcrossWavesRenderInLightAndDark() {
        val args = InstrumentationRegistry.getArguments()
        val prefix = args.getString("subpagePrefix") ?: "subpages"
        val lightOnly = args.getString("subpageLightOnly") == "true"
        fun captureRoute(route: String, name: String = route) {
            compose.runOnIdle { client.navigation.open("account"); client.navigation.push(net.dmsg.android.core.Route(route)) }
            compose.waitForIdle()
            compose.runOnIdle { client.dark(false) }
            capture("$prefix-$name-light")
            if (!lightOnly) {
                compose.runOnIdle { client.dark(true) }
                capture("$prefix-$name-dark")
                compose.runOnIdle { client.dark(false) }
            }
        }
        try {
            captureRoute("vault-backup")
            captureRoute("inbox-settings")
            captureRoute("file-transfers")
            captureRoute("security")
            captureRoute("notifications")
            captureRoute("reminders")
            captureRoute("sync")
            captureRoute("accounts")
            captureRoute("agents")
            captureRoute("wallets")
            captureRoute("workspace-entries")
        } finally {
            compose.runOnIdle { client.systemAppearance() }
        }
    }
}
