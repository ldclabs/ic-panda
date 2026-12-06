package net.dmsg.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Reply
import androidx.compose.material.icons.automirrored.outlined.Send
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.localizedNumber
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

private enum class EmailFolderTab(val key: String, val label: Int, val icon: ImageVector) {
    INBOX("inbox", R.string.text_inbox_2cd8ee3, Icons.Outlined.Inbox),
    SCREENER("screener", R.string.email_screener, Icons.Outlined.FilterAlt),
    SENT("sent", R.string.email_sent, Icons.AutoMirrored.Outlined.Send),
    ARCHIVE("archive", R.string.email_archive, Icons.Outlined.Archive),
    TRASH("trash", R.string.email_trash, Icons.Outlined.Delete),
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
            if (shortWindow && selectedId == null) IconButton(onClick = { client.email.editors.open(MailComposition()) }) { Icon(Icons.Outlined.Edit, str(R.string.email_compose)) }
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
        if (!searching && !shortWindow && selectedId == null) {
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
                    MailboxPicker(folder, counts) { tab ->
                        folder = tab
                        client.navigation.messageScope("email", tab.key)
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
                    val sender = item.authorName?.takeUnless { item.outgoing || item.spoofWarnings.isNotEmpty() } ?: item.displaySender(str(R.string.email_no_recipient), str(R.string.email_unknown_sender))
                    val subject = item.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
                    val snippet = if (item.legacyBodyUnrecoverable) str(R.string.email_legacy_unrecoverable_short) else item.snippet
                    val active = selectedId == item.emailId
                    val readLabel = str(if (item.read) R.string.text_read_e0ed4e0 else R.string.mail_unread)
                    var actionsOpen by remember(item.emailId) { mutableStateOf(false) }
                    val allowActions = !item.legacy && item.folder != "screener"
                    val largeText = LocalDensity.current.fontScale >= 1.5f
                    Box(Modifier.animateItem()) {
                        BrowseRow(
                            title = sender,
                            modifier = Modifier
                                .then(if (active) Modifier.background(MaterialTheme.colorScheme.secondaryContainer) else Modifier)
                                .semantics { if (selectedId != null) selected = active; stateDescription = readLabel }
                                .combinedClickable(onClick = { select(item.emailId) },
                                    onLongClickLabel = str(R.string.more),
                                    onLongClick = if (allowActions) ({ actionsOpen = true }) else null).testTag("email-row-${item.emailId}"),
                            emphasized = !item.read,
                            leading = { Avatar(sender, item.senderAccount ?: item.from.ifEmpty { item.emailId }) },
                            supporting = {
                                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Text(
                                        text = subject,
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = if (!item.read) FontWeight.SemiBold else FontWeight.Normal,
                                        maxLines = if (largeText) Int.MAX_VALUE else 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    if (snippet.isNotBlank()) Text(
                                        text = snippet,
                                        style = MaterialTheme.typography.bodySmall,
                                        maxLines = if (largeText) Int.MAX_VALUE else 2,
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
                                        } else if (item.securityTier == "pqmail_e2ee_tofu") {
                                            Icon(Icons.Outlined.VpnKey, null, Modifier.size(14.dp), tint = MaterialTheme.colorScheme.tertiary)
                                        } else if (item.securityTier == "external_tls" || item.securityTier == "external_tls_pq") {
                                            Icon(Icons.Outlined.Public, null, Modifier.size(14.dp))
                                        }
                                    }
                                }
                            },
                        )
                        if (actionsOpen) DropdownMenu(expanded = true, onDismissRequest = { actionsOpen = false }) {
                            DropdownMenuItem(text = { Text(str(if (item.read) R.string.text_mark_unread_b10bd76 else R.string.text_mark_as_read_008b048)) },
                                onClick = { actionsOpen = false; client.email.mark(item.emailId, read = !item.read) })
                            val restore = item.folder == "archive" || item.folder == "trash"
                            DropdownMenuItem(text = { Text(str(filingLabel(item, restore))) },
                                onClick = { actionsOpen = false; client.email.mark(item.emailId, folder = if (restore) "inbox" else "archive") {
                                    val current = client.navigation.state.value.current
                                    if (current.page == "email" && current.id == item.emailId) client.navigation.back()
                                } })
                        }
                    }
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

private fun filingLabel(item: EmailSummary, restore: Boolean): Int = when {
    !restore -> R.string.email_archive
    item.outgoing -> R.string.text_restore_b04c493
    else -> R.string.email_move_to_inbox
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MailboxPicker(folder: EmailFolderTab, counts: EmailCounts, select: (EmailFolderTab) -> Unit) {
    var open by remember { mutableStateOf(false) }
    FilterChip(selected = false, onClick = { open = true }, modifier = Modifier.testTag("email-folder"),
        label = { Text(str(folder.label), maxLines = 2, overflow = TextOverflow.Ellipsis) },
        trailingIcon = { Icon(Icons.Outlined.ArrowDropDown, null) })
    if (open) ModalBottomSheet(onDismissRequest = { open = false },
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Text(str(R.string.email_title), Modifier.padding(horizontal = pageMargin(), vertical = 8.dp),
                style = MaterialTheme.typography.titleLarge)
            EmailFolderTab.entries.forEach { tab ->
                val count = when (tab) {
                    EmailFolderTab.INBOX -> counts.inboxUnread
                    EmailFolderTab.SCREENER -> counts.screener
                    else -> 0
                }
                ListItem(headlineContent = { Text(str(tab.label)) }, leadingContent = { Icon(tab.icon, null) },
                    trailingContent = {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            CountBadge(count.toLong()) { localizedNumber(it) }
                            if (tab == folder) Icon(Icons.Outlined.Check, null)
                        }
                    },
                    colors = ListItemDefaults.colors(containerColor = androidx.compose.ui.graphics.Color.Transparent),
                    modifier = Modifier.semantics { selected = tab == folder }.clickable {
                        open = false
                        select(tab)
                    })
            }
        }
    }
}

@Composable
fun EmailDetailScreen(client: ClientController, state: UiState, emailId: String, inPane: Boolean, folderHint: String?) {
    var current by remember(emailId, state.epoch) { mutableStateOf(emailId) }
    var showAll by remember(emailId, state.epoch) { mutableStateOf(false) }
    LaunchedEffect(state.epoch, folderHint) {
        if (folderHint != null && folderHint != client.email.lastFolder) client.email.browse(folderHint, "")
    }
    key(current) {
        EmailReader(client, state, current, emailId, inPane, { showAll = false; current = it }, showAll, { showAll = true })
    }
}

@Composable
private fun EmailReader(client: ClientController, state: UiState, emailId: String, anchorId: String, inPane: Boolean,
    select: (String) -> Unit, showAll: Boolean, expand: () -> Unit) {
    val threadState by client.email.thread.state.collectAsStateWithLifecycle()
    val detailState by client.email.detail.state.collectAsStateWithLifecycle()
    var allowRemoteImages by remember(emailId) { mutableStateOf(false) }
    var expandSecurity by remember(emailId) { mutableStateOf(false) }
    var recipientsOpen by remember(emailId) { mutableStateOf(false) }
    var showHtml by remember(emailId) { mutableStateOf(false) }
    var confirmDecision by remember(emailId) { mutableStateOf<String?>(null) }
    var confirmBccReplyAll by remember(emailId) { mutableStateOf(false) }
    var confirmForgetPqmailKey by remember(emailId) { mutableStateOf<String?>(null) }
    val mailbox by client.email.emails.state.collectAsStateWithLifecycle()

    LaunchedEffect(state.epoch, emailId) {
        client.email.loadDetail(emailId, markRead = true)
    }

    val detail = detailState.valueOrNull()?.takeIf { it.summary.emailId == emailId }
    var contactHandles by remember(emailId) { mutableStateOf<Map<String, String>>(emptyMap()) }
    LaunchedEffect(state.epoch, detail?.summary?.emailId, detail?.summary?.senderAccount, detail?.summary?.to, detail?.cc, detail?.bcc) {
        val current = detail ?: return@LaunchedEffect
        val accounts = buildSet {
            current.summary.senderAccount?.let(::add)
            addAll(current.summary.to)
            addAll(current.cc)
            addAll(current.summary.cc)
            addAll(current.bcc)
        }.filter { validAccount(it) }.toSet()
        client.contacts.resolveMailHandles(accounts) { resolved ->
            contactHandles = resolved
        }
    }
    val canShowThread = detail?.summary?.let { !it.legacy && it.folder in setOf("inbox", "sent", "archive") } == true
    LaunchedEffect(state.epoch, emailId, canShowThread) {
        if (canShowThread) client.email.loadThread(emailId)
    }
    val members = threadState.valueOrNull().orEmpty()
    val position = members.indexOfFirst { it.emailId == emailId }
    val threaded = members.size > 1 && position >= 0 && (detail == null || canShowThread)
    val rows = mailbox.valueOrNull().orEmpty()
    val anchorIndex = rows.indexOfFirst { it.emailId == anchorId }
    val previous = rows.getOrNull(anchorIndex - 1)
    val next = if (anchorIndex >= 0) rows.getOrNull(anchorIndex + 1) else null
    val busy = state.working("email:mark:$emailId") || state.working("email:screener:$emailId")
    fun leaveMessage() {
        val current = client.navigation.state.value.current
        if (current.page == "email" && current.id == anchorId) client.navigation.back()
    }

    fun reply(message: EmailDetail) {
        val summary = message.summary
        val subject = if (summary.subject.startsWith("Re:", ignoreCase = true)) summary.subject else "Re: ${summary.subject}"
        client.email.editors.open(MailComposition(to = preferredMailRecipients(summary.replyTo, contactHandles), from = summary.replyFrom,
            subject = subject, key = "reply:" + emailId, inReplyTo = message.messageId ?: emailId,
            threadId = summary.threadId ?: emailId))
    }

    fun openReplyAll(message: EmailDetail) {
        val summary = message.summary
        val subject = if (summary.subject.startsWith("Re:", ignoreCase = true)) summary.subject else "Re: ${summary.subject}"
        val primaryRaw = summary.replyTo
        val primaryTarget = preferredMailRecipients(primaryRaw, contactHandles)
        val selfAddr = summary.rcptTo?.lowercase().orEmpty()
        val ccList = replyAllCcRecipients(
            candidates = (if (summary.outgoing) emptyList() else summary.to) + message.cc,
            selfAddr = selfAddr,
            primaryRaw = primaryRaw,
            handles = contactHandles,
        )
        client.email.editors.open(MailComposition(to = primaryTarget, cc = ccList.joinToString(", "),
            from = summary.replyFrom, subject = subject, key = "reply-all:" + emailId,
            inReplyTo = message.messageId ?: emailId, threadId = summary.threadId ?: emailId))
    }

    fun replyAll(message: EmailDetail) {
        if (message.summary.isBccCopy) confirmBccReplyAll = true else openReplyAll(message)
    }

    val subject = detail?.summary?.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
    ScreenBar(
        title = if (inPane && subject != null) subject else str(R.string.email_title),
        actions = {
            IconButton(enabled = previous != null && !busy, onClick = { previous?.let { client.navigation.select(it.emailId) } }) {
                Icon(Icons.Outlined.KeyboardArrowUp, str(R.string.email_previous))
            }
            IconButton(enabled = next != null && !busy, onClick = { next?.let { client.navigation.select(it.emailId) } }) {
                Icon(Icons.Outlined.KeyboardArrowDown, str(R.string.email_next))
            }
        },
    )

    EmailReaderLayout(bottomBar = {
        EmailReaderActions(client, detail, busy, ::reply, ::replyAll, ::leaveMessage)
    }) {
        if (threaded) {
            Text(subject ?: members[position].displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject)),
                style = MaterialTheme.typography.titleLarge)
            ThreadRows(members.subList(0, position), showAll, expand, select)
        }
        ReadFeedback(detailState) { client.email.loadDetail(emailId, allowRemoteImages) }
        if (detail != null) {
            val summary = detail.summary
            val sender = summary.authorName?.takeIf { summary.spoofWarnings.isEmpty() } ?: summary.from.ifBlank { summary.senderAccount ?: summary.mailFrom ?: str(R.string.email_unknown_sender) }

            if (canShowThread && (threadState is ReadState.Failed || threadState is ReadState.Stale)) {
                ReadFeedback(threadState) { client.email.loadThread(emailId) }
            }
            DetailCard {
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
                val (secLabel, secIcon, secTint) = when (summary.securityTier) {
                    "pqmail_e2ee_verified" -> Triple(str(R.string.email_security_pqmail_verified), Icons.Outlined.VerifiedUser, MaterialTheme.colorScheme.primary)
                    "pqmail_e2ee_tofu" -> Triple(str(R.string.email_security_pqmail_tofu), Icons.Outlined.VpnKey, MaterialTheme.colorScheme.tertiary)
                    "dmsg_e2ee_pq" -> Triple(str(R.string.email_security_pq), Icons.Outlined.VerifiedUser, MaterialTheme.colorScheme.primary)
                    "dmsg_e2ee_classic" -> Triple(str(R.string.email_security_classic), Icons.Outlined.WarningAmber, MaterialTheme.colorScheme.error)
                    "pgp_e2ee" -> Triple(str(R.string.email_security_pgp), Icons.Outlined.Key, MaterialTheme.colorScheme.primary)
                    "external_plain" -> Triple(str(R.string.email_security_plain), Icons.Outlined.WarningAmber, MaterialTheme.colorScheme.error)
                    "external_tls_pq" -> Triple(str(R.string.mail_smtp_pq), Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                    "legacy_letter" -> Triple(str(R.string.email_security_legacy), Icons.Outlined.MailOutline, MaterialTheme.colorScheme.onSurfaceVariant)
                    else -> Triple(str(R.string.email_security_external), Icons.Outlined.Public, MaterialTheme.colorScheme.onSurfaceVariant)
                }
                TextButton(onClick = { recipientsOpen = !recipientsOpen }, modifier = Modifier.testTag("mail-recipients-toggle")) {
                    val first = (summary.to.firstOrNull() ?: summary.rcptTo)?.let { preferredMailRecipient(it, contactHandles) }
                    Text(if (first.isNullOrBlank()) str(R.string.mail_recipients) else str(R.string.text_to_50fd5b7) + " · " +
                        android.text.BidiFormatter.getInstance(AppLanguage.locale()).unicodeWrap(first, android.text.TextDirectionHeuristics.LTR),
                        modifier = Modifier.weight(1f, fill = false), maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Icon(if (recipientsOpen) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                }
                if (recipientsOpen) {
                    listOf(R.string.text_to_50fd5b7 to summary.to.ifEmpty { listOfNotNull(summary.rcptTo) },
                        R.string.email_cc to detail.cc.ifEmpty { summary.cc }, R.string.email_bcc to detail.bcc)
                        .filter { it.second.isNotEmpty() }.forEach { (label, values) ->
                            LabelValue(str(label), values.joinToString(", ") { preferredMailRecipient(it, contactHandles) }, code = true)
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
                    summary.wireFormat?.let { fmt -> LabelValue(str(R.string.mail_format), fmt, code = true) }
                    detail.aiAttribution?.let { ai ->
                        val aiLabel = when (ai.subjectKind) {
                            "delegated_agent" -> str(R.string.email_ai_attribution_delegated)
                            "automated" -> str(R.string.email_ai_attribution_automated)
                            else -> ai.subjectKind
                        }
                        LabelValue("PQMail-AI/1", aiLabel)
                        ai.delegationRefHex?.let { ref -> LabelValue(str(R.string.mail_delegation), ref.take(16) + "…", code = true) }
                    }
                    detail.emailKeyGen?.let { gen -> LabelValue("EmailKey", "#$gen", code = true) }
                    if (detail.authentication.isEmpty()) {
                        summary.dmarcPass?.let { pass -> LabelValue("DMARC", if (pass) "pass" else "fail") }
                    } else {
                        detail.authentication.forEach { (name, result) -> LabelValue(name, result) }
                    }
                    if (detail.pqmailSenderPinned) {
                        val pinnedAddr = summary.authorMailbox ?: summary.mailFrom
                        if (!pinnedAddr.isNullOrBlank()) {
                            TextButton(
                                enabled = !busy,
                                onClick = { confirmForgetPqmailKey = pinnedAddr },
                                modifier = Modifier.testTag("email-pqmail-forget-key"),
                            ) {
                                Text(str(R.string.email_pqmail_forget_key), color = MaterialTheme.colorScheme.error)
                            }
                        }
                    }
                }
            }

            if (summary.spoofWarningDetails.isNotEmpty()) {
                summary.spoofWarningDetails.forEach { warning ->
                    val warningCopy = when (warning.kind) {
                        "outer_from_mismatch" -> str(
                            R.string.email_spoof_outer_from_mismatch,
                            warning.outerFrom.orEmpty().ifBlank { "—" },
                            warning.signedFrom.orEmpty().ifBlank { "—" },
                        )
                        "resealed_forward_detected" -> str(R.string.email_spoof_resealed_forward)
                        else -> str(R.string.email_spoof_warning)
                    }
                    Notice(text = warningCopy, warning = true)
                }
            } else if (summary.spoofWarnings.isNotEmpty()) {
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
                if (!threaded) Text(subject.orEmpty(), style = MaterialTheme.typography.titleLarge.copy(textDirection = androidx.compose.ui.text.style.TextDirection.Content))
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

            if (detail.structuredParts.isNotEmpty()) {
                DetailCard {
                    Text(str(R.string.email_structured_parts_title), style = MaterialTheme.typography.titleSmall)
                    Text(
                        str(R.string.email_structured_parts_untrusted),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    detail.structuredParts.forEachIndexed { idx, part ->
                        var expandedPart by remember(emailId, idx) { mutableStateOf(false) }
                        if (idx > 0) HorizontalDivider()
                        LabelValue(part.schemaUri, formatEmailSizeBytes(part.size), code = true)
                        Text(
                            "${part.contentType} · ${part.originClass}" + (part.intentHint?.let { " · $it" } ?: ""),
                            style = MaterialTheme.typography.bodySmall.code(),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        val preview = remember(part.dataB64) {
                            part.dataB64?.let { raw ->
                                runCatching {
                                    val normalized = raw.replace('-', '+').replace('_', '/')
                                    val padded = normalized + "=".repeat((4 - normalized.length % 4) % 4)
                                    val bytes = java.util.Base64.getDecoder().decode(padded)
                                    String(bytes, Charsets.UTF_8).take(4096)
                                }.getOrNull()
                            }
                        }
                        if (!preview.isNullOrBlank()) {
                            TextButton(onClick = { expandedPart = !expandedPart }) {
                                Text(str(R.string.text_show_more_items_688023e))
                            }
                            if (expandedPart) {
                                SelectionContainer {
                                    Text(preview, style = MaterialTheme.typography.bodySmall.code())
                                }
                            }
                        }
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
        }
        if (threaded) ThreadRows(members.subList(position + 1, members.size), showAll, expand, select)
    }

    if (confirmBccReplyAll && detail != null) {
        AlertDialog(
            onDismissRequest = { confirmBccReplyAll = false },
            title = { Text(str(R.string.email_bcc_reply_all_confirm_title)) },
            text = { Text(str(R.string.email_bcc_reply_all_confirm_body)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmBccReplyAll = false
                    openReplyAll(detail)
                }) {
                    Text(str(R.string.email_reply_all), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmBccReplyAll = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    confirmForgetPqmailKey?.let { addr ->
        AlertDialog(
            onDismissRequest = { confirmForgetPqmailKey = null },
            title = { Text(str(R.string.email_pqmail_forget_key_confirm_title)) },
            text = { Text(str(R.string.email_pqmail_forget_key_confirm_body, addr)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmForgetPqmailKey = null
                    client.email.forgetPqmailPin(addr) {
                        client.noticeText(str(R.string.email_pqmail_forget_key_done))
                    }
                }) {
                    Text(str(R.string.email_pqmail_forget_key), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmForgetPqmailKey = null }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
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

@Composable
private fun EmailReaderLayout(bottomBar: @Composable () -> Unit, content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(pagePadding()).testTag("email-detail"),
            verticalArrangement = Arrangement.spacedBy(12.dp), content = content)
        bottomBar()
    }
}

@Composable
private fun EmailReaderActions(client: ClientController, detail: EmailDetail?, busy: Boolean,
    reply: (EmailDetail) -> Unit, replyAll: (EmailDetail) -> Unit, leaveMessage: () -> Unit) {
    val summary = detail?.summary
    val canReply = summary != null && summary.folder != "screener" && summary.replyTo.isNotBlank()
    Row(Modifier.fillMaxWidth().padding(horizontal = pageMargin(), vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (summary != null && (!summary.legacy || canReply)) {
            Surface(shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
                Row {
                    if (!summary.legacy && summary.folder != "screener") {
                        if (summary.folder != "trash") IconButton(enabled = !busy, onClick = {
                            client.email.mark(summary.emailId, folder = "trash", onDone = leaveMessage)
                        }) { Icon(Icons.Outlined.Delete, str(R.string.text_move_to_trash_c4056f9)) }
                        val restore = summary.folder == "archive" || summary.folder == "trash"
                        IconButton(enabled = !busy, onClick = {
                            client.email.mark(summary.emailId, folder = if (restore) "inbox" else "archive", onDone = leaveMessage)
                        }) { Icon(if (restore) Icons.Outlined.Unarchive else Icons.Outlined.Archive, str(filingLabel(summary, restore))) }
                    }
                    if (canReply) IconButton(enabled = !busy, onClick = { reply(detail) }) {
                        Icon(Icons.AutoMirrored.Outlined.Reply, str(R.string.text_reply_b4c9334))
                    }
                    if (!summary.legacy) Box {
                        var open by remember { mutableStateOf(false) }
                        IconButton(enabled = !busy, onClick = { open = true }) { Icon(Icons.Outlined.MoreVert, str(R.string.more)) }
                        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                            if (canReply && (detail.cc.isNotEmpty() || summary.to.size > 1 || summary.isBccCopy)) {
                                DropdownMenuItem(text = { Text(str(R.string.email_reply_all)) },
                                    onClick = { open = false; replyAll(detail) })
                            }
                            DropdownMenuItem(text = { Text(str(if (summary.starred) R.string.email_remove_star else R.string.email_star)) },
                                onClick = { open = false; client.email.mark(summary.emailId, starred = !summary.starred) })
                            DropdownMenuItem(text = { Text(str(if (summary.read) R.string.text_mark_unread_b10bd76 else R.string.text_mark_as_read_008b048)) },
                                onClick = {
                                    open = false
                                    client.email.mark(summary.emailId, read = !summary.read) { if (summary.read) leaveMessage() }
                                })
                        }
                    }
                }
            }
        }
        Spacer(Modifier.weight(1f))
        FilledTonalIconButton(onClick = { client.email.editors.open(MailComposition()) }) {
            Icon(Icons.Outlined.Edit, str(R.string.email_compose))
        }
    }
}

@Composable
private fun ThreadRows(rows: List<EmailSummary>, showAll: Boolean, expand: () -> Unit, select: (String) -> Unit) {
    if (rows.isEmpty()) return
    val folded = rows.size > 2 && !showAll
    val visible = if (folded) listOf(rows.first(), rows.last()) else rows
    visible.forEachIndexed { index, item ->
        if (folded && index == 1) {
            TextButton(onClick = expand, modifier = Modifier.testTag("mail-thread-more")) {
                Icon(Icons.Outlined.UnfoldMore, null)
                Text(str(R.string.text_show_more_items_688023e) + " · " + localizedNumber((rows.size - 2).toLong()))
            }
        }
        val sender = item.authorName?.takeIf { item.spoofWarnings.isEmpty() } ?: item.from.ifBlank {
            item.senderAccount ?: item.mailFrom ?: str(R.string.email_unknown_sender)
        }
        ListItem(headlineContent = { Text(sender) },
            supportingContent = { Text(item.snippet, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            leadingContent = { Avatar(sender, item.senderAccount ?: item.from) },
            trailingContent = { Text(listTime(item.dateMs), style = MaterialTheme.typography.labelSmall) },
            modifier = Modifier.fillMaxWidth().clickable { select(item.emailId) }.testTag("mail-thread-" + item.emailId))
    }
}
