package net.dmsg.android

import android.graphics.Bitmap
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import net.dmsg.android.core.*
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import org.junit.Assert.*
import org.junit.After
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

@RunWith(AndroidJUnit4::class)
class MailContactsFlowTest {
    @get:Rule val compose = createAndroidComposeRule<QaWorkspaceActivity>()
    private val client get() = compose.activity.qaClient
    private val arguments get() = InstrumentationRegistry.getArguments()
    private val summary = EmailSummary(
        emailId = "audit-design", from = "Leila Haddad <leila@example.test>",
        mailFrom = "bounce@example.test", to = listOf("studio@dmsg.net"), rcptTo = "studio@dmsg.net",
        subject = "Design review", snippet = "The revised schedule is ready.", hasAttachments = true,
        dateMs = 1_795_000_000_000uL
    )
    private val message = EmailDetail(
        summary, text = "The revised schedule is ready.", cc = listOf("team@example.test"), replyTo = listOf("leila@example.test"),
        sanitizedHtml = "<p>The <strong>revised schedule</strong> is ready.</p>",
        attachments = listOf(EmailAttachment("schedule.txt", "text/plain", 5uL,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            emailId = summary.emailId, index = 0, available = true)),
    )

    private var priorLanguage: String? = null
    private var priorTheme: Boolean? = null

    private fun capture(name: String) {
        compose.waitForIdle()
        val ins = InstrumentationRegistry.getInstrumentation()
        ins.waitForIdleSync()
        Thread.sleep(300)
        val appearance = arguments.getString("appearance", "en-light")
        require(appearance.matches(Regex("[a-zA-Z0-9_-]{1,32}")))
        saveCapture(appearance, name)
    }

    private fun saveCapture(group: String, name: String) {
        val ins = InstrumentationRegistry.getInstrumentation()
        val file = File(ins.targetContext.getExternalFilesDir(null), "mail-contacts/$group/$name.png")
        file.parentFile!!.mkdirs()
        val bitmap = checkNotNull(ins.uiAutomation.takeScreenshot())
        try { file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) } }
        finally { bitmap.recycle() }
        // verify.sh device gathers the QA galleries created during the current run.
        val gallery = "/sdcard/Download/dmsg-mail-contacts/$group"
        android.os.ParcelFileDescriptor.AutoCloseInputStream(ins.uiAutomation.executeShellCommand("mkdir -p $gallery")).use { it.readBytes() }
        android.os.ParcelFileDescriptor.AutoCloseInputStream(ins.uiAutomation.executeShellCommand("cp ${file.absolutePath} $gallery/$name.png")).use { it.readBytes() }
    }

    private fun reader(): android.webkit.WebView? {
        fun findReader(view: android.view.View): android.webkit.WebView? = when (view) {
            is android.webkit.WebView -> view
            is android.view.ViewGroup -> (0 until view.childCount).firstNotNullOfOrNull { findReader(view.getChildAt(it)) }
            else -> null
        }
        return android.view.inspector.WindowInspector.getGlobalWindowViews().firstNotNullOfOrNull(::findReader)
    }

    private fun checkFormattedView(needle: String, shot: String) {
        compose.waitUntil(10_000) { compose.runOnUiThread { reader()?.progress == 100 } }
        val painted = java.util.concurrent.atomic.AtomicBoolean()
        compose.runOnUiThread {
            reader()!!.postVisualStateCallback(1, object : android.webkit.WebView.VisualStateCallback() {
                override fun onComplete(requestId: Long) { painted.set(true) }
            })
        }
        compose.waitUntil(10_000) { painted.get() }
        capture(shot)
        val matches = java.util.concurrent.atomic.AtomicInteger()
        compose.runOnUiThread {
            val web = checkNotNull(reader())
            web.setFindListener { _, count, complete -> if (complete) matches.set(count) }
            web.findAllAsync(needle)
        }
        compose.waitUntil(10_000) { matches.get() > 0 }
        compose.runOnUiThread { reader()?.clearMatches() }
    }

    @After fun restoreAppearance() {
        val language = priorLanguage ?: return
        compose.activityRule.scenario.onActivity {
            if (priorTheme == null) it.qaClient.systemAppearance() else it.qaClient.dark(priorTheme == true)
            AppLanguage.choose(it, language)
        }
    }

    private fun prepare() {
        priorLanguage = AppLanguage.selected()
        priorTheme = client.state.value.dark
        val lang = arguments.getString("language", "en")
        if (AppLanguage.selected() != lang) {
            compose.activityRule.scenario.onActivity { AppLanguage.choose(it, lang) }
            compose.waitUntil(10_000) { compose.activity.resources.configuration.locales[0].language == lang.substringBefore('-') && compose.activity.hasWindowFocus() }
        }
        compose.waitUntil(30_000) { client.state.value.unlocked }
        compose.runOnIdle { client.dark(arguments.getString("dark") == "true") }
    }

    private fun route(page: String, id: String? = null) {
        compose.runOnIdle {
            if (page == "contacts") client.navigation.open("contacts")
            else { client.navigation.open("messages"); client.navigation.push(Route(page)) }
            if (id != null) client.navigation.select(id)
        }
        compose.waitForIdle()
    }

    private fun presentMailbox(vararg messages: EmailSummary) {
        // The fixture supplies a successful server response instead of the offline transport.
        client.cancelOperation("email:sync")
        client.cancelOperation("email:browse")
        client.email.syncError.value = null
        client.email.emails.accept(client.email.emails.begin(false), messages.toList())
    }

    // Only remote mail snapshots are supplied by the test. Navigation, contact storage and views are real.
    @Test fun gallery() {
        prepare()
        compose.runOnIdle {
            client.navigation.open("account")
            client.navigation.push(Route("display-cache"))
        }
        compose.waitUntil(15_000) { client.accountWorkspace.cache.state.value is ReadState.Ready }
        val flags = client.accountWorkspace.cache.value()?.automation
        assertEquals(MailAutomation(send = false, replay = true, evict = true), flags)
        compose.onNodeWithText(str(R.string.cache_protected)).assertExists()
        capture("00-cache")
        compose.onNodeWithText(str(R.string.auto_evict_mail)).performScrollTo().assertIsOn()
        // Sending is set with the other mail settings.
        compose.onNodeWithText(str(R.string.auto_replay_mail)).assertDoesNotExist()
        route("email")
        compose.waitUntil(15_000) { client.email.emails.state.value !is ReadState.Loading }
        compose.runOnIdle { presentMailbox(summary) }
        compose.onNodeWithTag("email-row-" + summary.emailId).assertIsDisplayed()
        capture("01-mailbox")
        compose.onNodeWithTag("email-row-" + summary.emailId).performTouchInput { longClick() }
        compose.onNodeWithTag("email-batch-read")
            .assertContentDescriptionEquals(str(R.string.text_mark_unread_b10bd76)).assertIsDisplayed().assertHasClickAction()
        compose.onNodeWithTag("email-batch-archive")
            .assertContentDescriptionEquals(str(R.string.email_archive)).assertIsDisplayed().assertHasClickAction()
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)

        compose.onNodeWithTag("email-row-" + summary.emailId).performClick()
        compose.waitForIdle()
        compose.runOnIdle { client.email.detail.accept(client.email.detail.begin(false), message) }
        compose.onNodeWithText(summary.subject).assertExists()
        capture("02-reader")
        compose.onNodeWithTag("mail-recipients-toggle").performClick()
        compose.onNodeWithText("team@example.test").performScrollTo().assertIsDisplayed()
        capture("02b-recipients")
        compose.onNodeWithTag("mail-recipients-toggle").performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.mail_formatted)).performScrollTo().performClick()
        compose.onNodeWithTag("mail-formatted-body").assertIsDisplayed()
        checkFormattedView("revised schedule", "02c-formatted")
        compose.onNodeWithTag("mail-formatted-close").performClick()
        compose.onNodeWithContentDescription(str(R.string.text_reply_b4c9334)).performClick()
        compose.onNodeWithTag("mail-to").assert(hasText("leila@example.test"))
        capture("03-compose")
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.runOnIdle { client.email.detail.accept(client.email.detail.begin(false), message.copy(summary = summary.copy(folder = "screener"))) }
        compose.onNodeWithText(str(R.string.email_screener_allow_once)).performScrollTo()
        capture("04-screener")
        compose.onNodeWithText(str(R.string.email_screener_block)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).assertIsDisplayed()
        capture("04b-confirm")
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()

        route("email-settings")
        compose.waitForIdle()
        compose.runOnIdle {
            client.cancelOperation("email:key-status")
            client.email.keyPublication.accept(client.email.keyPublication.begin(false), EmailKeyPublication("published", 1u, true))
            client.email.settings.accept(client.email.settings.begin(false), EmailSettings(externalPolicy = "external_off", inboundTls = "pq_tls",
                aliases = listOf(EmailAliasItem("studio", "active", true)), domains = listOf(EmailDomainItem("studio.example", "pending_verify", true, listOf("studio"), false))))
        }
        compose.onNodeWithTag("email-settings").assertIsDisplayed()
        compose.onNodeWithText(str(R.string.email_external_off)).assertIsSelected()
        capture("05-settings")
        val replay = compose.onNodeWithText(str(R.string.auto_replay_mail))
        compose.waitUntil(15_000) { client.email.counts.value.automation == flags }
        replay.performScrollTo().assertIsOn().performClick()
        compose.waitUntil(10_000) { client.email.counts.value.automation == flags?.copy(replay = false) }
        replay.assertIsOff()
        capture("05a-mail-switches")
        replay.performScrollTo().performClick()
        compose.waitUntil(10_000) { client.email.counts.value.automation == flags }
        compose.onNodeWithText(str(R.string.email_rotate_key)).performScrollTo().performClick()
        capture("05b-rotate")
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        route("contacts")
        var saved: ContactEntry? = null
        compose.runOnIdle {
            client.contacts.upsert(null, null, ContactInput(nickname = "Leila Haddad", groups = listOf("Design"),
                externalEmails = listOf(ContactExternalEmail("leila@example.test"), ContactExternalEmail("studio@example.test")))) { saved = it }
        }
        compose.waitUntil(15_000) { saved != null && client.contacts.hits.value().orEmpty().any { it.entry.id == saved?.id } }
        compose.onNodeWithText("Leila Haddad").performScrollTo().assertIsDisplayed()
        capture("06-contacts")
        compose.onNodeWithText("Leila Haddad").performClick()
        compose.onNodeWithText("leila@example.test").performScrollTo().assertExists()
        capture("07-contact")
        compose.onNodeWithTag("contact-quick-compose").performScrollTo().performClick()
        compose.onNode(hasText("studio@example.test") and hasAnyAncestor(isPopup())).performClick()
        compose.onNodeWithTag("mail-to").assert(hasText("studio@example.test"))
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithContentDescription(str(R.string.contacts_edit)).performClick()
        compose.onNodeWithTag("contact-email").assertExists()
        capture("08-edit")
    }

    @Test fun readerNavigatesFilteredMailAndReturnsDirectlyToTheList() {
        prepare()
        compose.runOnIdle { client.navigation.messageScope("email") }
        compose.onNodeWithTag("browse-search-entry").performClick()
        val editor = compose.onNodeWithTag("browse-search-editor")
        editor.performTextInput("design")
        editor.performImeAction()
        compose.waitUntil(15_000) { client.email.lastQuery == "design" && !client.isWorking("email:browse") }
        val first = summary.copy(emailId = "first")
        val last = summary.copy(emailId = "last")
        compose.runOnIdle { presentMailbox(first, summary, last) }
        compose.onNodeWithTag("email-row-" + summary.emailId).performClick()
        compose.waitForIdle()
        compose.waitUntil(15_000) { !client.isWorking("email:detail") }
        compose.runOnIdle { client.email.detail.accept(client.email.detail.begin(false), message) }
        val previous = compose.onNodeWithContentDescription(str(R.string.email_previous))
        val next = compose.onNodeWithContentDescription(str(R.string.email_next))
        val reply = compose.onNodeWithContentDescription(str(R.string.text_reply_b4c9334))
        val composeMail = compose.onNodeWithContentDescription(str(R.string.email_compose))
        previous.assertIsDisplayed().assertIsEnabled()
        next.assertIsDisplayed().assertIsEnabled()
        compose.onNodeWithContentDescription(str(R.string.text_move_to_trash_c4056f9)).assertIsDisplayed()
        compose.onNodeWithContentDescription(str(R.string.email_archive)).assertIsDisplayed()
        assertTrue(reply.getUnclippedBoundsInRoot().top > next.getUnclippedBoundsInRoot().bottom)
        capture("reader-actions")
        compose.onNodeWithContentDescription(str(R.string.more)).performClick()
        compose.onNodeWithText(str(R.string.email_star)).assertIsDisplayed()
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
        composeMail.performClick()
        compose.onNodeWithTag("mail-to").assertTextContains("")
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        next.performClick()
        compose.runOnIdle { assertEquals(last.emailId, client.navigation.state.value.current.id) }
        next.assertIsNotEnabled()
        previous.performClick()
        compose.runOnIdle { assertEquals(summary.emailId, client.navigation.state.value.current.id) }
        previous.performClick()
        compose.runOnIdle { assertEquals(first.emailId, client.navigation.state.value.current.id) }
        previous.assertIsNotEnabled()
        compose.onNodeWithContentDescription(str(R.string.text_back_5db5cac)).performClick()
        compose.onNodeWithTag("browse-search-entry").assertTextContains("design")
    }

    @Test fun threadShowsHistoryAndRepliesToTheExpandedMessage() {
        prepare()
        route("email", summary.emailId)
        val earlier = (1..4).map { index ->
            summary.copy(emailId = "earlier-$index", folder = "sent", source = "sent",
                from = "studio@dmsg.net", to = listOf("peer-$index@example.test"), subject = "Original subject")
        }
        val members = earlier + summary
        fun show(selected: EmailSummary) {
            compose.waitForIdle()
            compose.waitUntil(15_000) { !client.isWorking("email:detail") }
            val replyTo = if (selected.source == "sent") selected.to else message.replyTo
            compose.runOnIdle { client.email.detail.accept(client.email.detail.begin(false), message.copy(summary = selected, replyTo = replyTo)) }
            compose.waitForIdle()
            compose.runOnIdle {
                client.cancelOperation("email:thread")
                client.email.thread.accept(client.email.thread.begin(false), members)
            }
        }
        show(summary)
        compose.onNodeWithText(summary.subject).assertIsDisplayed()
        compose.onNodeWithTag("mail-thread-more").performScrollTo().assertIsDisplayed()
        capture("thread-reader")
        compose.onNodeWithTag("mail-thread-more").performClick()
        compose.onNodeWithTag("mail-thread-earlier-2").performScrollTo().performClick()
        show(earlier[1])
        compose.onNodeWithContentDescription(str(R.string.text_reply_b4c9334)).performClick()
        compose.onNodeWithTag("mail-to").assert(hasText("peer-2@example.test"))
        compose.onNodeWithTag("mail-subject").assert(hasText("Re: Original subject"))
    }

    @Test fun pausedUnsubmittedMessageCanReturnToTheEncryptedEditor() {
        prepare()
        route("email")
        val address = "dbckt3mu97gecq800000"
        val composer = MailComposition(to = address)
        val draft = MailDraft(to = address, subject = "Return to editor", body = "Unsubmitted fixture")
        val input = EmailComposeInput(to = listOf(address), subject = draft.subject, text = draft.body)
        compose.runOnIdle { client.accountWorkspace.automation("send", true) }
        compose.waitUntil(15_000) { client.email.counts.value.automation?.send == true }
        compose.runOnIdle { client.email.editors.open(composer) }
        compose.waitUntil(10_000) { client.email.editors.composition.value == composer }
        compose.runOnIdle {
            client.email.checkQueue(input, { fail(it) }) { eligible ->
                assertTrue(eligible)
                client.email.queue(composer.key, draft, input, { fail(it) }) {}
            }
        }
        compose.waitUntil(15_000) { client.email.pendingWork.value.size == 1 }
        val job = client.email.pendingWork.value.single()
        compose.runOnIdle { client.email.jobAction(job.id, "pause") }
        compose.waitUntil(10_000) { client.email.pendingWork.value.singleOrNull()?.state == "paused" }
        val paused = client.email.pendingWork.value.single()
        assertTrue(paused.canCancel && paused.canEdit)
        compose.onNodeWithText(str(R.string.mail_paused)).performScrollTo().performClick()
        val edit = compose.onNodeWithText(str(R.string.email_write_mode))
        edit.assertHasClickAction().performScrollTo().assertIsDisplayed()
        capture("queue-paused")
        // Its owner paused it, so it waits in Mail; the to-do list is for what needs them.
        compose.runOnIdle { client.navigation.push(Route("reminders")) }
        compose.onNodeWithTag("reminders-list").assertIsDisplayed()
        compose.onNodeWithTag("pending-mail").assertDoesNotExist()
        compose.runOnIdle { client.navigation.back() }
        compose.waitUntil(10_000) { compose.onAllNodesWithText(str(R.string.mail_paused)).fetchSemanticsNodes().size == 1 }
        compose.onNodeWithText(str(R.string.mail_paused)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.email_write_mode)).performScrollTo().performClick()
        compose.waitUntil(10_000) { client.email.editors.composition.value == composer && client.email.pendingWork.value.isEmpty() }
        compose.onNodeWithTag("mail-to").assertTextContains(address)
        compose.onNodeWithTag("mail-subject").assertTextContains(draft.subject)
        compose.onNodeWithTag("mail-body").assertTextContains(draft.body)
        capture("queue-returned")
    }

    @Test fun quickComposeKeepsTheContactAccountDraftKey() {
        prepare()
        route("contacts")
        val link = ContactDmsgLink("dbckt3mu97gecq800000", "icpandadao", "ICPandaDAO")
        var saved: ContactEntry? = null
        compose.runOnIdle {
            client.contacts.upsert(null, null, ContactInput(nickname = "Treasury", dmsg = link,
                externalEmails = listOf(ContactExternalEmail("treasury@example.test")))) { saved = it }
        }
        compose.waitUntil(15_000) { saved != null && client.contacts.hits.value().orEmpty().any { it.entry.id == saved?.id } }
        var handles: Map<String, String>? = null
        compose.runOnIdle {
            client.contacts.resolveMailHandles(setOf(link.accountId, "040g2081040g2001040g")) { handles = it }
        }
        compose.waitUntil(10_000) { handles != null }
        assertEquals(mapOf(link.accountId to "@ICPandaDAO"), handles)
        compose.onNodeWithText("Treasury").performScrollTo().performClick()
        compose.onNodeWithTag("contact-quick-compose").performScrollTo().performClick()
        val target = compose.onNode(hasText("@ICPandaDAO") and hasAnyAncestor(isPopup()))
        target.assertIsDisplayed()
        capture("contact-address-menu")
        target.performClick()
        compose.onNodeWithTag("mail-to").assert(hasText("@ICPandaDAO"))
        compose.runOnIdle { assertEquals("to:" + link.accountId, client.email.editors.composition.value?.key) }
    }

    @Test fun typedContactSurvivesRotationAndCanAddressMailWithoutCopying() {
        prepare()
        route("contacts")
        compose.onNodeWithContentDescription(str(R.string.contacts_new)).performClick()
        val address = "rhea@example.test"
        compose.onNodeWithTag("contact-email").performScrollTo().performTextInput(address)
        compose.activityRule.scenario.recreate()
        compose.onNodeWithTag("contact-email").performScrollTo().assert(hasText(address))
        compose.onNodeWithText(str(R.string.text_save_ec8e6d5)).performClick()
        compose.waitUntil(15_000) { client.contacts.detail.value()?.record?.externalEmails?.firstOrNull()?.address == address }
        val composeRow = hasText(address) and hasText(str(R.string.email_compose))
        compose.onNode(composeRow).performScrollTo().performClick()
        compose.onNodeWithTag("mail-to").assert(hasText(address))
        compose.onNodeWithTag("mail-subject").performTextInput("Meeting notes")
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithText(str(R.string.text_keep_draft_89639c8)).performClick()
        compose.onNode(composeRow).performScrollTo().performClick()
        compose.onNodeWithText("Meeting notes").assertExists()
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithText(str(R.string.text_discard_changes_9c7370b)).performClick()
        compose.runOnIdle { client.search.searchAll("rhea") }
        compose.waitUntil(10_000) { client.search.global.value()?.contacts?.any { it.entry.record.effectiveName == address } == true }
    }

    @Test fun pickerSearchesAlternateExternalAddressesInTheChosenField() {
        prepare()
        var saved: ContactEntry? = null
        compose.runOnIdle {
            client.contacts.upsert(null, null, ContactInput(nickname = "Leila", externalEmails = listOf(
                ContactExternalEmail("first@example.test"), ContactExternalEmail("desk@studio.test")))) { saved = it }
        }
        compose.waitUntil(10_000) { saved != null }
        route("email")
        compose.onNodeWithContentDescription(str(R.string.email_compose)).performClick()
        compose.onNodeWithTag("mail-to").performTextInput("@studio")
        compose.onNodeWithContentDescription(str(R.string.email_add_cc_bcc)).performClick()
        compose.onNodeWithContentDescription(str(R.string.contacts_title) + " · " + str(R.string.email_bcc)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.contacts_search)).performTextInput("desk")
        compose.waitUntil(10_000) { compose.onAllNodesWithText("desk@studio.test").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("desk@studio.test").performClick()
        compose.onNodeWithTag("mail-bcc").assert(hasText("desk@studio.test"))
        compose.onNodeWithTag("mail-to").assert(hasText("@studio"))
        compose.onNodeWithTag("mail-cc").assert(hasText(""))
    }

    @Test fun pendingDomainShowsReturnedDnsAndKeepsTheQuotaBoundary() {
        prepare()
        route("email-settings")
        val instructions = ClaimedDomainResponse("studio.test", DomainVerifyRecord("_verify.studio.test", "review-token"), listOf(7 to "mx.studio.test"))
        compose.runOnIdle {
            client.email.settings.accept(client.email.settings.begin(false), EmailSettings(aliasAnnualUsed = 2, aliasAnnualCap = 2,
                domains = listOf(EmailDomainItem("studio.test", "pending_verify", true, listOf("team"), false, instructions = instructions))))
        }
        compose.onNodeWithText(str(R.string.email_create_alias)).performScrollTo().assertIsNotEnabled()
        compose.onNodeWithText(str(R.string.email_verify_dns)).performScrollTo().performClick()
        compose.onNodeWithText("mx.studio.test").assertExists()
        compose.onNodeWithText("review-token").assertExists()
        capture("09-dns")
    }

    private fun openMailWithAttachment(): EmailAttachment {
        val core = compose.runOnIdle { checkNotNull(client.scopedHandle()) }
        val id = core.use { runBlocking { it.seedUiEmail() } }
        route("email", id)
        compose.waitUntil(10_000) { client.email.detail.value()?.summary?.emailId == id }
        return client.email.detail.value()!!.attachments.single().also { assertTrue(it.available) }
    }

    @Test fun filesPickerOffersNamedAttachmentAndContactExport() {
        prepare()
        openMailWithAttachment()
        compose.onNodeWithText("schedule.txt").performScrollTo().performClick()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun fileDialog(name: String) {
            compose.waitUntil(10_000) {
                automation.rootInActiveWindow?.findAccessibilityNodeInfosByText(name)?.isNotEmpty() == true
            }
            saveCapture("system", name.substringBefore("."))
            automation.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK)
            compose.waitUntil(10_000) { compose.activity.hasWindowFocus() }
        }
        fileDialog("schedule.txt")
        route("contacts")
        compose.onNodeWithContentDescription(str(R.string.more)).performClick()
        compose.onNodeWithText(str(R.string.contacts_vcard)).performClick()
        compose.onNodeWithText(str(R.string.contacts_vcard_export)).performClick()
        fileDialog("contacts.vcf")
    }

    @Test fun documentResultsWriteVerifiedBytesAndImportTheChosenVcard() {
        prepare()
        val attachment = openMailWithAttachment()
        val resolver = compose.activity.contentResolver
        val collection = android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI
        val uri = checkNotNull(resolver.insert(collection, android.content.ContentValues().apply {
            put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, "mail-qa-" + java.util.UUID.randomUUID() + ".vcf")
            put(android.provider.MediaStore.MediaColumns.MIME_TYPE, "text/vcard")
        }))
        try {
            // A MediaStore insert can return before the first output stream creates the file.
            resolver.openOutputStream(uri, "wt")!!.close()
            val docs = client.mailDocuments
            compose.runOnIdle { assertTrue(docs.begin(attachment)); docs.result(uri, false) }
            compose.waitUntil(10_000) { resolver.openInputStream(uri)?.use { it.readBytes().decodeToString() } == "hello" }
            val card = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Kai Rivers\r\nEMAIL:kai@example.test\r\nTEL:+12025550106\r\nEND:VCARD\r\n"
            resolver.openOutputStream(uri, "wt")!!.use { it.write(card.toByteArray()) }
            compose.runOnIdle { assertTrue(docs.begin()); docs.result(uri, true) }
            compose.waitUntil(10_000) { client.contacts.hits.value().orEmpty().any { it.entry.record.effectiveName == "Kai Rivers" } }
            val imported = client.contacts.hits.value()!!.first { it.entry.record.effectiveName == "Kai Rivers" }.entry
            route("contacts", imported.id)
            compose.onNodeWithText("+12025550106").performScrollTo().assertIsDisplayed()
            resolver.openOutputStream(uri, "wt")!!.use { it.write(byteArrayOf()) }
            compose.runOnIdle { assertTrue(docs.begin()); docs.result(uri, false) }
            compose.waitUntil(10_000) { resolver.openInputStream(uri)?.use { it.readBytes().decodeToString().contains("END:VCARD") } == true }
            assertTrue(resolver.openInputStream(uri)!!.use { it.readBytes().decodeToString() }.contains("kai@example.test"))
        } finally { resolver.delete(uri, null, null) }
    }

    @Test fun wideSelectionFolderSearchAndBackKeepTheirContext() {
        prepare()
        val activity = compose.activity
        activity.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
        try {
            compose.waitUntil(15_000) { compose.activity.resources.configuration.screenWidthDp >= 840 }
            route("email")
            compose.onNodeWithTag("email-folder").performClick()
            compose.onNodeWithText(str(R.string.email_sent)).assertIsDisplayed().performClick()
            compose.waitForIdle()
            if (client.email.lastFolder != "sent") capture("wide-folder")
            assertEquals("The Sent chip must select its folder in the list pane", "sent", client.email.lastFolder)
            compose.waitUntil(10_000) { client.email.emails.state.value !is ReadState.Loading }
            assertTrue("Sent returned " + client.email.emails.state.value::class.simpleName,
                client.email.emails.state.value is ReadState.Ready)
            val sent = summary.copy(source = "sent", folder = "sent", to = listOf("rita@example.test"))
            compose.runOnIdle { presentMailbox(sent) }
            compose.onNodeWithTag("email-row-" + sent.emailId).performClick()
            compose.waitForIdle()
            compose.waitUntil(15_000) {
                listOf("email:detail", "email:browse", "email:sync").none(client::isWorking)
            }
            // The real empty offline mailbox has finished its refresh. Supply both panes of the same remote snapshot.
            compose.runOnIdle {
                presentMailbox(sent)
                client.email.detail.accept(client.email.detail.begin(false), message.copy(summary = sent, replyTo = sent.to))
            }
            compose.runOnIdle { assertEquals(sent.emailId, client.navigation.state.value.current.id) }
            compose.onNodeWithTag("email-list").performScrollToNode(hasTestTag("email-row-" + sent.emailId))
            compose.onNodeWithTag("email-row-" + sent.emailId).assertIsSelected()
            compose.onNode(hasText(sent.subject) and hasAnyAncestor(hasTestTag("email-detail"))).performScrollTo().assertIsDisplayed()
            capture("10-wide")
            compose.onNodeWithTag("email-row-" + sent.emailId).assertIsDisplayed()
            compose.onNodeWithContentDescription(str(R.string.text_reply_b4c9334)).performClick()
            compose.onNodeWithTag("mail-to").assert(hasText("rita@example.test"))
            compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
            compose.runOnIdle { client.navigation.back() }
            assertEquals("sent", client.email.lastFolder)
        } finally {
            compose.activity.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        }
    }

    @Test fun wideContactOpensItsEditorFromTheBar() {
        prepare()
        compose.activity.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
        try {
            compose.waitUntil(15_000) { compose.activity.resources.configuration.screenWidthDp >= 840 }
            route("contacts")
            var saved: ContactEntry? = null
            compose.runOnIdle {
                client.contacts.upsert(null, null, ContactInput(nickname = "Leila Haddad",
                    externalEmails = listOf(ContactExternalEmail("leila@example.test")))) { saved = it }
            }
            compose.waitUntil(15_000) { saved != null }
            compose.runOnIdle { client.navigation.select(saved!!.id) }
            compose.waitUntil(15_000) { client.contacts.detail.value()?.id == saved!!.id }
            capture("11-wide-contact")
            compose.onNodeWithContentDescription(str(R.string.contacts_edit)).assertIsDisplayed().performClick()
            compose.runOnIdle { assertEquals(saved!!.id, client.contacts.editor.value?.entry?.id) }
            compose.onNodeWithTag("contact-email").assertExists()
            capture("12-wide-edit")
        } finally {
            compose.activity.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        }
    }

    @Test fun discardAndIdentityChangesRequireAnExplicitChoice() {
        prepare()
        route("contacts")
        compose.onNodeWithContentDescription(str(R.string.contacts_new)).performClick()
        compose.onNodeWithTag("contact-email").performScrollTo().performTextInput("invalid")
        compose.onNodeWithText(str(R.string.text_save_ec8e6d5)).assertIsNotEnabled()
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithText(str(R.string.text_keep_editing_4d9eb3d)).performClick()
        compose.onNodeWithTag("contact-email").assert(hasText("invalid"))
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithText(str(R.string.text_discard_changes_9c7370b)).performClick()
        var entry: ContactEntry? = null
        compose.runOnIdle { client.contacts.upsert(null, null, ContactInput(nickname = "Peer",
            dmsg = ContactDmsgLink("10000000000000000000"))) { entry = it } }
        compose.waitUntil(10_000) { entry != null }
        compose.runOnIdle { client.navigation.select(entry!!.id) }
        compose.waitUntil(10_000) { compose.onAllNodesWithText(str(R.string.mail_verify_identity)).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText(str(R.string.mail_verify_identity)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.contacts_mark_verified)).assertIsNotEnabled()
        capture("11-identity")
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        assertNull(client.contacts.detail.value()?.record?.dmsg?.verifiedAt)
    }

    @Test fun keyPublicationAndAliasLimitsHaveDistinctStates() {
        prepare()
        route("email-settings")
        val normal = EmailSettings(aliasLimit = 3, aliasAnnualUsed = 2, aliasAnnualCap = 6,
            aliases = listOf(EmailAliasItem("studio-7c", "paused", false)))
        compose.runOnIdle {
            client.cancelOperation("email:settings")
            client.cancelOperation("email:key-status")
            client.email.settings.accept(client.email.settings.begin(false), normal)
            client.email.keyPublication.accept(client.email.keyPublication.begin(false), EmailKeyPublication("missing", null, true))
        }
        compose.onNodeWithText(str(R.string.mail_alias_year_full)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.email_publish_key)).performScrollTo().assertIsEnabled()
        compose.onNodeWithText(str(R.string.email_rotate_key)).assertDoesNotExist()
        compose.runOnIdle { client.email.keyPublication.accept(client.email.keyPublication.begin(), EmailKeyPublication("published", 2u, true)) }
        compose.onNodeWithText(str(R.string.email_publish_key)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.email_rotate_key)).performScrollTo().assertIsEnabled()
        capture("key-published")
        compose.runOnIdle {
            client.email.keyPublication.accept(client.email.keyPublication.begin(), EmailKeyPublication("published", 2u, false))
            client.email.settings.accept(client.email.settings.begin(), normal.copy(aliasAnnualUsed = 6))
        }
        compose.onNodeWithText(str(R.string.email_rotate_key)).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.mail_alias_year_full)).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(str(R.string.email_create_alias)).assertIsNotEnabled()
        compose.runOnIdle { client.email.keyPublication.fail(client.email.keyPublication.begin(false), "OFFLINE") }
        compose.onNodeWithText(str(R.string.mail_key_unconfirmed)).performScrollTo().assertIsDisplayed()
        capture("alias-limit-key-offline")
    }

    @Test fun invitationLayout() {
        prepare()
        val invitation = message.copy(sanitizedHtml = """
            <table role="presentation"><tr><td><table><tr><td>
            <table role="presentation"><tr><td><a href="https://meet.example.test/weekly" rel="noopener noreferrer" target="_blank">Join with Google Meet</a></td></tr>
            <tr><td><strong>When</strong><br>Friday, 14:00 – 15:00</td></tr>
            <tr><td><strong>Agenda</strong><ul><li>Review designs</li><li>Confirm next steps</li></ul></td></tr>
            <tr><td><a href="https://calendar.example.test/yes" target="_blank">Yes</a></td>
            <td><a href="https://calendar.example.test/no" target="_blank">No</a></td>
            <td><a href="https://calendar.example.test/maybe" target="_blank">Maybe</a></td></tr></table>
            <table><tr><th>Time</th><th>Topic</th></tr><tr><td>14:00</td><td>Design review</td></tr></table>
            </td></tr></table></td></tr></table>
        """.trimIndent(), text = "Plain invitation fallback")
        route("email", summary.emailId)
        compose.runOnIdle { client.email.detail.accept(client.email.detail.begin(false), invitation) }
        compose.onNodeWithText("Plain invitation fallback").assertDoesNotExist()
        checkFormattedView("Join with Google Meet", "invite-inline")
        compose.onNodeWithTag("mail-inline-formatted-body").assertIsDisplayed()
        compose.runOnUiThread {
            val web = checkNotNull(reader())
            assertFalse(web.settings.javaScriptEnabled)
            assertTrue(web.settings.blockNetworkLoads)
            assertFalse(web.settings.allowContentAccess)
            assertFalse(web.settings.allowFileAccess)
            assertFalse("The reader should scroll the invitation with its subject", web.canScrollVertically(1))
        }
        if (arguments.getString("language", "en") == "en") {
            val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
            // WebView exposes its links as virtual accessibility descendants.
            fun awaitNode(matches: (AccessibilityNodeInfo) -> Boolean): AccessibilityNodeInfo {
                fun find(node: AccessibilityNodeInfo): AccessibilityNodeInfo? {
                    if (matches(node)) return node
                    return (0 until node.childCount).firstNotNullOfOrNull { node.getChild(it)?.let(::find) }
                }
                var found: AccessibilityNodeInfo? = null
                compose.waitUntil(5_000) {
                    found = automation.rootInActiveWindow?.let(::find)
                    found != null
                }
                return checkNotNull(found)
            }
            val link = awaitNode {
                it.isClickable && (it.text ?: it.contentDescription)?.contains("Join with Google Meet") == true
            }
            val bounds = android.graphics.Rect().also(link::getBoundsInScreen)
            val origin = IntArray(2)
            compose.runOnUiThread { checkNotNull(reader()).getLocationOnScreen(origin) }
            compose.onNodeWithTag("mail-inline-formatted-body").performTouchInput {
                click(androidx.compose.ui.geometry.Offset(bounds.exactCenterX() - origin[0], bounds.exactCenterY() - origin[1]))
            }
            compose.waitUntil(5_000) { compose.onAllNodesWithText("meet.example.test").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText("https://meet.example.test/weekly").assertIsDisplayed()
            capture("invite-confirm")
            compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
            compose.onNodeWithText(str(R.string.mail_formatted)).performScrollTo()
            val label = "Join with Google Meet · meet.example.test"
            val button = awaitNode { node -> node.actionList.any { it.label == label } }
            assertTrue(button.performAction(button.actionList.single { it.label == label }.id))
            compose.waitUntil(5_000) { compose.onAllNodesWithText("meet.example.test").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText("https://meet.example.test/weekly").assertIsDisplayed()
            compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        }
        compose.onNodeWithText(str(R.string.mail_formatted)).performScrollTo().performClick()
        compose.onNodeWithTag("mail-formatted-body").assertIsDisplayed()
        checkFormattedView("Design review", "invite-full")
    }

    @Test fun richTextPreviewKeepsNumberedListsAndCodeBlocks() {
        prepare()
        route("email")
        compose.runOnIdle {
            client.email.editors.open(MailComposition(to = "@reader", body = "3. Review\n4. Send\n\n```\nx = 1\ny = 2\n```"))
        }
        compose.onNodeWithTag("mail-format-toggle").performClick()
        compose.onNodeWithText(str(R.string.email_preview_mode)).performScrollTo().performClick()
        val preview = compose.onNodeWithTag("mail-formatted-body")
        compose.waitUntil(10_000) { compose.onAllNodesWithTag("mail-formatted-body").fetchSemanticsNodes().isNotEmpty() }
        preview.performScrollTo().assertIsDisplayed()
        checkFormattedView("y = 2", "richtext-preview")
        compose.onNodeWithText(str(R.string.email_write_mode)).performScrollTo().performClick()
        compose.onNodeWithTag("mail-body").assertTextContains("3. Review", substring = true)
    }

    @Test fun composeSurvivesSwitchingAppsAndUnlocking() {
        prepare()
        route("email")
        compose.onNodeWithContentDescription(str(R.string.email_compose)).performClick()
        compose.onNodeWithTag("mail-to").performTextInput("peer@example.test")
        compose.onNodeWithTag("mail-subject").performTextInput("Unsent subject")
        compose.onNodeWithTag("mail-body").performTextInput("Keep this paragraph.")
        capture("compose")
        compose.runOnIdle { client.background() }
        compose.runOnIdle { client.foreground() }
        compose.waitUntil(10_000) { !client.state.value.concealed }
        compose.onNodeWithTag("mail-body").assertTextContains("Keep this paragraph.")
        compose.onNodeWithTag("mail-body").performTextInput(" Second paragraph.")
        compose.runOnIdle { client.lock() }
        compose.waitUntil(10_000) { !client.state.value.unlocked && !client.state.value.busy }
        compose.onNodeWithTag("mail-body").assertDoesNotExist()
        compose.runOnIdle { client.perform({ it.unlockUiFixture() }, transition = true) }
        compose.waitUntil(10_000) { client.state.value.unlocked && client.email.editors.composition.value != null }
        compose.onNodeWithTag("mail-to").assertTextContains("peer@example.test")
        compose.onNodeWithTag("mail-subject").assertTextContains("Unsent subject")
        compose.onNodeWithTag("mail-body").assertTextContains("Keep this paragraph. Second paragraph.")
    }

    @Test fun mailboxMenuAndAccountContacts() {
        prepare()
        compose.runOnIdle { client.navigation.messageScope("messages") }
        compose.onNode(hasText(str(R.string.text_letters_cfbff5c)) and hasAnyAncestor(hasScrollAction())).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.email_title)).performScrollTo().performClick()
        val folder = compose.onNodeWithTag("email-folder")
        folder.assertIsDisplayed()
        val back = compose.onNodeWithContentDescription(str(R.string.text_back_5db5cac))
        back.assertDoesNotExist()
        val inbox = when (arguments.getString("language")) {
            "zh-Hans" -> "收件箱"
            "zh-Hant" -> "收件匣"
            else -> str(R.string.text_inbox_2cd8ee3)
        }
        folder.assertTextContains(inbox)
        compose.waitUntil(15_000) { client.email.emails.state.value !is ReadState.Loading }
        compose.runOnIdle { presentMailbox(summary) }
        capture("mailbox-bar")
        compose.onNodeWithTag("email-row-" + summary.emailId).performClick()
        back.assertIsDisplayed().performClick()
        folder.assertIsDisplayed()
        back.assertDoesNotExist()
        folder.performClick()
        capture("mailbox-folders")
        compose.onNodeWithText(str(R.string.email_sent)).performClick()
        compose.waitUntil(10_000) { client.email.lastFolder == "sent" }
        val bottom = hasAnyAncestor(hasTestTag("workspace-navigation"))
        compose.onNode(bottom and hasText(str(R.string.contacts_title))).assertDoesNotExist()
        compose.onNode(bottom and hasText(str(R.string.text_account_4ab56e9))).performClick()
        val contacts = compose.onNodeWithText(str(R.string.contacts_title))
        contacts.performScrollTo()
        capture("account-home")
        contacts.performClick()
        compose.onNodeWithTag("contacts-list").assertExists()
        capture("account-contacts")
        assertEquals(Workspace.ACCOUNT, client.navigation.state.value.workspace)
    }

    @Test fun siblingMailboxesAndFilteredTrashHavePredictableActions() {
        prepare()
        compose.runOnIdle { client.navigation.messageScope("messages") }
        compose.onNode(hasText(str(R.string.text_letters_cfbff5c)) and hasAnyAncestor(hasScrollAction())).assertDoesNotExist()
        compose.onNodeWithText(str(R.string.email_title)).performScrollTo().performClick()
        compose.onNodeWithTag("email-folder").performClick()
        compose.onNodeWithText(str(R.string.email_trash)).performClick()
        compose.waitUntil(10_000) { client.email.lastFolder == "trash" && client.email.emails.state.value is ReadState.Ready }
        compose.runOnIdle { client.email.emails.accept(client.email.emails.begin(), listOf(summary.copy(folder = "trash"))) }
        compose.onNodeWithText(str(R.string.email_empty_trash)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.email_empty_trash_confirm_body)).assertExists()
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        compose.onNodeWithTag("browse-search-entry").performClick()
        compose.onNodeWithTag("browse-search-editor").performTextInput("design")
        compose.waitUntil(10_000) { client.email.lastQuery == "design" && client.email.emails.state.value is ReadState.Ready }
        compose.runOnIdle { client.email.emails.accept(client.email.emails.begin(), listOf(summary.copy(folder = "trash"))) }
        compose.onNodeWithText(str(R.string.email_empty_trash)).assertDoesNotExist()
        compose.onNodeWithTag("browse-cancel").performClick()
        compose.onNodeWithText(str(R.string.text_conversations_23a085e)).performScrollTo().performClick()
        assertEquals(listOf(Route("messages")), client.navigation.state.value.stack)
    }

    @Test fun aliasDomainLibraryAndExternalRulesExposeTheirNextAction() {
        prepare()
        route("email-settings")
        compose.runOnIdle { client.email.settings.accept(client.email.settings.begin(false), EmailSettings()) }
        compose.onNodeWithText(str(R.string.email_create_alias)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.email_alias_custom)).performClick()
        compose.onNode(hasSetTextAction() and hasAnyAncestor(isDialog())).performTextReplacement("studio-desk")
        capture("12-alias")
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        compose.onNodeWithText(str(R.string.email_add_domain)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.email_continue_dns)).assertIsNotEnabled()
        compose.onNodeWithText(str(R.string.email_domain_label)).performTextInput("studio.example")
        compose.onNodeWithText(str(R.string.email_continue_dns)).assertIsEnabled()
        capture("13-add-domain")
        compose.onNodeWithText(str(R.string.text_close_6cf4a77)).performClick()

        route("email")
        compose.onNodeWithContentDescription(str(R.string.email_compose)).performClick()
        compose.onNodeWithContentDescription(str(R.string.text_attach_from_files_d9fc92f)).performClick()
        compose.waitUntil(10_000) { compose.onAllNodesWithText("Project materials").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Project materials").performClick()
        compose.onNodeWithText(str(R.string.empty_folder)).assertExists()
        capture("14-library")
        compose.onNodeWithText(str(R.string.text_close_6cf4a77)).performClick()
        compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()

        route("contacts")
        compose.onNodeWithText(str(R.string.contacts_blocked)).performScrollTo().performClick()
        compose.onNode(hasSetTextAction()).performTextInput("@sample.test")
        compose.onNodeWithText(str(R.string.contacts_block)).performClick()
        compose.waitUntil(10_000) { client.contacts.projection.value.blocksAddress("user@sample.test") }
        compose.onNodeWithText("sample.test").performScrollTo().assertIsDisplayed()
        capture("15-block-rules")
        compose.onNodeWithText(str(R.string.contacts_unblock)).performClick()
        compose.onNodeWithText(str(R.string.text_cancel_998b9c4)).performClick()
        assertTrue(client.contacts.projection.value.blocksAddress("user@sample.test"))
    }
}
