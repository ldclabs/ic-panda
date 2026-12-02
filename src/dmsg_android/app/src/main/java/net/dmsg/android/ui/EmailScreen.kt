package net.dmsg.android.ui

import android.icu.text.ListFormatter
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Reply
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

private enum class EmailFolderTab(val key: String, val label: Int) {
    INBOX("inbox", R.string.text_inbox_2cd8ee3),
    SCREENER("screener", R.string.email_screener),
    SENT("sent", R.string.email_sent),
    ARCHIVE("archive", R.string.email_archive),
    TRASH("trash", R.string.email_trash),
}

@Composable
fun EmailScreen(
    client: ClientController,
    state: UiState,
    select: (String) -> Unit,
    openMessages: () -> Unit,
    openLetters: () -> Unit,
    openSettings: () -> Unit,
) {
    val emailsState by client.email.emails.state.collectAsStateWithLifecycle()
    val counts by client.email.counts.collectAsStateWithLifecycle()
    val screenerPool by client.email.screenerStatus.collectAsStateWithLifecycle()
    val channelsState by client.messages.channels.state.collectAsStateWithLifecycle()
    var folder by remember { mutableStateOf(EmailFolderTab.INBOX) }
    var query by remember { mutableStateOf("") }
    var composing by remember { mutableStateOf(false) }
    var confirmEmptyTrash by remember { mutableStateOf(false) }
    var menuOpen by remember { mutableStateOf(false) }
    val listState = key(folder, query) { rememberLazyListState() }
    val unreadConversations = remember(channelsState) { unreadConversationCount(channelsState.valueOrNull().orEmpty()) }

    LaunchedEffect(state.epoch) {
        client.email.browse(folder = folder.key, query = query, syncRemote = true)
    }
    LaunchedEffect(state.epoch, folder, query) {
        client.email.browse(folder = folder.key, query = query, syncRemote = false)
    }

    val items = emailsState.valueOrNull().orEmpty()

    WorkspaceBrowser(
        title = str(R.string.email_title),
        query = query,
        change = { query = it },
        prompt = str(R.string.email_search),
        actions = {
            IconButton(onClick = { client.email.browse(folder.key, query, syncRemote = true) }) {
                Icon(Icons.Outlined.Refresh, str(R.string.text_refresh_cba212b))
            }
            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(Icons.Outlined.MoreVert, str(R.string.more))
                }
                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                    DropdownMenuItem(
                        text = { Text(str(R.string.email_and_domains)) },
                        leadingIcon = { Icon(Icons.Outlined.Tune, null) },
                        onClick = {
                            menuOpen = false
                            openSettings()
                        },
                    )
                }
            }
        },
    ) { searching ->
        if (!searching) {
            ScreenFab {
                val atTop by remember(listState) { derivedStateOf { listState.firstVisibleItemIndex == 0 } }
                ExtendedFloatingActionButton(
                    onClick = { composing = true },
                    expanded = atTop,
                    icon = { Icon(Icons.Outlined.Edit, str(R.string.email_compose)) },
                    text = { Text(str(R.string.email_compose)) },
                )
            }
        }
        LazyColumn(
            modifier = Modifier.fillMaxSize().testTag("email-list"),
            state = listState,
            contentPadding = pagePadding(top = 0.dp, bottom = FabClearance),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            browseScopesItem(searching) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    BrowseScopes {
                        BrowseChoice(str(R.string.text_conversations_23a085e), false, badge = unreadConversations, onClick = openMessages)
                        BrowseChoice(str(R.string.email_title), true, badge = counts.inboxUnread) {}
                        BrowseChoice(str(R.string.text_letters_cfbff5c), false, onClick = openLetters)
                    }
                    BrowseScopes {
                        EmailFolderTab.entries.forEach { tab ->
                            val badge = when (tab) {
                                EmailFolderTab.INBOX -> counts.inboxUnread
                                EmailFolderTab.SCREENER -> counts.screener
                                else -> 0
                            }
                            BrowseChoice(label = str(tab.label), selected = folder == tab, badge = badge) {
                                folder = tab
                            }
                        }
                    }
                }
            }
            if (folder == EmailFolderTab.SCREENER && screenerPool != null) {
                item(key = "screener-pool") {
                    val pool = screenerPool!!
                    DetailCard {
                        LabelValue(
                            label = str(R.string.email_screener_pool),
                            value = "${formatEmailSizeBytes(pool.usedBytes)} / ${formatEmailSizeBytes(pool.maxBytes)} · ${pool.usedCount}/${pool.maxCount}",
                        )
                    }
                }
            }
            if (folder == EmailFolderTab.TRASH && items.isNotEmpty()) {
                item(key = "empty-trash") {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                        OutlinedButton(onClick = { confirmEmptyTrash = true }) {
                            Icon(Icons.Outlined.DeleteSweep, null)
                            Spacer(Modifier.width(8.dp))
                            Text(str(R.string.email_empty_trash))
                        }
                    }
                }
            }
            item { ReadFeedback(emailsState) { client.email.browse(folder.key, query, syncRemote = true) } }
            if (items.isEmpty() && emailsState !is ReadState.Loading) {
                item(key = "empty") {
                    EmptyState(
                        text = str(R.string.email_empty_folder),
                        detail = str(R.string.email_empty_folder_body),
                        icon = Icons.Outlined.MailOutline,
                    )
                }
            } else {
                items(items, key = { it.emailId }) { item ->
                    val sender = item.displaySender(str(R.string.email_no_recipient), str(R.string.email_unknown_sender))
                    val subject = item.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
                    val snippet = if (item.legacyBodyUnrecoverable) str(R.string.email_legacy_unrecoverable_short) else item.snippet.ifEmpty { "—" }
                    BrowseRow(
                        title = sender,
                        modifier = Modifier.animateItem().clickable { select(item.emailId) }.testTag("email-row-${item.emailId}"),
                        emphasized = !item.read,
                        leading = { Avatar(sender, item.senderAccount ?: item.from.ifEmpty { item.emailId }) },
                        supporting = {
                            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                Text(
                                    text = subject,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (!item.read) FontWeight.SemiBold else FontWeight.Normal,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = snippet,
                                    style = MaterialTheme.typography.bodySmall,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (item.securityTier == "external_plain") {
                                    Text(str(R.string.email_security_plain), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.error)
                                }
                            }
                        },
                        trailing = {
                            Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                listTime(item.dateMs).takeIf { it.isNotEmpty() }?.let { time ->
                                    Text(
                                        text = time,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = if (!item.read) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                                    if (item.hasAttachments) Icon(Icons.Outlined.AttachFile, null, Modifier.size(14.dp))
                                    if (item.starred) Icon(Icons.Outlined.Star, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.tertiary)
                                    if (item.securityTier == "dmsg_e2ee_classic") {
                                        Icon(Icons.Outlined.WarningAmber, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.error)
                                    } else if (item.securityTier == "external_tls" || item.securityTier == "external_tls_pq") {
                                        Icon(Icons.Outlined.Public, null, Modifier.size(14.dp))
                                    }
                                }
                            }
                        },
                    )
                }
            }
        }
    }

    if (composing) {
        EmailComposeDialog(
            client = client,
            onDismiss = { composing = false },
            onSent = { composing = false },
        )
    }

    if (confirmEmptyTrash) {
        AlertDialog(
            onDismissRequest = { confirmEmptyTrash = false },
            title = { Text(str(R.string.email_empty_trash_confirm_title)) },
            text = { Text(str(R.string.email_empty_trash_confirm_body)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmEmptyTrash = false
                    client.email.emptyTrash()
                }) {
                    Text(str(R.string.email_empty_trash), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmEmptyTrash = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }
}

@Composable
fun EmailDetailScreen(client: ClientController, state: UiState, emailId: String) {
    val detailState by client.email.detail.state.collectAsStateWithLifecycle()
    var allowRemoteImages by remember(emailId) { mutableStateOf(false) }
    var expandSecurity by remember(emailId) { mutableStateOf(false) }
    var replying by remember(emailId) { mutableStateOf(false) }
    var menuOpen by remember(emailId) { mutableStateOf(false) }

    LaunchedEffect(state.epoch, emailId, allowRemoteImages) {
        client.email.loadDetail(emailId, allowRemoteImages)
    }

    val detail = detailState.valueOrNull()
    val isLegacy = emailId.startsWith("legacy")

    ScreenBar(
        title = str(R.string.email_title),
        actions = {
            if (detail != null && !isLegacy) {
                val summary = detail.summary
                IconButton(onClick = { client.email.mark(emailId, starred = !summary.starred) }) {
                    Icon(
                        if (summary.starred) Icons.Outlined.Star else Icons.Outlined.StarBorder,
                        str(if (summary.starred) R.string.email_remove_star else R.string.email_star),
                    )
                }
                Box {
                    IconButton(onClick = { menuOpen = true }) {
                        Icon(Icons.Outlined.MoreVert, str(R.string.more))
                    }
                    DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                        DropdownMenuItem(
                            text = { Text(str(if (summary.folder == "archive") R.string.email_move_to_inbox else R.string.email_archive)) },
                            leadingIcon = { Icon(Icons.Outlined.Archive, null) },
                            onClick = {
                                menuOpen = false
                                client.email.mark(emailId, folder = if (summary.folder == "archive") "inbox" else "archive")
                            },
                        )
                        DropdownMenuItem(
                            text = { Text(str(R.string.contacts_delete)) },
                            leadingIcon = { Icon(Icons.Outlined.Delete, null) },
                            onClick = {
                                menuOpen = false
                                client.email.mark(emailId, folder = "trash") { client.navigation.back() }
                            },
                        )
                    }
                }
            }
        },
    )

    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()).testTag("email-detail"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ReadFeedback(detailState) { client.email.loadDetail(emailId, allowRemoteImages) }
        if (detail != null) {
            val summary = detail.summary
            val sender = summary.displaySender(str(R.string.email_no_recipient), str(R.string.email_unknown_sender))
            val subject = summary.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))

            DetailCard {
                Text(subject, style = MaterialTheme.typography.titleLarge)
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Avatar(sender, summary.senderAccount ?: summary.from.ifEmpty { summary.emailId })
                    Column(Modifier.weight(1f)) {
                        Text(sender, style = MaterialTheme.typography.titleSmall)
                        summary.rcptTo?.takeIf { it.isNotBlank() }?.let { rcpt ->
                            Text("→ $rcpt", style = MaterialTheme.typography.bodySmall.code())
                        }
                        listTime(summary.dateMs).takeIf { it.isNotEmpty() }?.let { time ->
                            Text(time, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }

            DetailCard {
                val (secLabel, secIcon, secTint) = when (summary.securityTier) {
                    "dmsg_e2ee_pq" -> Triple(str(R.string.email_security_pq), Icons.Outlined.VerifiedUser, MaterialTheme.colorScheme.primary)
                    "dmsg_e2ee_classic" -> Triple(str(R.string.email_security_classic), Icons.Outlined.WarningAmber, MaterialTheme.colorScheme.error)
                    "pgp_e2ee" -> Triple(str(R.string.email_security_pgp), Icons.Outlined.Key, MaterialTheme.colorScheme.primary)
                    "external_plain" -> Triple(str(R.string.email_security_plain), Icons.Outlined.WarningAmber, MaterialTheme.colorScheme.error)
                    "external_tls_pq" -> Triple("SMTP · PQ TLS", Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                    "legacy_letter" -> Triple(str(R.string.email_security_legacy), Icons.Outlined.MailOutline, MaterialTheme.colorScheme.onSurfaceVariant)
                    else -> Triple(str(R.string.email_security_external), Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Row(
                    modifier = Modifier.fillMaxWidth().clickable { expandSecurity = !expandSecurity },
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(secIcon, null, tint = secTint)
                    Text(secLabel, style = MaterialTheme.typography.bodyMedium, color = secTint, modifier = Modifier.weight(1f))
                    Icon(if (expandSecurity) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                }
                if (expandSecurity) {
                    HorizontalDivider()
                    val sigText = if (summary.signatureVerified) {
                        if (summary.postQuantumSigned) "Ed25519 + ML-DSA-65" else "Ed25519"
                    } else {
                        str(R.string.email_not_verified)
                    }
                    LabelValue(str(R.string.email_signature), sigText, code = true)
                    detail.emailKeyGen?.let { gen -> LabelValue("EmailKey", "#$gen", code = true) }
                    if (detail.authentication.isEmpty()) {
                        summary.dmarcPass?.let { pass -> LabelValue("DMARC", if (pass) "pass" else "fail") }
                    } else {
                        detail.authentication.forEach { (name, result) -> LabelValue(name, result) }
                    }
                }
            }

            if (summary.spoofWarnings.isNotEmpty()) {
                Notice(text = str(R.string.email_spoof_warning), warning = true)
            }

            if (summary.folder == "screener") {
                DetailCard {
                    Text(str(R.string.email_screener_title), style = MaterialTheme.typography.titleSmall)
                    Text(str(R.string.email_screener_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilledTonalButton(onClick = {
                            client.email.decideScreener(emailId, "allow", allowSender = true) { client.navigation.back() }
                        }) {
                            Text(str(R.string.email_screener_allow_add))
                        }
                        OutlinedButton(onClick = {
                            client.email.decideScreener(emailId, "allow", allowSender = false) { client.navigation.back() }
                        }) {
                            Text(str(R.string.email_screener_allow_once))
                        }
                        OutlinedButton(onClick = {
                            client.email.decideScreener(emailId, "block", allowSender = false) { client.navigation.back() }
                        }) {
                            Text(str(R.string.email_screener_block), color = MaterialTheme.colorScheme.error)
                        }
                    }
                }
            }

            if (detail.blockedRemoteImages > 0 && !allowRemoteImages) {
                Notice(text = str(R.string.email_remote_images_blocked)) {
                    TextButton(onClick = { allowRemoteImages = true }) {
                        Text(str(R.string.email_load_remote_once))
                    }
                }
            }

            DetailCard {
                if (summary.legacyBodyUnrecoverable) {
                    EmptyState(
                        text = str(R.string.email_legacy_unrecoverable_title),
                        detail = str(R.string.email_legacy_unrecoverable_body),
                        icon = Icons.Outlined.MailOutline,
                    )
                } else {
                    val readable = detail.text.ifBlank {
                        detail.sanitizedHtml?.let(::stripBasicEmailHtml).orEmpty().ifBlank { "—" }
                    }
                    SelectionContainer {
                        Text(readable, style = MaterialTheme.typography.bodyLarge)
                    }
                }
            }

            if (detail.attachments.isNotEmpty() || detail.cloudAttachments.isNotEmpty()) {
                Section(title = str(R.string.text_attachments_be5733e)) {
                    detail.attachments.forEach { att ->
                        InfoRow(label = att.filename, value = formatEmailSizeBytes(att.size))
                    }
                    detail.cloudAttachments.forEach { cloud ->
                        InfoRow(label = cloud.filename, value = formatEmailSizeBytes(cloud.size))
                    }
                }
            }

            FilledTonalButton(
                onClick = { replying = true },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Icon(Icons.AutoMirrored.Outlined.Reply, null)
                Spacer(Modifier.width(8.dp))
                Text(str(R.string.text_reply_b4c9334))
            }
        }
    }

    if (replying && detail != null) {
        val summary = detail.summary
        val target = summary.senderAccount ?: summary.mailFrom ?: summary.from
        val subj = if (summary.subject.lowercase().startsWith("re:")) summary.subject else "Re: ${summary.subject}"
        EmailComposeDialog(
            client = client,
            initialTo = target,
            initialSubject = subj,
            inReplyTo = detail.messageId ?: summary.emailId,
            threadId = summary.threadId ?: summary.emailId,
            onDismiss = { replying = false },
            onSent = { replying = false },
        )
    }
}

@Composable
private fun EmailComposeDialog(
    client: ClientController,
    initialTo: String = "",
    initialSubject: String = "",
    inReplyTo: String? = null,
    threadId: String? = null,
    onDismiss: () -> Unit,
    onSent: () -> Unit,
) {
    val settingsState by client.email.settings.state.collectAsStateWithLifecycle()
    var fromAddress by remember { mutableStateOf("") }
    var toText by remember { mutableStateOf(initialTo) }
    var ccText by remember { mutableStateOf("") }
    var bccText by remember { mutableStateOf("") }
    var showCcBcc by remember { mutableStateOf(false) }
    var subject by remember { mutableStateOf(initialSubject) }
    var body by remember { mutableStateOf("") }
    var attachments by remember { mutableStateOf<List<EmailLibraryAttachment>>(emptyList()) }
    var cloudExpiryDays by remember { mutableStateOf(7) }
    var pickingFiles by remember { mutableStateOf(false) }
    var confirmSafety by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var sending by remember { mutableStateOf(false) }
    var pickTarget by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(Unit) {
        if (settingsState.valueOrNull() == null) {
            client.email.loadSettings()
        }
    }

    val fromChoices = remember(settingsState) {
        val cfg = settingsState.valueOrNull() ?: return@remember emptyList<String>()
        buildList {
            cfg.aliases.filter { it.status == "active" && it.outboundEnabled }.forEach {
                add("${it.aliasNorm}@dmsg.net")
            }
            cfg.domains.filter { it.status == "active_full" && it.outboundEnabled }.forEach { d ->
                val senders = d.senders.ifEmpty { listOf("me") }
                senders.forEach { s -> add("$s@${d.domainNorm}") }
            }
        }
    }

    fun splitList(raw: String): List<String> =
        raw.split(',', ';', '\n').map { it.trim() }.filter { it.isNotEmpty() }

    val toList = remember(toText) { splitList(toText) }
    val ccList = remember(ccText) { splitList(ccText) }
    val bccList = remember(bccText) { splitList(bccText) }
    val allRecipients = toList + ccList + bccList
    val externalCount = allRecipients.count { it.contains('@') && !it.lowercase().endsWith("@dmsg.net") }
    val attachmentPlan = remember(attachments, subject, body, externalCount) {
        classifyEmailAttachments(
            items = attachments,
            basePayloadBytes = subject.toByteArray().size + body.toByteArray().size,
            hasExternal = externalCount > 0,
        )
    }
    val canSend = !sending &&
        toList.isNotEmpty() &&
        allRecipients.size <= 20 &&
        attachmentPlan.oversized.isEmpty() &&
        (subject.isNotBlank() || body.isNotBlank() || attachments.isNotEmpty())

    AlertDialog(
        onDismissRequest = { if (!sending) onDismiss() },
        title = { Text(str(R.string.email_new_email)) },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                error?.let { err ->
                    Notice(text = err, warning = true)
                    SelectionRow(
                        title = str(R.string.email_confirm_safety),
                        checked = confirmSafety,
                        change = { confirmSafety = it },
                    )
                }
                if (fromChoices.isNotEmpty()) {
                    Text(
                        text = str(R.string.email_sender),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    BrowseScopes {
                        BrowseChoice(label = str(R.string.text_account_4ab56e9), selected = fromAddress.isEmpty()) {
                            fromAddress = ""
                        }
                        fromChoices.forEach { addr ->
                            BrowseChoice(label = addr, selected = fromAddress == addr) {
                                fromAddress = addr
                            }
                        }
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    OutlinedTextField(
                        value = toText,
                        onValueChange = { toText = it; error = null },
                        modifier = Modifier.weight(1f),
                        label = { Text(str(R.string.email_to_placeholder)) },
                        singleLine = true,
                    )
                    IconButton(onClick = { pickTarget = "to"; client.contacts.searchPicker("") }) {
                        Icon(Icons.Outlined.PersonSearch, str(R.string.contacts_title))
                    }
                }
                if (showCcBcc) {
                    OutlinedTextField(
                        value = ccText,
                        onValueChange = { ccText = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text(str(R.string.email_cc)) },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = bccText,
                        onValueChange = { bccText = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text(str(R.string.email_bcc)) },
                        singleLine = true,
                    )
                } else {
                    TextButton(onClick = { showCcBcc = true }) {
                        Text(str(R.string.email_add_cc_bcc))
                    }
                }
                if (allRecipients.size > 20) {
                    Notice(text = str(R.string.email_max_recipients), warning = true)
                } else if (externalCount > 0) {
                    Notice(text = str(R.string.email_mixed_external_notice), warning = true)
                } else if (allRecipients.isNotEmpty()) {
                    Text(
                        text = str(R.string.email_pq_preview),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.primary,
                    )
                }
                OutlinedTextField(
                    value = subject,
                    onValueChange = { subject = it; error = null },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text(str(R.string.email_subject)) },
                    singleLine = true,
                )
                OutlinedTextField(
                    value = body,
                    onValueChange = { body = it; error = null },
                    modifier = Modifier.fillMaxWidth().heightIn(min = 120.dp),
                    label = { Text(str(R.string.text_message_373be16)) },
                    maxLines = 8,
                )
                attachments.forEachIndexed { idx, att ->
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
                            onClick = { attachments = attachments.filterNot { it.file == att.file && it.version == att.version } },
                        ) {
                            Icon(Icons.Outlined.Close, str(R.string.text_remove_78190c6))
                        }
                    }
                }
                if (attachmentPlan.cloudCount > 0) {
                    Notice(text = str(R.string.email_attachment_limit_hint))
                    Text(
                        text = str(R.string.email_cloud_expires_after),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    BrowseScopes {
                        BrowseChoice(label = str(R.string.text_1_day_2c85bc8), selected = cloudExpiryDays == 1) { cloudExpiryDays = 1 }
                        BrowseChoice(label = str(R.string.text_7_days_bd55de3), selected = cloudExpiryDays == 7) { cloudExpiryDays = 7 }
                        BrowseChoice(label = str(R.string.email_cloud_30_days), selected = cloudExpiryDays == 30) { cloudExpiryDays = 30 }
                    }
                }
                OutlinedButton(
                    enabled = !sending,
                    onClick = {
                        client.library.browse("root", search = "", discarded = false)
                        pickingFiles = true
                    },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(Icons.Outlined.AttachFile, null)
                    Spacer(Modifier.width(8.dp))
                    Text(str(R.string.text_attach_from_files_d9fc92f))
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = canSend,
                onClick = {
                    sending = true
                    error = null
                    client.email.send(
                        EmailComposeInput(
                            fromAddress = fromAddress.ifEmpty { null },
                            to = toList,
                            cc = ccList,
                            bcc = bccList,
                            subject = subject.trim(),
                            text = body,
                            libraryAttachments = attachments,
                            cloudAttachmentExpiresInMs = if (attachmentPlan.cloudCount > 0) {
                                cloudExpiryDays.toULong() * 86_400_000uL
                            } else {
                                null
                            },
                            inReplyTo = inReplyTo,
                            threadId = threadId,
                            confirmSafetyWarnings = confirmSafety,
                        ),
                        onError = {
                            sending = false
                            error = it
                        },
                        onDone = { undelivered ->
                            sending = false
                            // The mail went out and sits in Sent; name the dMsg recipients who refused it.
                            if (undelivered.isNotEmpty()) {
                                val names = ListFormatter.getInstance(AppLanguage.locale()).format(undelivered)
                                client.noticeText(str(R.string.email_partly_delivered, names))
                            }
                            onSent()
                        },
                    )
                },
            ) {
                Text(str(R.string.text_send_06acd73))
            }
        },
        dismissButton = {
            TextButton(enabled = !sending, onClick = onDismiss) {
                Text(str(R.string.text_cancel_998b9c4))
            }
        },
    )

    if (pickTarget != null) {
        val pickerState by client.contacts.pickerHits.state.collectAsStateWithLifecycle()
        val hits = pickerState.valueOrNull().orEmpty()
        AlertDialog(
            onDismissRequest = { pickTarget = null },
            title = { Text(str(R.string.contacts_title)) },
            text = {
                Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
                    hits.forEach { hit ->
                        val rec = hit.entry.record
                        val value = rec.dmsg?.accountId ?: rec.externalEmails.firstOrNull()?.address
                        if (value != null) {
                            ListRow(headline = rec.effectiveName, supporting = rec.subtitle) {
                                val next = (splitList(toText) + value).distinct().joinToString(", ")
                                toText = next
                                pickTarget = null
                            }
                        }
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { pickTarget = null }) { Text(str(R.string.text_close_6cf4a77)) }
            },
        )
    }

    if (pickingFiles) {
        val library by client.library.listing.state.collectAsStateWithLifecycle()
        AlertDialog(
            onDismissRequest = { pickingFiles = false },
            title = { Text(str(R.string.text_attach_from_files_d9fc92f)) },
            text = {
                Column(
                    Modifier.fillMaxWidth().heightIn(max = 360.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    ReadFeedback(library) { client.library.browse("root", search = "", discarded = false) }
                    val files = library.valueOrNull()?.files.orEmpty()
                    files.forEach { file ->
                        val overLimit = file.size > EMAIL_CLOUD_ATTACHMENT_MAX_BYTES
                        val already = attachments.any { it.file == file.id && it.version == file.version }
                        ListRow(
                            headline = file.name,
                            supporting = if (overLimit) {
                                "${formatEmailSizeBytes(file.size)} · ${str(R.string.email_cloud_over_100mib)}"
                            } else {
                                formatEmailSizeBytes(file.size)
                            },
                            enabled = !overLimit && !already,
                        ) {
                            attachments = attachments + EmailLibraryAttachment(
                                file = file.id,
                                version = file.version,
                                name = file.name,
                                size = file.size,
                            )
                            pickingFiles = false
                        }
                    }
                    Text(
                        text = str(R.string.email_attachment_limit_hint),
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
