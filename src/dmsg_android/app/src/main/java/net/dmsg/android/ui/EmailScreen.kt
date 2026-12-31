package net.dmsg.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyItemScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Label
import androidx.compose.material.icons.automirrored.outlined.Reply
import androidx.compose.material.icons.automirrored.outlined.Send
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.toggleableState
import androidx.compose.ui.state.ToggleableState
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

internal fun emailCategoryLabelRes(category: EmailCategory): Int = when (category) {
    EmailCategory.PRIMARY -> R.string.email_category_primary
    EmailCategory.UPDATES -> R.string.email_category_updates
    EmailCategory.PURCHASES -> R.string.email_category_purchases
    EmailCategory.PROMOTIONS -> R.string.email_category_promotions
    EmailCategory.SOCIAL -> R.string.email_category_social
    EmailCategory.FORUMS -> R.string.email_category_forums
}

internal fun emailCategoryHintRes(category: EmailCategory): Int = when (category) {
    EmailCategory.PRIMARY -> R.string.email_category_primary_hint
    EmailCategory.UPDATES -> R.string.email_category_updates_hint
    EmailCategory.PURCHASES -> R.string.email_category_purchases_hint
    EmailCategory.PROMOTIONS -> R.string.email_category_promotions_hint
    EmailCategory.SOCIAL -> R.string.email_category_social_hint
    EmailCategory.FORUMS -> R.string.email_category_forums_hint
}

internal enum class EmailFolderTab(val key: String, val label: Int, val icon: ImageVector) {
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
    val pendingWork by client.email.pendingWork.collectAsStateWithLifecycle()
    val queued = remember(pendingWork) { pendingWork.filter { it.inMail } }
    val hasMore by client.email.hasMore.collectAsStateWithLifecycle()
    var showPaused by remember(state.epoch) { mutableStateOf(false) }
    val screenerPool by client.email.screenerStatus.collectAsStateWithLifecycle()
    val channelsState by client.messages.channels.state.collectAsStateWithLifecycle()
    var folder by remember { mutableStateOf(EmailFolderTab.entries.first { it.key == client.email.lastFolder }) }
    var category by remember { mutableStateOf(client.email.lastCategory) }
    var query by remember { mutableStateOf(client.email.lastQuery) }
    LaunchedEffect(folderHint) {
        EmailFolderTab.entries.firstOrNull { it.key == folderHint }?.let {
            if (it != folder) { folder = it; query = "" }
        }
    }
    var confirmEmptyTrash by remember { mutableStateOf(false) }
    var confirmBatchDelete by remember { mutableStateOf(false) }
    var menuOpen by remember { mutableStateOf(false) }
    var batchMoreOpen by remember { mutableStateOf(false) }
    var batchCategorySheetOpen by remember { mutableStateOf(false) }
    var searchAll by remember { mutableStateOf(false) }
    val enabledCategories = counts.activeCategories
    val showCategoryBar = folder == EmailFolderTab.INBOX && counts.shouldShowCategoryBar
    val activeCategory = if (
        folder == EmailFolderTab.INBOX &&
        showCategoryBar &&
        category != null &&
        enabledCategories.any { it.key == category }
    ) category else null
    var selectMode by remember(folder, activeCategory, query, searchAll, state.epoch) { mutableStateOf(false) }
    var selection by remember(folder, activeCategory, query, searchAll, state.epoch) { mutableStateOf<Set<String>>(emptySet()) }
    var revealedId by remember(folder, activeCategory, query, state.epoch) { mutableStateOf<String?>(null) }
    var showSuspectedSpam by remember(folder, activeCategory, state.epoch) { mutableStateOf(false) }
    val selecting = selectMode || selection.isNotEmpty()
    val batchBusy = state.working("email:batch")
    val haptics = LocalHapticFeedback.current
    val global by client.search.global.state.collectAsStateWithLifecycle()
    LaunchedEffect(query, searchAll) { if (searchAll) client.search.searchAll(query) }
    // Saved keys never hold what someone typed, so only browsing comes back where it was left.
    val listState = key(folder, activeCategory, query) {
        if (query.isEmpty()) workspaceListState(client.navigation, "email:list:${folder.key}:${activeCategory.orEmpty()}") else rememberLazyListState()
    }
    val unreadConversations = remember(channelsState) { unreadConversationCount(channelsState.valueOrNull().orEmpty()) }

    val syncError by client.email.syncError.collectAsStateWithLifecycle()
    var firstRead by remember { mutableStateOf(true) }
    LaunchedEffect(state.epoch, folder, activeCategory, query) {
        client.email.browse(folder.key, query, category = activeCategory, syncRemote = firstRead)
        firstRead = false
    }

    val items = emailsState.valueOrNull().orEmpty()
    val allSelectableItems = remember(items) { items.filter { it.selectable } }
    val selectedItems = remember(items, selection) { items.filter { it.emailId in selection } }
    val anyUnread = selectedItems.any { it.canMarkRead && !it.read }
    val anyRead = selectedItems.any { it.canMarkRead && it.read }
    val canBatchArchive = selectedItems.any { it.canArchive && it.folder !in setOf("archive", "trash") }
    val canBatchRestore = selectedItems.any { it.canArchive && it.folder in setOf("archive", "trash") }
    val canBatchTrash = selectedItems.any { it.canTrash }
    val canBatchStar = selectedItems.any { it.canStar }
    val canBatchCategorize = counts.isCategoriesEnabled && selectedItems.any { it.canCategorize }
    val preferBatchStar = selectedItems.any { it.canStar && !it.starred }
    val undoFolder = when (folder) {
        EmailFolderTab.INBOX, EmailFolderTab.SENT -> "inbox"
        EmailFolderTab.ARCHIVE -> "archive"
        EmailFolderTab.TRASH -> "trash"
        EmailFolderTab.SCREENER -> null
    }
    val shortWindow = LocalWindowInfo.current.containerDpSize.height < 480.dp

    val liveFolder by rememberUpdatedState(folder)
    val liveQuery by rememberUpdatedState(query)
    val liveSearchAll by rememberUpdatedState(searchAll)
    val liveEpoch by rememberUpdatedState(state.epoch)
    val liveSelecting by rememberUpdatedState(selecting)

    LaunchedEffect(items) {
        if (selection.isNotEmpty()) {
            val present = allSelectableItems.mapTo(mutableSetOf()) { it.emailId }
            val pruned = selection.filterTo(mutableSetOf()) { it in present }
            if (pruned.size != selection.size) selection = pruned
        }
    }
    LaunchedEffect(listState.isScrollInProgress, selecting) {
        if (listState.isScrollInProgress || selecting) revealedId = null
    }
    BackHandler(enabled = selecting) {
        selection = emptySet()
        selectMode = false
    }

    fun clearSelection() {
        selection = emptySet()
        selectMode = false
    }

    fun toggleSelect(item: EmailSummary) {
        if (!item.selectable || batchBusy) return
        val next = selection.toMutableSet()
        val added = if (item.emailId in next) {
            next.remove(item.emailId)
            false
        } else if (next.size < 200) {
            next.add(item.emailId)
            true
        } else {
            false
        }
        selection = next
        if (next.isNotEmpty()) selectMode = true
        haptics.performHapticFeedback(if (added) HapticFeedbackType.ToggleOn else HapticFeedbackType.ToggleOff)
    }

    fun leaveIfCurrent(ids: Collection<String>) {
        val current = client.navigation.state.value.current
        if (current.page == "email" && current.id in ids) client.navigation.back()
    }

    fun reportBatchResult(
        report: EmailBatchReport,
        sameScope: Boolean,
        singleLabel: String? = null,
        undoLabel: String? = null,
        onUndo: (() -> Unit)? = null,
    ) {
        val ok = report.succeeded.size
        val skipped = report.skipped.size
        val failed = report.failed.size
        if (failed > 0) {
            if (sameScope) {
                selection = report.failed.mapTo(mutableSetOf()) { it.emailId }
                selectMode = true
            }
            client.noticeText(str(R.string.email_batch_partial, ok, failed))
            return
        }
        if (sameScope) clearSelection()
        if (skipped > 0) {
            client.noticeText(str(R.string.email_batch_skipped, ok, skipped))
            return
        }
        if (ok == 0) return
        val msg = if (ok == 1 && singleLabel != null) singleLabel else str(R.string.email_batch_updated, ok)
        client.noticeText(msg, actionLabel = undoLabel, action = onUndo)
    }

    fun moveSingleWithUndo(item: EmailSummary, targetFolder: String) {
        val scopeEpoch = state.epoch
        val restoreTo = undoFolder
        val singleLabel = when (targetFolder) {
            "trash" -> str(R.string.file_moved_to_trash)
            "archive" -> str(R.string.text_archived_fafdfe8)
            else -> str(R.string.file_restored)
        }
        val undoWord = str(R.string.email_undo)
        val restoredWord = str(R.string.file_restored)
        client.email.mark(item.emailId, folder = targetFolder) {
            if (liveEpoch != scopeEpoch) return@mark
            leaveIfCurrent(listOf(item.emailId))
            if (restoreTo != null) {
                client.noticeText(singleLabel, actionLabel = undoWord) {
                    if (client.state.value.epoch != scopeEpoch) return@noticeText
                    client.email.mark(item.emailId, folder = restoreTo) {
                        if (client.state.value.epoch == scopeEpoch) client.noticeText(restoredWord)
                    }
                }
            }
        }
    }

    fun runBatchMark(targetFolder: String? = null, targetRead: Boolean? = null, targetStarred: Boolean? = null) {
        val ids = selectedItems.map { it.emailId }
        if (ids.isEmpty() || batchBusy) return
        val scopeFolder = folder
        val scopeQuery = query
        val scopeSearchAll = searchAll
        val scopeEpoch = state.epoch
        val restoreTo = undoFolder
        val changedReadIds = if (targetRead != null) {
            selectedItems.filter { it.canMarkRead && it.read != targetRead }.map { it.emailId }
        } else emptyList()
        val singleLabel = when (targetFolder) {
            "trash" -> str(R.string.file_moved_to_trash)
            "archive" -> str(R.string.text_archived_fafdfe8)
            "inbox" -> str(R.string.file_restored)
            else -> null
        }
        val undoWord = str(R.string.email_undo)
        val restoredWord = str(R.string.file_restored)
        client.email.markBatch(ids, folder = targetFolder, read = targetRead, starred = targetStarred) { report ->
            if (liveEpoch != scopeEpoch) return@markBatch
            if (targetFolder != null) leaveIfCurrent(report.succeeded)
            val sameScope = liveFolder == scopeFolder && liveQuery == scopeQuery && liveSearchAll == scopeSearchAll && liveSelecting
            val undoIds = if (targetRead != null) changedReadIds.filter { it in report.succeeded } else report.succeeded
            val canUndo = undoIds.isNotEmpty() && ((targetFolder != null && restoreTo != null) || targetRead != null)
            reportBatchResult(
                report = report,
                sameScope = sameScope,
                singleLabel = singleLabel,
                undoLabel = if (canUndo) undoWord else null,
                onUndo = if (canUndo) {
                    {
                        if (client.state.value.epoch == scopeEpoch) {
                            client.email.markBatch(
                                emailIds = undoIds,
                                folder = if (targetFolder != null) restoreTo else null,
                                read = targetRead?.not(),
                            ) { undoReport ->
                                if (client.state.value.epoch != scopeEpoch) return@markBatch
                                if (undoReport.failed.isNotEmpty()) {
                                    client.noticeText(str(R.string.email_batch_partial, undoReport.succeeded.size, undoReport.failed.size))
                                } else if (undoReport.skipped.isNotEmpty()) {
                                    client.noticeText(str(R.string.email_batch_skipped, undoReport.succeeded.size, undoReport.skipped.size))
                                } else client.noticeText(restoredWord)
                            }
                        }
                    }
                } else null,
            )
        }
    }

    fun runBatchScreener(decision: String) {
        val ids = selectedItems.map { it.emailId }
        if (ids.isEmpty() || batchBusy) return
        val scopeFolder = folder
        val scopeQuery = query
        val scopeSearchAll = searchAll
        val scopeEpoch = state.epoch
        client.email.decideScreenerBatch(ids, decision = decision, allowSender = false) { report ->
            if (liveEpoch != scopeEpoch) return@decideScreenerBatch
            leaveIfCurrent(report.succeeded)
            val sameScope = liveFolder == scopeFolder && liveQuery == scopeQuery && liveSearchAll == scopeSearchAll && liveSelecting
            reportBatchResult(report, sameScope = sameScope)
        }
    }

    fun runBatchCategory(target: EmailCategory?) {
        val ids = selectedItems.filter { it.canCategorize }.map { it.emailId }
        if (ids.isEmpty() || batchBusy) return
        val scopeFolder = folder
        val scopeQuery = query
        val scopeSearchAll = searchAll
        val scopeEpoch = state.epoch
        val singleLabel = target?.let { str(R.string.email_category_moved, str(emailCategoryLabelRes(it))) }
            ?: str(R.string.email_category_reset_auto)
        client.email.setCategoryBatch(ids, target?.key) { report ->
            if (liveEpoch != scopeEpoch) return@setCategoryBatch
            val sameScope = liveFolder == scopeFolder && liveQuery == scopeQuery && liveSearchAll == scopeSearchAll && liveSelecting
            reportBatchResult(report, sameScope = sameScope, singleLabel = singleLabel)
        }
    }

    WorkspaceBrowser(
        title = str(R.string.email_title),
        query = query,
        change = { query = it },
        prompt = str(R.string.email_search) + " · " + str(folder.label),
        list = listState,
        busy = selecting,
        actions = {
            if (shortWindow && selectedId == null && !selecting) IconButton(onClick = { client.email.editors.open(MailComposition()) }) { Icon(Icons.Outlined.Edit, str(R.string.email_compose)) }
            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(Icons.Outlined.MoreVert, str(R.string.more))
                }
                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                    DropdownMenuItem(
                        text = { Text(str(if (selecting) R.string.text_done_selecting_7faa60b else R.string.email_select_mode)) },
                        leadingIcon = { Icon(Icons.Outlined.Checklist, null) },
                        enabled = !searchAll && (selecting || allSelectableItems.isNotEmpty()),
                        onClick = {
                            menuOpen = false
                            if (selecting) clearSelection() else selectMode = true
                        },
                    )
                    DropdownMenuItem(text = { Text(str(R.string.text_refresh_cba212b)) }, leadingIcon = { Icon(Icons.Outlined.Refresh, null) },
                        onClick = { menuOpen = false; client.email.browse(folder.key, query, syncRemote = true, requested = true) })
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
        val foldActive = !searching &&
            (folder == EmailFolderTab.SCREENER || folder == EmailFolderTab.INBOX) &&
            counts.automation?.foldSuspectedSpam != false
        val partitioned = remember(items, foldActive, showSuspectedSpam, selectedId, selection) {
            partitionSuspectedSpam(items, foldActive, showSuspectedSpam, selectedId, selection)
        }
        val primaryItems = partitioned.primary
        val foldedSpamItems = partitioned.folded
        val expandSpam = partitioned.expandSpam
        val selectableItems = remember(partitioned.displayed) { partitioned.displayed.filter { it.selectable } }
        val allSelectableChosen = selectableItems.isNotEmpty() &&
            selectableItems.take(200).all { it.emailId in selection }
        if (!searching && !shortWindow && selectedId == null && !selecting) {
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
        Column(Modifier.fillMaxSize()) {
            if (selecting && !(searching && searchAll)) {
                Surface(
                    color = MaterialTheme.colorScheme.surfaceContainer,
                    modifier = Modifier.fillMaxWidth().testTag("email-batch-bar"),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 56.dp)
                            .padding(horizontal = pageMargin(), vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        IconButton(enabled = !batchBusy, onClick = ::clearSelection, modifier = Modifier.testTag("email-batch-close")) {
                            Icon(Icons.Outlined.Close, str(R.string.text_done_selecting_7faa60b))
                        }
                        Spacer(Modifier.width(4.dp))
                        val count = localizedNumber(selection.size)
                        val countLabel = str(R.string.text_selected_26244a5) + count
                        Text(
                            text = if (LocalDensity.current.fontScale >= 1.5f) count else countLabel,
                            style = MaterialTheme.typography.titleSmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f).semantics { contentDescription = countLabel },
                        )
                        IconButton(
                            enabled = !batchBusy && selectableItems.isNotEmpty(),
                            onClick = {
                                selection = if (allSelectableChosen) emptySet()
                                else selectableItems.take(200).mapTo(mutableSetOf()) { it.emailId }
                            },
                            modifier = Modifier.testTag("email-batch-select-all"),
                        ) {
                            Icon(
                                if (allSelectableChosen) Icons.Outlined.Deselect else Icons.Outlined.SelectAll,
                                str(if (allSelectableChosen) R.string.text_clear_selection_66ecd44 else R.string.email_select_all),
                            )
                        }
                        if (selection.isNotEmpty()) {
                            if (folder == EmailFolderTab.SCREENER) {
                                IconButton(
                                    enabled = !batchBusy,
                                    onClick = { runBatchScreener("allow") },
                                    modifier = Modifier.testTag("email-batch-screener-allow"),
                                ) {
                                    Icon(Icons.Outlined.Check, str(R.string.email_screener_allow_once))
                                }
                                IconButton(
                                    enabled = !batchBusy,
                                    onClick = { confirmBatchDelete = true },
                                    modifier = Modifier.testTag("email-batch-screener-delete"),
                                ) {
                                    Icon(Icons.Outlined.Delete, str(R.string.contacts_delete), tint = MaterialTheme.colorScheme.error)
                                }
                            } else {
                                if (anyUnread || anyRead) {
                                    IconButton(
                                        enabled = !batchBusy,
                                        onClick = { runBatchMark(targetRead = anyUnread) },
                                        modifier = Modifier.testTag("email-batch-read"),
                                    ) {
                                        Icon(
                                            if (anyUnread) Icons.Outlined.MarkEmailRead else Icons.Outlined.MarkEmailUnread,
                                            str(if (anyUnread) R.string.text_mark_as_read_008b048 else R.string.text_mark_unread_b10bd76),
                                        )
                                    }
                                }
                                if (canBatchArchive || canBatchRestore) {
                                    val restoreBatch = canBatchRestore && !canBatchArchive
                                    IconButton(
                                        enabled = !batchBusy,
                                        onClick = { runBatchMark(targetFolder = if (restoreBatch) "inbox" else "archive") },
                                        modifier = Modifier.testTag("email-batch-archive"),
                                    ) {
                                        Icon(
                                            if (restoreBatch) Icons.Outlined.Unarchive else Icons.Outlined.Archive,
                                            str(if (restoreBatch) R.string.email_move_to_inbox else R.string.email_archive),
                                        )
                                    }
                                }
                                if (folder != EmailFolderTab.TRASH) {
                                    IconButton(
                                        enabled = !batchBusy && canBatchTrash,
                                        onClick = { runBatchMark(targetFolder = "trash") },
                                        modifier = Modifier.testTag("email-batch-trash"),
                                    ) {
                                        Icon(Icons.Outlined.Delete, str(R.string.text_move_to_trash_c4056f9))
                                    }
                                }
                                if (canBatchStar || canBatchCategorize) {
                                    Box {
                                        IconButton(enabled = !batchBusy, onClick = { batchMoreOpen = true }) {
                                            Icon(Icons.Outlined.MoreVert, str(R.string.more))
                                        }
                                        DropdownMenu(expanded = batchMoreOpen, onDismissRequest = { batchMoreOpen = false }) {
                                            if (canBatchStar) {
                                                DropdownMenuItem(
                                                    text = { Text(str(if (preferBatchStar) R.string.email_star else R.string.email_remove_star)) },
                                                    leadingIcon = { Icon(Icons.Outlined.StarOutline, null) },
                                                    onClick = {
                                                        batchMoreOpen = false
                                                        runBatchMark(targetStarred = preferBatchStar)
                                                    },
                                                )
                                            }
                                            if (canBatchCategorize) {
                                                DropdownMenuItem(
                                                    text = { Text(str(R.string.email_category_change)) },
                                                    leadingIcon = { Icon(Icons.AutoMirrored.Outlined.Label, null) },
                                                    onClick = {
                                                        batchMoreOpen = false
                                                        batchCategorySheetOpen = true
                                                    },
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if (batchBusy) LinearProgressIndicator(Modifier.fillMaxWidth())
                }
            }
            LazyColumn(
                modifier = Modifier.weight(1f).fillMaxWidth().testTag("email-list"),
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
            if (!searching && !selecting && showCategoryBar) {
                item(key = "inbox-categories") {
                    BrowseScopes {
                        BrowseChoice(str(R.string.email_category_all), activeCategory == null) {
                            category = null
                        }
                        enabledCategories.forEach { cat ->
                            BrowseChoice(
                                label = str(emailCategoryLabelRes(cat)),
                                selected = activeCategory == cat.key,
                                badge = counts.unreadCount(cat),
                            ) {
                                category = cat.key
                            }
                        }
                    }
                }
            }
            val waitingMarks = counts.pendingMarks - counts.conflictingMarks
            if (!searching && waitingMarks > 0) {
                item(key = "pending-marks") { Notice(str(R.string.text_waiting_to_sync_865c0a0) + " · " + localizedNumber(waitingMarks)) }
            }
            if (!searching && folder.key in setOf("inbox", "sent")) {
                if (queued.any { it.state == "paused" }) item(key = "paused-mail") {
                    SettingToggle(str(R.string.mail_paused), showPaused, { showPaused = it })
                }
                items(queued.filter { it.state != "paused" || showPaused }, key = { "queued:" + it.id }, contentType = { "pending-work" }) { row ->
                    PendingWorkRow(client, state, row)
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
            item { ReadFeedback(emailsState) { client.email.browse(folder.key, query, syncRemote = true, requested = true) } }
            syncError?.takeIf { emailsState is ReadState.Ready }?.let { issue ->
                item { Notice(errorText(issue)) {
                    TextButton(onClick = { client.email.browse(folder.key, query, syncRemote = true, requested = true) }) { Text(str(R.string.text_try_again_672e778)) }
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
                val renderEmailRow: @Composable LazyItemScope.(EmailSummary) -> Unit = { item ->
                    val sender = item.authorName?.takeUnless { item.outgoing || item.hasSecurityWarning }
                        ?: (if (item.hasSecurityWarning) item.authorMailbox else null)
                        ?: item.displaySender(str(R.string.email_no_recipient), str(R.string.email_unknown_sender))
                    val subject = item.displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject))
                    val snippet = if (item.legacyBodyUnrecoverable) str(R.string.email_legacy_unrecoverable_short) else item.snippet
                    val active = selectedId == item.emailId
                    val isChosen = item.emailId in selection
                    val readLabel = str(if (item.read) R.string.text_read_e0ed4e0 else R.string.mail_unread)
                    val restore = item.folder == "archive" || item.folder == "trash"
                    val largeText = LocalDensity.current.fontScale >= 1.5f
                    val rowBg = if (isChosen || (!selecting && active)) {
                        MaterialTheme.colorScheme.secondaryContainer
                    } else {
                        MaterialTheme.colorScheme.page
                    }
                    val archiveAction = if (item.canArchive) {
                        SwipeRowAction(
                            label = str(filingLabel(item, restore)),
                            icon = if (restore) Icons.Outlined.Unarchive else Icons.Outlined.Archive,
                            testTag = "email-swipe-archive-${item.emailId}",
                            onClick = { moveSingleWithUndo(item, if (restore) "inbox" else "archive") },
                        )
                    } else null
                    // Unread messages mark as read on leading swipe; already-read messages archive
                    // (or restore) directly, matching Gmail instead of toggling back to unread.
                    val startAction = when {
                        item.canMarkRead && !item.read -> SwipeRowAction(
                            label = str(R.string.text_mark_as_read_008b048),
                            icon = Icons.Outlined.MarkEmailRead,
                            testTag = "email-swipe-read-${item.emailId}",
                            onClick = { client.email.mark(item.emailId, read = true) },
                        )
                        archiveAction != null -> archiveAction.copy(
                            testTag = "email-swipe-start-archive-${item.emailId}",
                        )
                        else -> null
                    }
                    val trashAction = if (item.canTrash) {
                        SwipeRowAction(
                            label = str(R.string.contacts_delete),
                            icon = Icons.Outlined.Delete,
                            destructive = true,
                            testTag = "email-swipe-trash-${item.emailId}",
                            onClick = { moveSingleWithUndo(item, "trash") },
                        )
                    } else null
                    // Put the non-destructive filing action on the outer edge so a deep swipe
                    // expands it cleanly without risking accidental full-swipe deletion.
                    val endActions = listOfNotNull(trashAction, archiveAction)

                    SwipeActionRow(
                        key = item.emailId,
                        enabled = !selecting && !batchBusy && (startAction != null || endActions.isNotEmpty()),
                        revealed = revealedId == item.emailId,
                        onRevealedChange = { isOpen ->
                            if (isOpen) revealedId = item.emailId
                            else if (revealedId == item.emailId) revealedId = null
                        },
                        startAction = startAction,
                        endActions = endActions,
                        endFullAction = archiveAction,
                        foregroundColor = rowBg,
                        // Another category brings back many of the same rows. A row that returns while it
                        // fades out leaves its old layer drawn over the search field once the list scrolls.
                        modifier = Modifier.animateItem(fadeOutSpec = null),
                    ) {
                        BrowseRow(
                            title = sender,
                            modifier = Modifier
                                .semantics {
                                    if (selecting) toggleableState = ToggleableState(isChosen)
                                    else if (selectedId != null) selected = active
                                    stateDescription = readLabel
                                }
                                .combinedClickable(
                                    role = if (selecting) Role.Checkbox else Role.Button,
                                    onClick = {
                                        if (selecting) {
                                            toggleSelect(item)
                                        } else if (revealedId != null) {
                                            revealedId = null
                                        } else {
                                            select(item.emailId)
                                        }
                                    },
                                    onLongClickLabel = str(R.string.email_select_mode),
                                    onLongClick = if (item.selectable && !batchBusy) ({
                                        revealedId = null
                                        haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                        if (!isChosen) toggleSelect(item) else selectMode = true
                                    }) else null,
                                )
                                .testTag("email-row-${item.emailId}"),
                            emphasized = !item.read,
                            leading = {
                                Box(
                                    modifier = Modifier
                                        .size(40.dp)
                                        .clip(CircleShape)
                                        .then(
                                            if (item.selectable && !batchBusy) {
                                                Modifier.clickable(
                                                    role = Role.Checkbox,
                                                    onClickLabel = str(R.string.email_select_mode),
                                                ) {
                                                    revealedId = null
                                                    toggleSelect(item)
                                                }
                                            } else Modifier
                                        )
                                        .testTag("email-avatar-${item.emailId}"),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    if (isChosen) {
                                        Box(
                                            modifier = Modifier
                                                .fillMaxSize()
                                                .background(MaterialTheme.colorScheme.primary, CircleShape),
                                            contentAlignment = Alignment.Center,
                                        ) {
                                            Icon(
                                                Icons.Outlined.Check,
                                                str(R.string.text_selected_fea261f),
                                                tint = MaterialTheme.colorScheme.onPrimary,
                                            )
                                        }
                                    } else {
                                        Avatar(sender, item.senderAccount ?: item.from.ifEmpty { item.emailId })
                                    }
                                }
                            },
                            supporting = {
                                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Text(
                                        text = subject,
                                        style = MaterialTheme.typography.bodyMedium,
                                        fontWeight = if (!item.read) FontWeight.SemiBold else FontWeight.Normal,
                                        maxLines = if (largeText) Int.MAX_VALUE else 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    val showCategoryTag = counts.isCategoriesEnabled &&
                                        item.canCategorize &&
                                        item.resolvedCategory != EmailCategory.PRIMARY &&
                                        ((folder == EmailFolderTab.INBOX && activeCategory == null) || searching)
                                    if (showCategoryTag) {
                                        Text(
                                            text = str(emailCategoryLabelRes(item.resolvedCategory)),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                    if (snippet.isNotBlank()) Text(
                                        text = snippet,
                                        style = MaterialTheme.typography.bodySmall,
                                        maxLines = if (largeText) Int.MAX_VALUE else 2,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    if (item.bounced.isNotEmpty()) {
                                        Text(partlyDelivered(item.bounced), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.error)
                                    }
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
                                        if (item.hasPhishingWarning) {
                                            Icon(Icons.Outlined.ErrorOutline, str(R.string.email_guard_phishing_banner), Modifier.size(14.dp), tint = MaterialTheme.colorScheme.error)
                                        }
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
                    }
                }
                items(primaryItems, key = { it.emailId }, contentType = { "email-row" }, itemContent = renderEmailRow)
                if (foldedSpamItems.isNotEmpty() && primaryItems.isNotEmpty()) {
                    item(key = "suspected-spam-toggle") {
                        TextButton(
                            onClick = { showSuspectedSpam = !showSuspectedSpam },
                            modifier = Modifier.fillMaxWidth().testTag("email-suspected-spam-toggle"),
                        ) {
                            Icon(if (expandSpam) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                            Spacer(Modifier.width(8.dp))
                            Text(str(R.string.email_guard_suspected_spam) + " · " + localizedNumber(foldedSpamItems.size.toLong()))
                        }
                    }
                }
                if (expandSpam && foldedSpamItems.isNotEmpty()) {
                    items(foldedSpamItems, key = { it.emailId }, contentType = { "email-row" }, itemContent = renderEmailRow)
                }
                if (hasMore) item(key = "more") {
                    LaunchedEffect(items.size) { client.email.more() }
                    TextButton(onClick = { client.email.more() }, enabled = !state.working("email:browse"), modifier = Modifier.fillMaxWidth()) {
                        Text(str(R.string.text_load_more_4e1d9f8))
                    }
                }
            }
            }
        }
    }

    if (confirmBatchDelete) ConfirmDialog(
        title = str(R.string.email_batch_delete_confirm_title, selection.size),
        text = str(R.string.email_batch_delete_confirm_body),
        confirmLabel = str(R.string.contacts_delete),
        destructive = true,
        onDismiss = { confirmBatchDelete = false },
        onConfirm = { confirmBatchDelete = false; runBatchScreener("delete") },
    )

    if (confirmEmptyTrash) ConfirmDialog(
        title = str(R.string.email_empty_trash_confirm_title),
        text = str(R.string.email_empty_trash_confirm_body),
        confirmLabel = str(R.string.email_empty_trash),
        destructive = true,
        onDismiss = { confirmEmptyTrash = false },
        onConfirm = { confirmEmptyTrash = false; client.email.emptyTrash() },
    )

    if (batchCategorySheetOpen) {
        EmailCategoryPickerSheet(
            categories = enabledCategories,
            current = null,
            showReset = selectedItems.any { it.categorySource == "manual" },
            onDismiss = { batchCategorySheetOpen = false },
            onSelect = { target ->
                batchCategorySheetOpen = false
                runBatchCategory(target)
            },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun EmailCategoryPickerSheet(
    categories: List<EmailCategory>,
    current: EmailCategory?,
    showReset: Boolean,
    onDismiss: () -> Unit,
    onSelect: (EmailCategory?) -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        OnCard {
            Column(
                Modifier
                    .verticalScroll(rememberScrollState())
                    .padding(bottom = 16.dp)
                    .testTag("email-category-picker"),
            ) {
                Text(
                    text = str(R.string.email_category_change),
                    modifier = Modifier.padding(horizontal = pageMargin(), vertical = 8.dp),
                    style = MaterialTheme.typography.titleLarge,
                )
                categories.forEach { cat ->
                    RadioChoiceRow(
                        title = str(emailCategoryLabelRes(cat)),
                        selected = current == cat,
                        subtitle = str(emailCategoryHintRes(cat)),
                    ) {
                        onSelect(cat)
                    }
                }
                if (showReset) {
                    HorizontalDivider(Modifier.padding(vertical = 4.dp))
                    ListRow(
                        headline = str(R.string.email_category_reset_auto),
                        icon = Icons.Outlined.Restore,
                    ) {
                        onSelect(null)
                    }
                }
            }
        }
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
    val counts by client.email.counts.collectAsStateWithLifecycle()
    var allowRemoteImages by remember(emailId) { mutableStateOf(false) }
    var expandSecurity by remember(emailId) { mutableStateOf(false) }
    var recipientsOpen by remember(emailId) { mutableStateOf(false) }
    var showHtml by remember(emailId) { mutableStateOf(false) }
    var confirmDecision by remember(emailId) { mutableStateOf<String?>(null) }
    var confirmBccReplyAll by remember(emailId) { mutableStateOf(false) }
    var confirmForgetPqmailKey by remember(emailId) { mutableStateOf<String?>(null) }
    var categoryPickerOpen by remember(emailId) { mutableStateOf(false) }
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
    val busy = state.working("email:mark:$emailId") || state.working("email:screener:$emailId") || state.working("email:category:$emailId")
    fun applyCategory(target: EmailCategory?) {
        val summary = detail?.summary ?: return
        val senderKey = summary.categorySenderKey
        val scopeEpoch = state.epoch
        val catLabel = target?.let { str(emailCategoryLabelRes(it)) }
        val movedMsg = catLabel?.let { str(R.string.email_category_moved, it) } ?: str(R.string.email_category_reset_auto)
        val alwaysLabel = str(R.string.email_category_always_sender)
        val ruleSavedMsg = catLabel?.let { str(R.string.email_category_rule_saved, it) }
        client.email.setCategory(summary.emailId, target?.key) {
            if (client.state.value.epoch != scopeEpoch) return@setCategory
            if (target != null && senderKey != null && ruleSavedMsg != null) {
                client.noticeText(movedMsg, actionLabel = alwaysLabel) {
                    if (client.state.value.epoch != scopeEpoch) return@noticeText
                    client.email.setCategoryRule(senderKey, target.key) {
                        if (client.state.value.epoch == scopeEpoch) client.noticeText(ruleSavedMsg)
                    }
                }
            } else {
                client.noticeText(movedMsg)
            }
        }
    }
    fun leaveMessage() {
        val current = client.navigation.state.value.current
        if (current.page == "email" && current.id == anchorId) client.navigation.back()
    }

    fun reply(message: EmailDetail) {
        val summary = message.summary
        val subject = if (summary.subject.startsWith("Re:", ignoreCase = true)) summary.subject else "Re: ${summary.subject}"
        client.email.editors.open(MailComposition(to = preferredMailRecipients(message.replyTo.joinToString(", "), contactHandles), from = summary.replyFrom,
            subject = subject, key = "reply:" + emailId, inReplyTo = message.messageId ?: emailId,
            threadId = summary.threadId ?: emailId))
    }

    fun openReplyAll(message: EmailDetail) {
        val summary = message.summary
        val subject = if (summary.subject.startsWith("Re:", ignoreCase = true)) summary.subject else "Re: ${summary.subject}"
        val primaryRaw = message.replyTo.joinToString(", ")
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
        EmailReaderActions(
            client = client,
            detail = detail,
            categoriesEnabled = counts.isCategoriesEnabled,
            busy = busy,
            reply = ::reply,
            replyAll = ::replyAll,
            leaveMessage = ::leaveMessage,
            openCategoryPicker = { categoryPickerOpen = true },
        )
    }) {
        if (threaded) {
            Text(subject ?: members[position].displaySubject(str(R.string.email_legacy_letter), str(R.string.email_no_subject)),
                style = MaterialTheme.typography.titleLarge)
            ThreadRows(members.subList(0, position), showAll, expand, select)
        }
        ReadFeedback(detailState) { client.email.loadDetail(emailId, allowRemoteImages) }
        if (detail != null) {
            val summary = detail.summary
            val sender = summary.authorName?.takeIf { !summary.hasSecurityWarning }
                ?: (if (summary.hasSecurityWarning) summary.authorMailbox else null)
                ?: summary.from.ifBlank { summary.senderAccount ?: summary.mailFrom ?: str(R.string.email_unknown_sender) }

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
                    if (summary.canCategorize && counts.isCategoriesEnabled) {
                        val catName = str(emailCategoryLabelRes(summary.resolvedCategory))
                        val sourceName = when (summary.categorySource) {
                            "manual" -> str(R.string.email_category_source_manual)
                            "sender_rule" -> str(R.string.email_category_source_rule)
                            else -> {
                                val conf = summary.mailGuard?.categoryConfidenceBps
                                if (conf != null) "${str(R.string.email_category_source_model)} · ${(conf + 50) / 100}%"
                                else str(R.string.email_category_source_model)
                            }
                        }
                        LabelValue(str(R.string.email_category_label), "$catName · $sourceName")
                        if (summary.categorySource == "manual") {
                            TextButton(
                                enabled = !busy,
                                onClick = { applyCategory(null) },
                                modifier = Modifier.testTag("email-category-reset"),
                            ) {
                                Text(str(R.string.email_category_reset_auto))
                            }
                        }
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

            val warningLines = buildList {
                if (summary.spoofWarningDetails.isNotEmpty()) {
                    summary.spoofWarningDetails.forEach { warning ->
                        add(
                            when (warning.kind) {
                                "outer_from_mismatch" -> str(
                                    R.string.email_spoof_outer_from_mismatch,
                                    warning.outerFrom.orEmpty().ifBlank { "—" },
                                    warning.signedFrom.orEmpty().ifBlank { "—" },
                                )
                                "resealed_forward_detected" -> str(R.string.email_spoof_resealed_forward)
                                "dmarc_failed" -> str(if (detail.authentication["DMARC"] == "none") R.string.email_spoof_no_dmarc else R.string.email_spoof_warning)
                                else -> str(R.string.email_spoof_warning)
                            }
                        )
                    }
                } else if (summary.spoofWarnings.isNotEmpty()) {
                    add(str(R.string.email_spoof_warning))
                }
                if (summary.hasPhishingWarning) {
                    val guardReasons = summary.mailGuard?.reasons.orEmpty()
                    val hasSpoof = summary.spoofWarnings.isNotEmpty() || summary.spoofWarningDetails.isNotEmpty()
                    if (guardReasons.isNotEmpty() || !hasSpoof) {
                        add(str(R.string.email_guard_phishing_banner))
                    }
                    guardReasons.forEach { reason ->
                        val p0 = reason.params.getOrNull(0)?.takeIf(String::isNotBlank) ?: "—"
                        val p1 = reason.params.getOrNull(1)?.takeIf(String::isNotBlank) ?: "—"
                        add(
                            when (reason.code) {
                                "link_text_mismatch" -> str(R.string.email_guard_link_mismatch, p0, p1)
                                "lookalike_correspondent_domain" -> str(R.string.email_guard_lookalike_contact, p0, p1)
                                "brand_impersonation" -> str(R.string.email_guard_brand_impersonation, p0, p1)
                                "html_password_form" -> str(R.string.email_guard_password_form)
                                "double_extension_attachment", "risky_executable_attachment", "html_attachment" ->
                                    str(R.string.email_guard_risky_attachment, p0)
                                "alias_unexpected_domain" -> str(R.string.email_guard_alias_unexpected, p0, p1)
                                "known_name_other_address" -> str(R.string.email_guard_known_name, p0)
                                "poses_as_mail_provider" -> str(R.string.email_guard_mail_provider, p0)
                                "payment_request" -> str(R.string.email_guard_payment)
                                "disguised_word" -> str(R.string.email_guard_disguised_word, p0)
                                "link_stored_page" -> str(R.string.email_guard_stored_page, p0)
                                else -> str(R.string.email_guard_phishing_banner)
                            }
                        )
                    }
                } else if (summary.isSuspectedSpam) {
                    add(str(R.string.email_guard_suspected_spam))
                }
                if (summary.bounced.isNotEmpty()) {
                    add(partlyDelivered(summary.bounced))
                }
            }.distinct()

            if (warningLines.isNotEmpty()) {
                val showNotSpam = summary.canGuardFeedback && (summary.hasPhishingWarning || summary.isSuspectedSpam)
                Notice(
                    text = warningLines.joinToString("\n"),
                    warning = true,
                    action = if (showNotSpam) ({
                        TextButton(
                            enabled = !busy,
                            onClick = { client.email.guardFeedback(summary.emailId, "not_spam") },
                        ) {
                            Text(str(R.string.email_guard_not_spam))
                        }
                    }) else null,
                )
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
                    TextButton(onClick = { allowRemoteImages = true; client.email.loadDetail(emailId, true) }) {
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
                    val readable = detail.text
                    if (html != null) {
                        InlineMailHtml(
                            html = html,
                            fallbackText = readable,
                            client = client,
                            modifier = Modifier.fillMaxWidth(),
                            allowRemoteImages = allowRemoteImages || detail.contactImagesAllowed,
                            embeddedWebView = !showHtml,
                        )
                        FormattedMailButton(html, client) { showHtml = true }
                        if (showHtml) MailHtmlReader(subject.orEmpty(), html, allowRemoteImages || detail.contactImagesAllowed, client) { showHtml = false }
                    } else if (readable.isNotBlank()) {
                        SelectionContainer {
                            Text(readable, style = MaterialTheme.typography.bodyLarge.copy(textDirection = androidx.compose.ui.text.style.TextDirection.Content))
                        }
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

    if (confirmBccReplyAll && detail != null) ConfirmDialog(
        title = str(R.string.email_bcc_reply_all_confirm_title),
        text = str(R.string.email_bcc_reply_all_confirm_body),
        confirmLabel = str(R.string.email_reply_all),
        destructive = true,
        onDismiss = { confirmBccReplyAll = false },
        onConfirm = { confirmBccReplyAll = false; openReplyAll(detail) },
    )

    confirmForgetPqmailKey?.let { addr ->
        ConfirmDialog(
            title = str(R.string.email_pqmail_forget_key_confirm_title),
            text = str(R.string.email_pqmail_forget_key_confirm_body, addr),
            confirmLabel = str(R.string.email_pqmail_forget_key),
            destructive = true,
            onDismiss = { confirmForgetPqmailKey = null },
            onConfirm = {
                confirmForgetPqmailKey = null
                client.email.forgetPqmailPin(addr) {
                    client.noticeText(str(R.string.email_pqmail_forget_key_done))
                }
            },
        )
    }

    if (categoryPickerOpen && detail != null) {
        EmailCategoryPickerSheet(
            categories = counts.activeCategories,
            current = detail.summary.resolvedCategory,
            showReset = detail.summary.categorySource == "manual",
            onDismiss = { categoryPickerOpen = false },
            onSelect = { target ->
                categoryPickerOpen = false
                applyCategory(target)
            },
        )
    }

    confirmDecision?.let { decision ->
        val label = when (decision) { "allow" -> R.string.mail_allow_future; "block" -> R.string.email_screener_block; else -> R.string.mail_delete_one }
        ConfirmDialog(
            title = str(label),
            text = detail?.summary?.authorMailbox ?: detail?.summary?.from.orEmpty(),
            confirmLabel = str(if (decision == "delete") R.string.contacts_delete else label),
            onDismiss = { confirmDecision = null },
            onConfirm = {
                confirmDecision = null
                client.email.decideScreener(emailId, decision, allowSender = decision == "allow") { leaveMessage() }
            },
        )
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
private fun EmailReaderActions(
    client: ClientController,
    detail: EmailDetail?,
    categoriesEnabled: Boolean,
    busy: Boolean,
    reply: (EmailDetail) -> Unit,
    replyAll: (EmailDetail) -> Unit,
    leaveMessage: () -> Unit,
    openCategoryPicker: () -> Unit,
) {
    val summary = detail?.summary
    val canReply = summary != null && summary.folder != "screener" && detail.replyTo.isNotEmpty()
    val canCategorize = summary != null && summary.canCategorize && categoriesEnabled
    val hasMore = summary != null && (
        (canReply && (detail.cc.isNotEmpty() || summary.to.size > 1 || summary.isBccCopy)) ||
        summary.canStar ||
        summary.canMarkRead ||
        canCategorize ||
        summary.canGuardFeedback
    )
    Row(Modifier.fillMaxWidth().padding(horizontal = pageMargin(), vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically) {
        if (summary != null && (summary.canTrash || summary.canArchive || canReply || hasMore)) {
            Surface(shape = CircleShape, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
                Row {
                    if (summary.canTrash) {
                        IconButton(enabled = !busy, onClick = {
                            client.email.mark(summary.emailId, folder = "trash", onDone = leaveMessage)
                        }) { Icon(Icons.Outlined.Delete, str(R.string.text_move_to_trash_c4056f9)) }
                    }
                    if (summary.canArchive) {
                        val restore = summary.folder == "archive" || summary.folder == "trash"
                        IconButton(enabled = !busy, onClick = {
                            client.email.mark(summary.emailId, folder = if (restore) "inbox" else "archive", onDone = leaveMessage)
                        }) { Icon(if (restore) Icons.Outlined.Unarchive else Icons.Outlined.Archive, str(filingLabel(summary, restore))) }
                    }
                    if (canReply) IconButton(enabled = !busy, onClick = { reply(detail) }) {
                        Icon(Icons.AutoMirrored.Outlined.Reply, str(R.string.text_reply_b4c9334))
                    }
                    if (hasMore) Box {
                        var open by remember { mutableStateOf(false) }
                        IconButton(enabled = !busy, onClick = { open = true }) { Icon(Icons.Outlined.MoreVert, str(R.string.more)) }
                        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                            if (canReply && (detail.cc.isNotEmpty() || summary.to.size > 1 || summary.isBccCopy)) {
                                DropdownMenuItem(text = { Text(str(R.string.email_reply_all)) },
                                    onClick = { open = false; replyAll(detail) })
                            }
                            if (summary.canStar) {
                                DropdownMenuItem(text = { Text(str(if (summary.starred) R.string.email_remove_star else R.string.email_star)) },
                                    onClick = { open = false; client.email.mark(summary.emailId, starred = !summary.starred) })
                            }
                            if (summary.canMarkRead) {
                                DropdownMenuItem(text = { Text(str(if (summary.read) R.string.text_mark_unread_b10bd76 else R.string.text_mark_as_read_008b048)) },
                                    onClick = {
                                        open = false
                                        client.email.mark(summary.emailId, read = !summary.read) { if (summary.read) leaveMessage() }
                                    })
                            }
                            if (canCategorize) {
                                DropdownMenuItem(
                                    text = { Text(str(R.string.email_category_change)) },
                                    onClick = {
                                        open = false
                                        openCategoryPicker()
                                    },
                                )
                            }
                            if (summary.canGuardFeedback) {
                                val clearWarn = summary.hasPhishingWarning || summary.isSuspectedSpam
                                DropdownMenuItem(
                                    text = { Text(str(if (clearWarn) R.string.email_guard_not_spam else R.string.email_guard_mark_spam)) },
                                    onClick = {
                                        open = false
                                        client.email.guardFeedback(summary.emailId, if (clearWarn) "not_spam" else "spam")
                                    },
                                )
                            }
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
        val sender = item.authorName?.takeIf { !item.hasSecurityWarning }
            ?: (if (item.hasSecurityWarning) item.authorMailbox else null)
            ?: item.from.ifBlank {
                item.senderAccount ?: item.mailFrom ?: str(R.string.email_unknown_sender)
            }
        ListItem(headlineContent = { Text(sender) },
            supportingContent = { Text(item.snippet, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            leadingContent = { Avatar(sender, item.senderAccount ?: item.from) },
            trailingContent = { Text(listTime(item.dateMs), style = MaterialTheme.typography.labelSmall) },
            modifier = Modifier.fillMaxWidth().clickable { select(item.emailId) }.testTag("mail-thread-" + item.emailId))
    }
}
