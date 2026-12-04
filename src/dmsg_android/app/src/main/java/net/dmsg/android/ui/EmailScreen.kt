package net.dmsg.android.ui

import androidx.compose.foundation.background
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
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.localizedNumber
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
    openSettings: () -> Unit,
    folderHint: String?,
    selectedId: String?,
) {
    val emailsState by client.email.emails.state.collectAsStateWithLifecycle()
    val counts by client.email.counts.collectAsStateWithLifecycle()
    val screenerPool by client.email.screenerStatus.collectAsStateWithLifecycle()
    val channelsState by client.messages.channels.state.collectAsStateWithLifecycle()
    var folder by remember { mutableStateOf(EmailFolderTab.entries.first { it.key == client.email.lastFolder }) }
    var query by remember { mutableStateOf(client.email.lastQuery) }
    LaunchedEffect(folderHint) {
        EmailFolderTab.entries.firstOrNull { it.key == folderHint }?.let {
            if (it != folder) { folder = it; query = "" }
        }
    }
    var confirmEmptyTrash by remember { mutableStateOf(false) }
    var menuOpen by remember { mutableStateOf(false) }
    var searchAll by remember { mutableStateOf(false) }
    val global by client.search.global.state.collectAsStateWithLifecycle()
    LaunchedEffect(query, searchAll) { if (searchAll) client.search.searchAll(query) }
    val listState = key(folder, query) { rememberLazyListState() }
    val unreadConversations = remember(channelsState) { unreadConversationCount(channelsState.valueOrNull().orEmpty()) }

    val syncError by client.email.syncError.collectAsStateWithLifecycle()
    var firstRead by remember { mutableStateOf(true) }
    LaunchedEffect(state.epoch, folder, query) {
        client.email.browse(folder.key, query, syncRemote = firstRead)
        firstRead = false
    }

    val items = emailsState.valueOrNull().orEmpty()
    val shortWindow = LocalWindowInfo.current.containerDpSize.height < 480.dp

    WorkspaceBrowser(
        title = str(R.string.email_title),
        query = query,
        change = { query = it },
        prompt = str(R.string.email_search) + " · " + str(folder.label),
        actions = {
            if (shortWindow) IconButton(onClick = { client.email.editors.open(MailComposition()) }) { Icon(Icons.Outlined.Edit, str(R.string.email_compose)) }
            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(Icons.Outlined.MoreVert, str(R.string.more))
                }
                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                    DropdownMenuItem(text = { Text(str(R.string.text_refresh_cba212b)) }, leadingIcon = { Icon(Icons.Outlined.Refresh, null) },
                        onClick = { menuOpen = false; client.email.browse(folder.key, query, syncRemote = true) })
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
        LaunchedEffect(searching) { if (!searching) searchAll = false }
        if (!searching && !shortWindow) {
            ScreenFab {
                val atTop by remember(listState) { derivedStateOf { listState.firstVisibleItemIndex == 0 } }
                ExtendedFloatingActionButton(
                    onClick = { client.email.editors.open(MailComposition()) },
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
                if (searching) BrowseScopes {
                    BrowseChoice(str(folder.label), !searchAll) { searchAll = false }
                    BrowseChoice(str(R.string.search_scope_all), searchAll) { searchAll = true }
                } else BrowseScopes(trailing = {
                    MenuChoice(str(folder.label), selected = false, modifier = Modifier.testTag("email-folder")) { close ->
                        EmailFolderTab.entries.forEach { tab ->
                            val count = when (tab) {
                                EmailFolderTab.INBOX -> counts.inboxUnread
                                EmailFolderTab.SCREENER -> counts.screener
                                else -> 0
                            }
                            DropdownMenuItem(
                                text = { Text(str(tab.label)) },
                                leadingIcon = { if (folder == tab) Icon(Icons.Outlined.Check, null) },
                                trailingIcon = { CountBadge(count.toLong()) { localizedNumber(it) } },
                                onClick = {
                                    close()
                                    folder = tab
                                    client.navigation.messageScope("email", tab.key)
                                },
                            )
                        }
                    }
                }) {
                    BrowseChoice(str(R.string.text_conversations_23a085e), false, badge = unreadConversations, onClick = openMessages)
                    BrowseChoice(str(R.string.email_title), true, badge = counts.inboxUnread) {}
                }
            }
            if (searching && searchAll) {
                globalSearchResults(client, query, global) { client.search.searchAll(query) }
                return@LazyColumn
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
            if (folder == EmailFolderTab.TRASH && query.isBlank() && items.isNotEmpty()) {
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
            syncError?.takeIf { emailsState is ReadState.Ready }?.let { issue ->
                item { Notice(errorText(issue)) {
                    TextButton(onClick = { client.email.browse(folder.key, query, true) }) { Text(str(R.string.text_try_again_672e778)) }
                } }
            }
            if (items.isEmpty() && emailsState is ReadState.Ready && syncError == null) {
                item(key = "empty") {
                    EmptyState(
                        text = str(if (query.isBlank()) R.string.email_empty_folder else R.string.no_matches),
                        detail = str(folder.label),
                        icon = Icons.Outlined.MailOutline,
                    )
                }
            } else {
                items(items, key = { it.emailId }) { item ->
                    val sender = item.authorName?.takeUnless { item.outgoing } ?: item.displaySender(str(R.string.email_no_recipient), str(R.string.email_unknown_sender))
                    val subject = item.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
                    val snippet = if (item.legacyBodyUnrecoverable) str(R.string.email_legacy_unrecoverable_short) else item.snippet.ifEmpty { "—" }
                    val active = selectedId == item.emailId
                    val readLabel = str(if (item.read) R.string.text_read_e0ed4e0 else R.string.mail_unread)
                    BrowseRow(
                        title = sender,
                        modifier = Modifier.animateItem()
                            .then(if (active) Modifier.background(MaterialTheme.colorScheme.secondaryContainer) else Modifier)
                            .semantics { if (selectedId != null) selected = active; stateDescription = readLabel }
                            .clickable { select(item.emailId) }.testTag("email-row-${item.emailId}"),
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
                                    if (item.hasAttachments) Icon(Icons.Outlined.AttachFile, str(R.string.text_attachments_be5733e), Modifier.size(14.dp))
                                    if (item.starred) Icon(Icons.Outlined.Star, str(R.string.mail_starred), Modifier.size(14.dp), tint = MaterialTheme.colorScheme.tertiary)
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
fun EmailDetailScreen(client: ClientController, state: UiState, emailId: String, inPane: Boolean) {
    val detailState by client.email.detail.state.collectAsStateWithLifecycle()
    var allowRemoteImages by remember(emailId) { mutableStateOf(false) }
    var expandSecurity by remember(emailId) { mutableStateOf(false) }
    var recipientsOpen by remember(emailId) { mutableStateOf(false) }
    var showHtml by remember(emailId) { mutableStateOf(false) }
    var confirmDecision by remember(emailId) { mutableStateOf<String?>(null) }
    var menuOpen by remember(emailId) { mutableStateOf(false) }

    LaunchedEffect(state.epoch, emailId) {
        client.email.loadDetail(emailId, markRead = true)
    }

    val detail = detailState.valueOrNull()?.takeIf { it.summary.emailId == emailId }
    val isLegacy = detail?.summary?.legacy == true
    fun leaveMessage() {
        val current = client.navigation.state.value.current
        if (current.page == "email" && current.id == emailId) client.navigation.back()
    }

    val subject = detail?.summary?.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
    ScreenBar(
        title = if (inPane && subject != null) subject else str(R.string.email_title),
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
                            text = { Text(str(if (summary.read) R.string.text_mark_unread_b10bd76 else R.string.text_mark_as_read_008b048)) },
                            onClick = {
                                menuOpen = false
                                client.email.mark(emailId, read = !summary.read) { if (summary.read) leaveMessage() }
                            })
                        if (summary.folder != "screener") {
                            val restore = summary.folder == "trash" || summary.folder == "archive"
                            DropdownMenuItem(text = { Text(str(if (restore) R.string.email_move_to_inbox else R.string.email_archive)) },
                                leadingIcon = { Icon(if (restore) Icons.Outlined.Unarchive else Icons.Outlined.Archive, null) },
                                onClick = {
                                    menuOpen = false
                                    client.email.mark(emailId, folder = if (restore) "inbox" else "archive") { leaveMessage() }
                                })
                            if (summary.folder != "trash") DropdownMenuItem(
                                text = { Text(str(R.string.text_move_to_trash_c4056f9)) },
                                leadingIcon = { Icon(Icons.Outlined.Delete, null) },
                                onClick = { menuOpen = false; client.email.mark(emailId, folder = "trash") { leaveMessage() } })
                        }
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
            val sender = summary.authorName ?: summary.from.ifBlank { summary.senderAccount ?: summary.mailFrom ?: str(R.string.email_unknown_sender) }

            DetailCard {
                Text(subject.orEmpty(), style = MaterialTheme.typography.titleLarge.copy(textDirection = androidx.compose.ui.text.style.TextDirection.Content))
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Avatar(sender, summary.senderAccount ?: summary.from.ifEmpty { summary.emailId })
                    Column(Modifier.weight(1f)) {
                        Text(sender, style = MaterialTheme.typography.titleSmall.copy(textDirection = androidx.compose.ui.text.style.TextDirection.Content))
                        summary.authorMailbox?.takeIf { it != sender }?.let { address ->
                            Text(address, style = MaterialTheme.typography.bodyMedium.code().copy(
                                textDirection = androidx.compose.ui.text.style.TextDirection.Ltr))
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
                    "external_tls_pq" -> Triple(str(R.string.mail_smtp_pq), Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                    "legacy_letter" -> Triple(str(R.string.email_security_legacy), Icons.Outlined.MailOutline, MaterialTheme.colorScheme.onSurfaceVariant)
                    else -> Triple(str(R.string.email_security_external), Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                }
                TextButton(onClick = { recipientsOpen = !recipientsOpen }, modifier = Modifier.testTag("mail-recipients-toggle")) {
                    Text(str(R.string.mail_recipients))
                    Icon(if (recipientsOpen) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                }
                if (recipientsOpen) {
                    listOf(R.string.text_to_50fd5b7 to summary.to.ifEmpty { listOfNotNull(summary.rcptTo) },
                        R.string.email_cc to detail.cc.ifEmpty { summary.cc }, R.string.email_bcc to detail.bcc)
                        .filter { it.second.isNotEmpty() }.forEach { (label, values) ->
                            LabelValue(str(label), values.joinToString(", "), code = true)
                        }
                    summary.rcptTo?.takeIf { it !in summary.to && summary.to.isNotEmpty() }?.let { LabelValue("Delivered-To", it, code = true) }
                    summary.mailFrom?.takeIf { it != summary.authorMailbox }?.let { LabelValue("Return-Path", it, code = true) }
                }
                Row(
                    modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(role = androidx.compose.ui.semantics.Role.Button) { expandSecurity = !expandSecurity },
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
                            client.email.decideScreener(emailId, "allow", allowSender = false) { leaveMessage() }
                        }) { Text(str(R.string.email_screener_allow_once)) }
                        TextButton(onClick = { confirmDecision = "allow" }) { Text(str(R.string.mail_allow_future)) }
                        TextButton(onClick = { confirmDecision = "block" }) { Text(str(R.string.email_screener_block)) }
                        TextButton(onClick = { confirmDecision = "delete" }) { Text(str(R.string.contacts_delete)) }
                    }
                }
            }

            if (detail.blockedRemoteImages > 0 && !allowRemoteImages) {
                Notice(text = str(R.string.email_remote_images_blocked)) {
                    TextButton(onClick = { allowRemoteImages = true; showHtml = true; client.email.loadDetail(emailId, true) }) {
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
                    val html = detail.sanitizedHtml?.takeIf(String::isNotBlank)
                    val readable = remember(detail.text, html) {
                        detail.text.ifBlank { html?.let { androidx.core.text.HtmlCompat.fromHtml(it,
                            androidx.core.text.HtmlCompat.FROM_HTML_MODE_COMPACT).toString().trim() }.orEmpty() }
                    }
                    if (readable.isNotBlank()) SelectionContainer {
                        Text(readable, modifier = if (summary.emailId.startsWith("legacy:"))
                            Modifier.reminderVisible(client, NoticeTarget("inbox", summary.emailId.removePrefix("legacy:")), revision = detail)
                            else Modifier, style = MaterialTheme.typography.bodyLarge.copy(textDirection = androidx.compose.ui.text.style.TextDirection.Content))
                    }
                    if (html != null) {
                        TextButton(onClick = { showHtml = true }) { Text(str(R.string.mail_formatted)) }
                        if (showHtml) MailHtmlReader(subject.orEmpty(), html, allowRemoteImages || detail.contactImagesAllowed, client) { showHtml = false }
                    }
                }
            }

            if (detail.attachments.isNotEmpty() || detail.cloudAttachments.isNotEmpty()) {
                Section(title = str(R.string.text_attachments_be5733e)) {
                    detail.attachments.forEach { attachment -> MailAttachmentRow(attachment) }
                    detail.cloudAttachments.forEach { cloud ->
                        MailCloudRow(client, cloud)
                    }
                }
            }

            if (summary.folder != "screener" && summary.replyTo.isNotBlank()) FilledTonalButton(
                onClick = {
                    val subject = if (summary.subject.startsWith("Re:", ignoreCase = true)) summary.subject else "Re: ${summary.subject}"
                    client.email.editors.open(MailComposition(to = summary.replyTo, from = summary.replyFrom,
                        subject = subject, key = "reply:" + emailId, inReplyTo = detail.messageId ?: emailId,
                        threadId = summary.threadId ?: emailId))
                },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Icon(Icons.AutoMirrored.Outlined.Reply, null)
                Spacer(Modifier.width(8.dp))
                Text(str(R.string.text_reply_b4c9334))
            }
        }
    }

    confirmDecision?.let { decision ->
        val label = when (decision) { "allow" -> R.string.mail_allow_future; "block" -> R.string.email_screener_block; else -> R.string.mail_delete_one }
        AlertDialog(onDismissRequest = { confirmDecision = null }, title = { Text(str(label)) },
            text = { Text(detail?.summary?.authorMailbox ?: detail?.summary?.from.orEmpty()) },
            confirmButton = { TextButton(onClick = {
                confirmDecision = null
                client.email.decideScreener(emailId, decision, allowSender = decision == "allow") { leaveMessage() }
            }) { Text(str(if (decision == "delete") R.string.contacts_delete else label)) } },
            dismissButton = { TextButton(onClick = { confirmDecision = null }) { Text(str(R.string.text_cancel_998b9c4)) } })
    }
}
