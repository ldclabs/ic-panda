package net.dmsg.android.ui

import android.icu.text.ListFormatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.automirrored.outlined.FormatListBulleted
import androidx.compose.material.icons.automirrored.outlined.Send
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

@Composable
internal fun EmailComposeDialog(
    client: ClientController,
    composition: MailComposition,
) {
    val draftKey = composition.key
    val initialFrom = composition.from
    fun onDismiss() {
        client.email.editors.close(composition)
    }
    val settingsState by client.email.settings.state.collectAsStateWithLifecycle()
    val initial = remember(draftKey) { MailDraft(from = initialFrom, to = composition.to, cc = composition.cc, subject = composition.subject, body = composition.body) }
    var draft by remember(draftKey) { mutableStateOf(client.email.editors.draft(draftKey) ?: initial) }
    var sending by remember { mutableStateOf(false) }
    var deliveryPlanId by remember { mutableStateOf<String?>(null) }
    var confirmPlaintextRecipients by remember { mutableStateOf<List<String>?>(null) }
    var confirmExpiredPqmail by remember { mutableStateOf<EmailSendPlan?>(null) }
    var conflictedPqmailRecipients by remember { mutableStateOf<List<String>>(emptyList()) }
    var confirmForgetConflictKey by remember { mutableStateOf(false) }
    // The expired-key dialog only covers its own recipients; others still need the plaintext one.
    var expiredKeysForgotten by remember { mutableStateOf(false) }
    fun edit(next: MailDraft) {
        if (sending) return
        draft = next
        deliveryPlanId = null
        confirmPlaintextRecipients = null
        confirmExpiredPqmail = null
        conflictedPqmailRecipients = emptyList()
        confirmForgetConflictKey = false
        expiredKeysForgotten = false
        client.email.editors.edit(draftKey, next.takeUnless { it == initial })
    }
    var deciding by remember { mutableStateOf(false) }
    fun close() { if (draft != initial) deciding = true else onDismiss() }
    var showCcBcc by remember { mutableStateOf(draft.cc.isNotBlank() || draft.bcc.isNotBlank()) }
    var previewing by remember(draftKey) { mutableStateOf(false) }
    LaunchedEffect(draft.bodyFormat) { if (draft.bodyFormat != "markdown") previewing = false }
    var pickingFiles by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var refused by remember { mutableStateOf(false) }
    var pickTarget by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(Unit) {
        if (settingsState.valueOrNull() == null) {
            client.email.loadSettings()
        }
    }

    val fromChoices = remember(settingsState, initialFrom) {
        val cfg = settingsState.valueOrNull()
        buildList {
            if (initialFrom.endsWith("@dmsg.net") && !privacyAlias(initialFrom)) add(initialFrom)
            if (cfg == null) return@buildList
            cfg.aliases.filter { it.status == "active" && it.outboundEnabled }.forEach {
                add("${it.aliasNorm}@dmsg.net")
            }
            val seenDomains = LinkedHashSet<String>()
            cfg.domains.filter { it.status == "active_full" && it.outboundEnabled && !it.reputationSuspended }.forEach { d ->
                val senders = d.senders.ifEmpty { listOf("me") }
                senders.forEach { s ->
                    val addr = "$s@${d.domainNorm}"
                    if (seenDomains.add(addr)) add(addr)
                }
            }
            cfg.domainBindings.filter { it.outboundEnabled && !it.reputationSuspended }.forEach { b ->
                b.prefixes.filter { it.status == "active" }.forEach { p ->
                    val addr = "${p.localPart}@${b.domainNorm}"
                    if (seenDomains.add(addr)) add(addr)
                }
            }
        }
    }

    val toList = mailAddresses(draft.to)
    val ccList = mailAddresses(draft.cc)
    val bccList = mailAddresses(draft.bcc)
    val allRecipients = toList + ccList + bccList
    val invalid = allRecipients.any { !validMailRecipient(it) }
    val externalCount = allRecipients.count { externalMailRecipient(it, draft.from) }
    val incompatibleAlias = privacyAlias(draft.from) && externalCount < allRecipients.size
    val externalBlockedByPlan = settingsState.valueOrNull()?.outboundAllowed == false && externalCount > 0
    val availableFrom = draft.from.isBlank() || draft.from in fromChoices
    val needsHtml = draft.bodyFormat == "markdown" && (previewing || draft.attachments.isNotEmpty())
    val markdownSource = draft.body.takeIf { needsHtml }
    var renderedSource by remember(draftKey) { mutableStateOf<String?>(null) }
    var renderedResult by remember(draftKey) { mutableStateOf<Result<String>?>(null) }
    var lastHtmlBytes by remember(draftKey) { mutableIntStateOf(0) }
    LaunchedEffect(markdownSource, previewing) {
        if (markdownSource == null) {
            renderedSource = null
            renderedResult = null
            if (draft.bodyFormat != "markdown") lastHtmlBytes = 0
            return@LaunchedEffect
        }
        if (markdownSource.isBlank()) {
            renderedSource = markdownSource
            renderedResult = Result.success("")
            lastHtmlBytes = 0
            return@LaunchedEffect
        }
        if (!previewing) delay(150)
        val result = withContext(Dispatchers.Default) {
            runCatching { net.dmsg.core.renderEmailMarkdown(markdownSource) }
        }
        renderedSource = markdownSource
        renderedResult = result
        result.getOrNull()?.let { lastHtmlBytes = it.toByteArray().size }
    }
    val currentResult = renderedResult?.takeIf { renderedSource == markdownSource }
    val previewHtml = currentResult?.getOrNull()
    val attachmentPlan = remember(draft.attachments, draft.subject, draft.body, draft.bodyFormat, previewHtml, lastHtmlBytes, externalCount) {
        val bodyBytes = draft.body.toByteArray().size
        val htmlBytes = if (draft.bodyFormat == "markdown") {
            previewHtml?.toByteArray()?.size ?: lastHtmlBytes.takeIf { it > 0 } ?: bodyBytes
        } else 0
        classifyEmailAttachments(
            items = draft.attachments,
            basePayloadBytes = draft.subject.toByteArray().size + bodyBytes + htmlBytes,
            hasExternal = externalCount > 0,
        )
    }
    val canSend = currentResult?.isFailure != true && !sending && !draft.uncertain && !invalid && !incompatibleAlias && !externalBlockedByPlan && availableFrom &&
        toList.isNotEmpty() &&
        allRecipients.size <= 20 &&
        attachmentPlan.oversized.isEmpty() &&
        (draft.subject.isNotBlank() || draft.body.isNotBlank() || draft.attachments.isNotEmpty())

    fun composeInput(confirmPlaintext: Boolean, resetExpiredPqmail: Boolean = false) = EmailComposeInput(
            fromAddress = draft.from.ifEmpty { null }, to = toList, cc = ccList, bcc = bccList,
            subject = draft.subject.trim(), text = draft.body, bodyFormat = draft.bodyFormat,
            libraryAttachments = draft.attachments,
            cloudAttachmentExpiresInMs = if (attachmentPlan.cloudCount > 0) draft.expiryDays.toULong() * 86_400_000uL else null,
            inReplyTo = composition.inReplyTo, threadId = composition.threadId,
            confirmPlaintextRecipients = confirmPlaintext,
            resetExpiredPqmailPins = resetExpiredPqmail,
            deliveryPlanId = deliveryPlanId,
        )

    fun applyFormat(action: MailFormatAction) {
        if (sending) return
        val sel = client.email.editors.selection("body")
        val next = applyMailMarkdown(
            draft.body,
            sel?.first ?: draft.body.length,
            sel?.second ?: draft.body.length,
            action,
        )
        client.email.editors.select("body", next.selectionStart, next.selectionEnd)
        edit(draft.copy(body = next.value, bodyFormat = "markdown"))
        error = null
    }

    fun dispatchSend(confirmPlaintext: Boolean, resetExpiredPqmail: Boolean = false) {
        if (!canSend) return
        sending = true
        error = null
        refused = false
        conflictedPqmailRecipients = emptyList()
        confirmForgetConflictKey = false
        val input = composeInput(confirmPlaintext, resetExpiredPqmail)
        val editing = draft
        client.email.checkQueue(input, onError = { code ->
            sending = false
            error = emailSendError(code)
        }) { queued ->
            if (client.email.editors.composition.value?.key != draftKey || draft != editing) {
                sending = false
                return@checkQueue
            }
            if (queued) {
                client.email.queue(draftKey, draft, input, onError = { code ->
                    sending = false
                    error = emailSendError(code)
                }) {
                    sending = false
                    client.noticeText(str(R.string.text_pending_3f118eb))
                    onDismiss()
                }
                return@checkQueue
            }
            // If a lock or background transition interrupts the result, the draft must first be reconciled with Sent.
            client.email.editors.edit(draftKey, draft.copy(uncertain = true))
            client.email.send(input, onError = { code ->
                sending = false
                if (code in setOf("EXECUTION_UNKNOWN", "RESULT_EXPIRED", "PENDING")) edit(draft.copy(uncertain = true))
                else {
                    edit(draft)
                    refused = code == "FORBIDDEN"
                    error = emailSendError(code)
                }
            }) { result ->
                sending = false
                client.email.editors.edit(draftKey, null)
                client.noticeText(when {
                    result.pending -> str(R.string.text_pending_3f118eb)
                    result.undelivered.isEmpty() -> str(R.string.mail_sent_ok)
                    else -> partlyDelivered(result.undelivered)
                })
                onDismiss()
            }
        }
    }

    fun send() {
        if (!canSend) return
        sending = true
        error = null
        conflictedPqmailRecipients = emptyList()
        confirmForgetConflictKey = false
        expiredKeysForgotten = false
        client.email.planSend(composeInput(false), onError = { code ->
            sending = false
            refused = code == "FORBIDDEN"
            error = emailSendError(code)
        }) { plan ->
            deliveryPlanId = plan.deliveryPlanId
            sending = false
            when {
                plan.conflictedPqmailRecipients.isNotEmpty() -> {
                    conflictedPqmailRecipients = plan.conflictedPqmailRecipients
                    error = str(
                        R.string.email_pqmail_key_conflict,
                        plan.conflictedPqmailRecipients.joinToString(", "),
                    )
                }
                plan.expiredPqmailRecipients.isNotEmpty() -> {
                    confirmExpiredPqmail = plan
                }
                plan.plaintextRecipients.isNotEmpty() -> {
                    confirmPlaintextRecipients = plan.plaintextRecipients
                }
                else -> dispatchSend(false)
            }
        }
    }
    val formScroll = rememberScrollState()
    LaunchedEffect(error, draft.uncertain) { if (error != null || draft.uncertain) formScroll.scrollTo(0) }
    var choosingSender by remember { mutableStateOf(false) }
    val initialFocus = remember { client.email.editors.focused ?: "to".takeIf { draft == initial && draft.to.isEmpty() } }
    EditorForm(str(if (composition.inReplyTo == null) R.string.email_new_email else R.string.text_reply_b4c9334),
        str(R.string.text_send_06acd73), canSend, sending, ::close, ::send,
        actionModifier = Modifier.testTag("mail-send"), actionIcon = Icons.AutoMirrored.Outlined.Send, tools = {
            IconToggleButton(
                checked = draft.bodyFormat == "markdown",
                enabled = !sending,
                onCheckedChange = { enabled ->
                    edit(draft.copy(bodyFormat = if (enabled) "markdown" else "plain"))
                    if (!enabled) previewing = false
                },
                modifier = Modifier.testTag("mail-format-toggle"),
            ) {
                Icon(Icons.Outlined.TextFormat, str(R.string.email_rich_text))
            }
            IconButton(enabled = !sending, onClick = { pickingFiles = true }) {
                Icon(Icons.Outlined.AttachFile, str(R.string.text_attach_from_files_d9fc92f))
            }
        }) {
        Column(Modifier.fillMaxWidth().verticalScroll(formScroll).padding(vertical = 12.dp),
            verticalArrangement = Arrangement.Top) {
            error?.let { issue ->
                Notice(issue, warning = true) {
                    if (conflictedPqmailRecipients.isNotEmpty()) {
                        TextButton(
                            enabled = !sending,
                            onClick = { confirmForgetConflictKey = true },
                        ) {
                            Text(str(R.string.email_pqmail_forget_key))
                        }
                    } else if (refused) {
                        TextButton(onClick = { onDismiss(); client.navigation.open("contacts") }) {
                            Text(str(R.string.contacts_title))
                        }
                    }
                }
            }
            if (draft.uncertain) {
                Notice(str(R.string.mail_uncertain), warning = true) {
                    TextButton(onClick = {
                        edit(draft.copy(checkedSent = true))
                        client.email.browse("sent", "")
                        onDismiss()
                        client.navigation.open("messages")
                        client.navigation.push(Route("email", field = "sent"))
                    }) { Text(str(R.string.mail_check_sent)) }
                }
                if (draft.checkedSent) TextButton(onClick = { edit(draft.copy(uncertain = false, checkedSent = false)) }) {
                    Text(str(R.string.mail_checked_sent))
                }
            }
            val targets = if (showCcBcc) listOf("to", "cc", "bcc") else listOf("to")
            for (target in targets) {
                val value = when (target) { "cc" -> draft.cc; "bcc" -> draft.bcc; else -> draft.to }
                val label = str(when (target) { "cc" -> R.string.email_cc; "bcc" -> R.string.email_bcc; else -> R.string.text_to_50fd5b7 })
                Row(Modifier.fillMaxWidth().heightIn(min = 52.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(label, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    ComposeMailField(client.email.editors, target, initialFocus, value, label, Modifier.weight(1f).padding(horizontal = 8.dp)
                        .testTag("mail-" + target), !sending, keyboard = mailboxKeyboard) { next ->
                        edit(when (target) { "cc" -> draft.copy(cc = next); "bcc" -> draft.copy(bcc = next); else -> draft.copy(to = next) })
                        error = null
                    }
                    IconButton(enabled = !sending, onClick = { pickTarget = target }) {
                        Icon(Icons.Outlined.PersonAdd, str(R.string.contacts_title) + " · " + label)
                    }
                    if (target == "to") IconToggleButton(checked = showCcBcc, enabled = !sending, onCheckedChange = { showCcBcc = it }) {
                        Icon(if (showCcBcc) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, str(R.string.email_add_cc_bcc))
                    }
                }
                HorizontalDivider()
            }
            Box {
                val hasChoices = fromChoices.isNotEmpty() || draft.from.isNotBlank()
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(enabled = hasChoices && !sending) { choosingSender = true },
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(str(R.string.email_sender), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(draft.from.ifEmpty { str(R.string.text_account_4ab56e9) }, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge)
                    if (hasChoices) Icon(Icons.Outlined.ArrowDropDown, null)
                }
                DropdownMenu(choosingSender, { choosingSender = false }) {
                    (listOf("") + fromChoices).distinct().forEach { address ->
                        DropdownMenuItem(text = { Text(address.ifEmpty { str(R.string.text_account_4ab56e9) }) },
                            leadingIcon = { if (draft.from == address) Icon(Icons.Outlined.Check, null) },
                            onClick = { edit(draft.copy(from = address)); choosingSender = false })
                    }
                }
            }
            HorizontalDivider()
            if (!availableFrom) Text(str(R.string.mail_choose_sender), color = MaterialTheme.colorScheme.error)
            if (settingsState is ReadState.Failed || settingsState is ReadState.Stale) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(str(R.string.mail_sender_addresses_unavailable), modifier = Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    TextButton(onClick = { client.email.loadSettings() }) { Text(str(R.string.text_try_again_672e778)) }
                }
            }
            if (allRecipients.size > 20) {
                Notice(text = str(R.string.email_max_recipients), warning = true)
            } else if (invalid) {
                Text(str(R.string.mail_recipient_invalid), color = MaterialTheme.colorScheme.error)
            } else if (incompatibleAlias) {
                Text(str(R.string.mail_alias_recipients), color = MaterialTheme.colorScheme.error)
            } else if (externalBlockedByPlan) {
                Notice(text = str(R.string.mail_outbound_plan_required), warning = true)
            } else if (externalCount > 0) {
                Text(str(R.string.mail_external_delivery), style = MaterialTheme.typography.bodyMedium)
            } else if (allRecipients.isNotEmpty()) {
                Text(
                    text = str(R.string.mail_key_check),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.primary,
                )
            }
            ComposeMailField(client.email.editors, "subject", initialFocus, draft.subject, str(R.string.email_subject), Modifier.fillMaxWidth()
                .testTag("mail-subject").padding(vertical = 14.dp), !sending, placeholder = true) {
                edit(draft.copy(subject = it)); error = null
            }
            HorizontalDivider()
            if (draft.bodyFormat == "markdown") {
                Box(Modifier.fillMaxWidth().padding(top = 12.dp).testTag("mail-format-mode")) {
                    SegmentedChoice(
                        labels = listOf(str(R.string.email_write_mode), str(R.string.email_preview_mode)),
                        selected = if (previewing) 1 else 0,
                        enabled = !sending,
                    ) { previewing = it == 1 }
                }
                if (!previewing) {
                    val toolbarScroll = rememberScrollState()
                    Row(
                        Modifier.fillMaxWidth().horizontalScroll(toolbarScroll).padding(top = 4.dp)
                            .testTag("mail-format-toolbar"),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.BOLD) }, modifier = Modifier.testTag("mail-format-bold")) {
                            Icon(Icons.Outlined.FormatBold, str(R.string.email_format_bold))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.ITALIC) }, modifier = Modifier.testTag("mail-format-italic")) {
                            Icon(Icons.Outlined.FormatItalic, str(R.string.email_format_italic))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.STRIKE) }, modifier = Modifier.testTag("mail-format-strike")) {
                            Icon(Icons.Outlined.StrikethroughS, str(R.string.email_format_strike))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.HEADING) }, modifier = Modifier.testTag("mail-format-heading")) {
                            Icon(Icons.Outlined.Title, str(R.string.email_format_heading))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.BULLET_LIST) }, modifier = Modifier.testTag("mail-format-ul")) {
                            Icon(Icons.AutoMirrored.Outlined.FormatListBulleted, str(R.string.email_format_bullet_list))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.NUMBERED_LIST) }, modifier = Modifier.testTag("mail-format-ol")) {
                            Icon(Icons.Outlined.FormatListNumbered, str(R.string.email_format_numbered_list))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.QUOTE) }, modifier = Modifier.testTag("mail-format-quote")) {
                            Icon(Icons.Outlined.FormatQuote, str(R.string.email_format_quote))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.CODE) }, modifier = Modifier.testTag("mail-format-code")) {
                            Icon(Icons.Outlined.Code, str(R.string.email_format_code))
                        }
                        IconButton(enabled = !sending, onClick = { applyFormat(MailFormatAction.LINK) }, modifier = Modifier.testTag("mail-format-link")) {
                            Icon(Icons.Outlined.Link, str(R.string.email_format_link))
                        }
                    }
                }
            }
            currentResult?.exceptionOrNull()?.let {
                Notice(emailSendError(client.errorCode(it)), warning = true)
            }
            if (draft.bodyFormat == "markdown" && previewing) {
                if (currentResult?.isFailure != true) {
                    Box(Modifier.fillMaxWidth().heightIn(min = 200.dp).padding(vertical = 16.dp).testTag("mail-compose-preview")) {
                        if (currentResult == null) {
                            CircularProgressIndicator()
                        } else if (previewHtml != null && previewHtml.isBlank()) {
                            Text(
                                str(R.string.email_preview_empty),
                                style = MaterialTheme.typography.bodyMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        } else if (previewHtml != null) {
                            MailHtml(
                                html = previewHtml,
                                remote = false,
                                client = client,
                                modifier = Modifier.fillMaxWidth().height(260.dp),
                                nestedScroll = true,
                            )
                        }
                    }
                }
            } else {
                ComposeMailField(client.email.editors, "body", initialFocus, draft.body, str(R.string.text_message_373be16), Modifier.fillMaxWidth()
                    .testTag("mail-body").heightIn(min = 200.dp).padding(vertical = 16.dp), !sending,
                    placeholder = true, multiline = true) {
                    edit(draft.copy(body = it)); error = null
                }
            }
            draft.attachments.forEachIndexed { idx, att ->
                val isCloud = idx < attachmentPlan.modes.size && attachmentPlan.modes[idx] == EmailAttachmentMode.CLOUD
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        if (isCloud) Icons.Outlined.Link else Icons.Outlined.AttachFile,
                        null,
                        tint = MaterialTheme.colorScheme.primary,
                    )
                    Column(Modifier.weight(1f)) {
                        Text(att.name, style = MaterialTheme.typography.bodyMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        val meta = if (isCloud) {
                            "${formatEmailSizeBytes(att.size)} · ${str(R.string.email_cloud_link_badge)}"
                        } else {
                            formatEmailSizeBytes(att.size)
                        }
                        Text(
                            text = meta,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (isCloud) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(
                        enabled = !sending,
                        onClick = { edit(draft.copy(attachments = draft.attachments - att)) },
                    ) {
                        Icon(Icons.Outlined.Close, str(R.string.text_remove_78190c6))
                    }
                }
            }
            if (attachmentPlan.cloudCount > 0) {
                Notice(text = str(R.string.mail_file_limits))
                Text(
                    text = str(R.string.email_cloud_expires_after),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                BrowseScopes {
                    BrowseChoice(label = str(R.string.text_1_day_2c85bc8), selected = draft.expiryDays == 1) { edit(draft.copy(expiryDays = 1)) }
                    BrowseChoice(label = str(R.string.text_7_days_bd55de3), selected = draft.expiryDays == 7) { edit(draft.copy(expiryDays = 7)) }
                    BrowseChoice(label = str(R.string.email_cloud_30_days), selected = draft.expiryDays == 30) { edit(draft.copy(expiryDays = 30)) }
                }
            }
        }
    }

    confirmPlaintextRecipients?.let { recipients ->
        AlertDialog(
            onDismissRequest = { confirmPlaintextRecipients = null },
            title = { Text(str(R.string.email_plaintext_group_confirm_title)) },
            text = { Text(str(R.string.email_plaintext_group_confirm_body, recipients.joinToString(", "))) },
            confirmButton = {
                TextButton(onClick = {
                    confirmPlaintextRecipients = null
                    dispatchSend(confirmPlaintext = true, resetExpiredPqmail = expiredKeysForgotten)
                }) {
                    Text(str(R.string.email_plaintext_group_confirm_action), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmPlaintextRecipients = null }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    confirmExpiredPqmail?.let { plan ->
        AlertDialog(
            onDismissRequest = { confirmExpiredPqmail = null },
            title = { Text(str(R.string.email_pqmail_expired_title)) },
            text = { Text(str(R.string.email_pqmail_expired_body, plan.expiredPqmailRecipients.joinToString(", "))) },
            confirmButton = {
                TextButton(onClick = {
                    confirmExpiredPqmail = null
                    if (plan.plaintextRecipients.isNotEmpty()) {
                        expiredKeysForgotten = true
                        confirmPlaintextRecipients = plan.plaintextRecipients
                    } else {
                        dispatchSend(confirmPlaintext = true, resetExpiredPqmail = true)
                    }
                }) {
                    Text(str(R.string.email_pqmail_expired_action), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmExpiredPqmail = null }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    if (confirmForgetConflictKey && conflictedPqmailRecipients.isNotEmpty()) {
        val targets = conflictedPqmailRecipients
        AlertDialog(
            onDismissRequest = { confirmForgetConflictKey = false },
            title = { Text(str(R.string.email_pqmail_conflict_forget_title)) },
            text = { Text(str(R.string.email_pqmail_conflict_forget_body, targets.joinToString(", "))) },
            confirmButton = {
                TextButton(onClick = {
                    confirmForgetConflictKey = false
                    sending = true
                    client.email.forgetPqmailPins(
                        targets,
                        onError = { code ->
                            sending = false
                            error = errorText(code)
                        },
                    ) {
                        sending = false
                        conflictedPqmailRecipients = emptyList()
                        error = null
                        client.noticeText(str(R.string.email_pqmail_forget_key_done))
                    }
                }) {
                    Text(str(R.string.email_pqmail_forget_key), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmForgetConflictKey = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    if (deciding) AlertDialog(onDismissRequest = { deciding = false },
        title = { Text(str(R.string.text_keep_your_changes_01fdac5)) },
        confirmButton = { TextButton(onClick = ::onDismiss) { Text(str(R.string.text_keep_draft_89639c8)) } },
        dismissButton = { TextButton(onClick = { client.email.editors.edit(draftKey, null); onDismiss() }) { Text(str(R.string.text_discard_changes_9c7370b)) } })
    pickTarget?.let { target ->
        MailContactPicker(client, close = { pickTarget = null }) { picked ->
            fun append(value: String) = appendMailRecipient(value, picked.address, picked.accountId)
            edit(when (target) { "cc" -> draft.copy(cc = append(draft.cc)); "bcc" -> draft.copy(bcc = append(draft.bcc)); else -> draft.copy(to = append(draft.to)) })
            pickTarget = null
        }
    }

    if (pickingFiles) {
        val path = remember { mutableStateListOf("root") }
        val folder = path.last()
        val store = remember(folder) { ReadStore<Pair<List<LibraryFolder>, List<LibraryFile>>>() }
        val library by store.state.collectAsStateWithLifecycle()
        fun load() {
            val request = store.begin()
            client.perform({ parseFiles(it.files(folder).json) }, key = "mail:attach-files", replace = true, quiet = true,
                onError = { store.fail(request, it) }) { store.accept(request, it) }
        }
        LaunchedEffect(folder) { load() }
        AlertDialog(
            onDismissRequest = { pickingFiles = false },
            title = { Text(str(R.string.text_attach_from_files_d9fc92f)) },
            text = {
                Column(
                    Modifier.fillMaxWidth().heightIn(max = 360.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    ReadFeedback(library, ::load)
                    val listing = library.valueOrNull()
                    if (folder != "root") ListRow(str(R.string.text_back_5db5cac), icon = Icons.Outlined.ArrowUpward) {
                        path.removeAt(path.lastIndex)
                    }
                    listing?.first.orEmpty().forEach { child ->
                        ListRow(child.name, icon = Icons.Outlined.Folder) { path.add(child.id) }
                    }
                    if (listing != null && listing.first.isEmpty() && listing.second.isEmpty()) Text(str(R.string.empty_folder))
                    val files = listing?.second.orEmpty()
                    files.forEach { file ->
                        val overLimit = file.size > EMAIL_CLOUD_ATTACHMENT_MAX_BYTES
                        val already = draft.attachments.any { it.file == file.id && it.version == file.version }
                        ListRow(
                            headline = file.name,
                            supporting = if (overLimit) {
                                "${formatEmailSizeBytes(file.size)} · ${str(R.string.email_cloud_over_100mib)}"
                            } else {
                                formatEmailSizeBytes(file.size)
                            },
                            enabled = !overLimit && !already,
                        ) {
                            edit(draft.copy(attachments = draft.attachments + EmailLibraryAttachment(
                                file = file.id,
                                version = file.version,
                                name = file.name,
                                size = file.size,
                            )))
                            pickingFiles = false
                        }
                    }
                    Text(
                        text = str(R.string.mail_file_limits),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = { pickingFiles = false }) { Text(str(R.string.text_close_6cf4a77)) }
            },
        )
    }
}

internal fun partlyDelivered(recipients: List<String>): String =
    str(R.string.email_partly_delivered, ListFormatter.getInstance(AppLanguage.locale()).format(recipients))

internal fun emailSendError(code: String): String = when (code) {
    "FORBIDDEN" -> str(R.string.mail_send_refused)
    "REKEY_REQUIRED" -> str(R.string.mail_recipient_key_stale)
    "POLICY_STALE" -> str(R.string.mail_policy_stale)
    "EMAIL_RECIPIENT_KEY_MISSING" -> str(R.string.mail_recipient_key_missing)
    "EMAIL_OUTBOUND_PLAN_REQUIRED" -> str(R.string.mail_outbound_plan_required)
    "EMAIL_OUTBOUND_REFUSED" -> str(R.string.mail_outbound_refused)
    "EMAIL_SENDER_REQUIRED" -> str(R.string.mail_sender_required)
    "EMAIL_RECIPIENT_INVALID" -> str(R.string.mail_recipient_invalid)
    "EMAIL_RECIPIENT_NOT_FOUND" -> str(R.string.mail_recipient_not_found)
    "EMAIL_RECIPIENT_HANDLE_CHANGED" -> str(R.string.mail_reason_handle)
    "EMAIL_RECIPIENT_RESET" -> str(R.string.mail_reason_reset)
    "EMAIL_RECIPIENT_BLOCKED" -> str(R.string.mail_reason_blocked)
    "EMAIL_RECIPIENT_PLAN_CHANGED" -> str(R.string.mail_reason_plan)
    "INVALID_INPUT" -> str(R.string.mail_send_invalid_input)
    "EMAIL_TOO_LARGE" -> str(R.string.email_body_too_long)
    else -> errorText(code)
}

@Composable
private fun MailContactPicker(client: ClientController, close: () -> Unit, pick: (ContactMailTarget) -> Unit) {
    var query by remember { mutableStateOf("") }
    val hits by client.contacts.pickerHits.state.collectAsStateWithLifecycle()
    val projection by client.contacts.projection.collectAsStateWithLifecycle()
    LaunchedEffect(query) { client.contacts.searchPicker(query, forEmail = true) }
    AlertDialog(onDismissRequest = close, title = { Text(str(R.string.contacts_title)) },
        text = { Column {
            OutlinedTextField(query, { query = it }, Modifier.fillMaxWidth(), singleLine = true,
                label = { Text(str(R.string.contacts_search)) })
            LazyColumn(Modifier.fillMaxWidth()) {
                item { ReadFeedback(hits) { client.contacts.searchPicker(query, forEmail = true) } }
                if (hits is ReadState.Empty) item { EmptyState(str(R.string.contacts_no_results), glyph = R.drawable.glyph_profile) }
                items(hits.valueOrNull().orEmpty(), key = { it.entry.id }) { hit ->
                    val rec = hit.entry.record
                    rec.mailTargets(projection).forEach { target ->
                        ListRow(rec.effectiveName, supporting = android.text.BidiFormatter.getInstance(AppLanguage.locale()).unicodeWrap(target.address, android.text.TextDirectionHeuristics.LTR)) { pick(target) }
                    }
                }
            }
        } },
        confirmButton = { TextButton(onClick = close) { Text(str(R.string.text_close_6cf4a77)) } })
}

@Composable
private fun ComposeMailField(editors: MailEditorStore, field: String, initialFocus: String?, value: String, label: String, modifier: Modifier, enabled: Boolean,
    keyboard: KeyboardOptions = KeyboardOptions.Default, placeholder: Boolean = false, multiline: Boolean = false,
    change: (String) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val focus = remember { FocusRequester() }
    var editor by remember {
        val caret = editors.selection(field)
        mutableStateOf(TextFieldValue(value, TextRange((caret?.first ?: value.length).coerceIn(0, value.length),
            (caret?.second ?: value.length).coerceIn(0, value.length))))
    }
    val current = if (editor.text == value) editor else {
        val caret = editors.selection(field)
        TextFieldValue(
            value,
            TextRange(
                (caret?.first ?: value.length).coerceIn(0, value.length),
                (caret?.second ?: value.length).coerceIn(0, value.length),
            ),
        )
    }
    LaunchedEffect(value) { if (editor.text != value) editor = current }
    LaunchedEffect(Unit) { if (initialFocus == field) focus.requestFocus() }
    BasicTextField(value = current, onValueChange = { next ->
        editor = next
        editors.select(field, next.selection.start, next.selection.end)
        if (next.text != value) change(next.text)
    }, enabled = enabled, singleLine = !multiline,
        modifier = modifier.focusRequester(focus).onFocusChanged { if (it.isFocused) editors.focused = field }.semantics { contentDescription = label }, keyboardOptions = keyboard,
        textStyle = MaterialTheme.typography.bodyLarge.copy(
            color = colors.onSurface,
            textDirection = if (keyboard.keyboardType == KeyboardType.Email) TextDirection.Ltr else TextDirection.Unspecified,
        ),
        cursorBrush = SolidColor(colors.primary), decorationBox = { input ->
            Box {
                if (placeholder && value.isEmpty()) Text(label, style = MaterialTheme.typography.bodyLarge, color = colors.onSurfaceVariant)
                input()
            }
        })
}

/** Open an existing pre-email draft with its full saved text in the email composer. */
@Composable
internal fun LegacyEmailDraftScreen(client: ClientController, id: String) {
    val saved by client.letters.saved.state.collectAsStateWithLifecycle()
    LaunchedEffect(id) { client.letters.refresh(network = false) }
    val draft = saved.valueOrNull()?.find { it.id == id }
    if (draft != null) {
        LaunchedEffect(draft.id) {
            client.navigation.messageScope("email")
            client.email.editors.open(MailComposition(to = draft.recipient, body = draft.text, key = "legacy:" + id))
        }
    } else {
        ReadFeedback(saved, { client.letters.refresh(network = false) })
        if (saved is ReadState.Ready || saved is ReadState.Empty) EmptyState(str(R.string.text_unavailable_4ae32d2))
    }
}
