package net.dmsg.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

private enum class ContactScopeTab(val key: String, val label: Int) {
    ALL("all", R.string.contacts_all),
    DMSG("dmsg", R.string.contacts_dmsg),
    EXTERNAL("external", R.string.contacts_external),
    BLOCKED("blocked", R.string.contacts_blocked),
}

@Composable
fun ContactsScreen(client: ClientController, state: UiState, select: (String) -> Unit) {
    val hitsState by client.contacts.hits.state.collectAsStateWithLifecycle()
    val groups by client.contacts.groups.collectAsStateWithLifecycle()
    val projection by client.contacts.projection.collectAsStateWithLifecycle()
    val pendingJobs by client.contacts.pendingJobs.collectAsStateWithLifecycle()
    var scope by remember { mutableStateOf(ContactScopeTab.ALL) }
    var activeGroup by remember { mutableStateOf<String?>(null) }
    var query by remember { mutableStateOf("") }
    var creating by remember { mutableStateOf(false) }
    var vcardOpen by remember { mutableStateOf(false) }
    var newBlockedRule by remember { mutableStateOf("") }
    val listState = key(scope, activeGroup, query) { rememberLazyListState() }

    LaunchedEffect(state.epoch, scope, activeGroup, query) {
        client.contacts.browse(query = query, filterKind = scope.key, group = activeGroup)
    }

    val blockedExternalRules = remember(projection) {
        ((projection?.blockedExternal.orEmpty()) + (projection?.standaloneBlockedExternal.orEmpty())).distinct().sorted()
    }

    WorkspaceBrowser(
        title = str(R.string.contacts_title),
        query = query,
        change = { query = it },
        prompt = str(R.string.contacts_search),
        actions = {
            IconButton(onClick = { vcardOpen = true }) {
                Icon(Icons.Outlined.ImportExport, str(R.string.contacts_vcard))
            }
            IconButton(onClick = { client.contacts.browse(query, scope.key, activeGroup, syncRemote = true) }) {
                Icon(Icons.Outlined.Refresh, str(R.string.text_refresh_cba212b))
            }
        },
    ) { searching ->
        if (!searching) {
            ScreenFab {
                val atTop by remember(listState) { derivedStateOf { listState.firstVisibleItemIndex == 0 } }
                ExtendedFloatingActionButton(
                    onClick = { creating = true },
                    expanded = atTop,
                    icon = { Icon(Icons.Outlined.PersonAdd, str(R.string.contacts_new)) },
                    text = { Text(str(R.string.contacts_new)) },
                )
            }
        }
        LazyColumn(
            modifier = Modifier.fillMaxSize().testTag("contacts-list"),
            state = listState,
            contentPadding = pagePadding(top = 0.dp, bottom = FabClearance),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            browseScopesItem(searching) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    BrowseScopes {
                        ContactScopeTab.entries.forEach { tab ->
                            val badge = if (tab == ContactScopeTab.BLOCKED) projection?.effectiveBlockedAccounts?.size ?: 0 else 0
                            BrowseChoice(
                                label = str(tab.label),
                                selected = scope == tab && activeGroup == null,
                                badge = badge,
                            ) {
                                scope = tab
                                activeGroup = null
                            }
                        }
                    }
                    if (groups.isNotEmpty() && scope != ContactScopeTab.BLOCKED) {
                        BrowseScopes {
                            BrowseChoice(label = str(R.string.contacts_all_groups), selected = activeGroup == null) {
                                activeGroup = null
                            }
                            groups.forEach { group ->
                                BrowseChoice(label = group, selected = activeGroup == group) {
                                    activeGroup = if (activeGroup == group) null else group
                                }
                            }
                        }
                    }
                }
            }
            if (pendingJobs > 0) {
                item(key = "projection-pending") {
                    Notice(text = str(R.string.contacts_projection_pending), warning = true) {
                        TextButton(onClick = client.contacts::syncProjection) {
                            Text(str(R.string.contacts_retry_sync))
                        }
                    }
                }
            }
            if (scope == ContactScopeTab.BLOCKED) {
                item(key = "external-blocklist") {
                    DetailCard {
                        Text(str(R.string.contacts_blocked_email_rules), style = MaterialTheme.typography.titleSmall)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            OutlinedTextField(
                                value = newBlockedRule,
                                onValueChange = { newBlockedRule = it },
                                modifier = Modifier.weight(1f),
                                singleLine = true,
                                placeholder = { Text(str(R.string.contacts_block_rule_placeholder)) },
                            )
                            FilledTonalButton(
                                onClick = {
                                    val normalized = newBlockedRule.trim().lowercase()
                                    if (normalized.isNotEmpty()) {
                                        client.contacts.blockExternal(normalized, true) { newBlockedRule = "" }
                                    }
                                },
                                enabled = newBlockedRule.isNotBlank(),
                            ) {
                                Text(str(R.string.contacts_block))
                            }
                        }
                        blockedExternalRules.forEach { rule ->
                            Row(
                                modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(rule, style = MaterialTheme.typography.bodyMedium.code(), modifier = Modifier.weight(1f))
                                TextButton(onClick = { client.contacts.blockExternal(rule, false) }) {
                                    Text(str(R.string.contacts_unblock))
                                }
                            }
                        }
                    }
                }
            }
            item(key = "feedback") {
                ReadFeedback(hitsState) { client.contacts.browse(query, scope.key, activeGroup) }
            }
            val rows = hitsState.valueOrNull().orEmpty()
            if (hitsState is ReadState.Empty || (hitsState is ReadState.Ready && rows.isEmpty())) {
                item(key = "empty") {
                    EmptyState(
                        text = str(if (query.isBlank()) R.string.contacts_empty else R.string.contacts_no_results),
                        detail = str(if (query.isBlank()) R.string.contacts_empty_hint else R.string.contacts_search_empty_hint),
                        glyph = R.drawable.glyph_profile,
                    )
                }
            } else {
                items(rows, key = { it.entry.id }) { hit ->
                    val entry = hit.entry
                    val rec = entry.record
                    DetailCard {
                        ListRow(
                            headline = rec.effectiveName,
                            supporting = rec.subtitle.ifEmpty { null },
                            trailing = {
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                                    if (rec.dmsg?.verifiedAt != null) {
                                        Icon(
                                            Icons.Outlined.Verified,
                                            contentDescription = str(R.string.contacts_verified),
                                            tint = MaterialTheme.colorScheme.primary,
                                        )
                                    }
                                    if (rec.blocked) {
                                        Badge(
                                            containerColor = MaterialTheme.colorScheme.error,
                                            contentColor = MaterialTheme.colorScheme.onError,
                                        ) {
                                            Text(str(R.string.contacts_blocked))
                                        }
                                    }
                                }
                            },
                            onClick = { select(entry.id) },
                        )
                    }
                }
            }
        }
    }

    if (creating) {
        ContactEditorDialog(
            entry = null,
            onDismiss = { creating = false },
            onSave = { input, onError ->
                client.contacts.upsert(null, null, input, onError = onError) { saved ->
                    creating = false
                    select(saved.id)
                }
            },
        )
    }

    if (vcardOpen) {
        ContactVcardDialog(
            client = client,
            onDismiss = { vcardOpen = false },
        )
    }
}

@Composable
private fun ContactVcardDialog(client: ClientController, onDismiss: () -> Unit) {
    var draft by remember { mutableStateOf("") }
    var status by remember { mutableStateOf<String?>(null) }
    var errorCode by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(str(R.string.contacts_vcard_title)) },
        text = {
            Column(
                modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                errorCode?.let { Notice(text = it, warning = true) }
                status?.let { Notice(text = it) }
                FilledTonalButton(
                    onClick = {
                        busy = true
                        errorCode = null
                        client.contacts.exportVcard(
                            onError = { code ->
                                busy = false
                                errorCode = code
                            },
                        ) { vcf ->
                            busy = false
                            client.clipboard.copy(vcf)
                            status = str(R.string.contacts_vcard_exported)
                        }
                    },
                    enabled = !busy,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(str(R.string.contacts_vcard_export))
                }
                OutlinedTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    label = { Text(str(R.string.contacts_vcard_import_label)) },
                    minLines = 4,
                    maxLines = 8,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(
                enabled = !busy && draft.isNotBlank(),
                onClick = {
                    busy = true
                    errorCode = null
                    client.contacts.importVcard(
                        vcard = draft.trim(),
                        onError = { code ->
                            busy = false
                            errorCode = code
                        },
                    ) { result ->
                        busy = false
                        draft = ""
                        status = "${result.imported} / ${result.updated} / ${result.skipped}"
                    }
                },
            ) {
                Text(str(R.string.contacts_vcard_import))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(str(R.string.text_close_6cf4a77))
            }
        },
    )
}

@Composable
fun ContactDetailScreen(client: ClientController, state: UiState, contactId: String) {
    val detailState by client.contacts.detail.state.collectAsStateWithLifecycle()
    val projection by client.contacts.projection.collectAsStateWithLifecycle()
    val safetyReport by client.contacts.safetyReport.collectAsStateWithLifecycle()
    var editing by remember { mutableStateOf(false) }
    var confirmingBlock by remember { mutableStateOf(false) }
    var confirmingDelete by remember { mutableStateOf(false) }
    var showSafetyDialog by remember(contactId) { mutableStateOf(false) }

    LaunchedEffect(state.epoch, contactId) {
        client.contacts.loadDetail(contactId)
    }
    LaunchedEffect(safetyReport) {
        if (safetyReport?.warnings?.isNotEmpty() == true) {
            showSafetyDialog = true
        }
    }

    val entry = detailState.valueOrNull()
    val pageBar = LocalPageBar.current
    LaunchedEffect(entry?.record?.effectiveName) {
        pageBar?.title = entry?.record?.effectiveName ?: str(R.string.contacts_title)
        pageBar?.actions = if (entry != null) {
            {
                IconButton(onClick = { editing = true }) {
                    Icon(Icons.Outlined.Edit, str(R.string.contacts_edit))
                }
            }
        } else null
    }
    DisposableEffect(Unit) {
        onDispose {
            pageBar?.title = null
            pageBar?.actions = null
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(pagePadding()),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ReadFeedback(detailState) { client.contacts.loadDetail(contactId) }
        if (entry != null) {
            val rec = entry.record
            DetailCard {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Avatar(rec.effectiveName, rec.dmsg?.accountId ?: entry.id, size = 48.dp)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(rec.effectiveName, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        rec.displayName?.takeIf { it.isNotBlank() && it != rec.effectiveName }?.let {
                            Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                        Text(
                            text = when {
                                rec.blocked -> str(R.string.contacts_blocked)
                                rec.dmsg?.verifiedAt != null -> str(R.string.contacts_verified)
                                rec.dmsg != null -> str(R.string.contacts_unverified)
                                else -> str(R.string.contacts_external)
                            },
                            style = MaterialTheme.typography.labelMedium,
                            color = if (rec.blocked) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
                        )
                    }
                }
                if (rec.dmsg != null) {
                    FlowRow(
                        modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Button(onClick = {
                            val draft = LetterDraft(recipient = rec.dmsg.accountId)
                            client.letters.update(draft)
                            client.navigation.open("messages")
                            client.navigation.push(Route("inbox", id = draft.id, field = "draft"))
                        }) {
                            Icon(Icons.Outlined.Edit, null)
                            Spacer(Modifier.width(8.dp))
                            Text(str(R.string.text_write_a_letter_1a8f9c9))
                        }
                        if (rec.dmsg.verifiedAt == null) {
                            OutlinedButton(onClick = { client.contacts.markVerified(entry.id) }) {
                                Text(str(R.string.contacts_mark_verified))
                            }
                        }
                    }
                }
            }

            rec.dmsg?.let { dmsg ->
                Section(title = str(R.string.contacts_dmsg)) {
                    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        LabelValue(str(R.string.text_account_id_e4ff381), dmsg.accountId, code = true)
                        CopyButton(str(R.string.text_copy_account_id_7bcff24), key = dmsg.accountId) {
                            client.clipboard.copy(dmsg.accountId)
                        }
                        dmsg.pinnedHandle?.takeIf { it.isNotBlank() }?.let { handle ->
                            LabelValue(str(R.string.contacts_handle), "@$handle", code = true)
                        }
                        LabelValue(
                            str(R.string.contacts_allow_inbox),
                            str(if (dmsg.inboxAllow) R.string.contacts_on else R.string.contacts_off),
                        )
                        projection?.blockedAccounts?.get(dmsg.accountId)?.let { src ->
                            val labels = buildList {
                                if (src.unifiedContact) add(str(R.string.contacts_title))
                                if (src.legacyPolicy) add(str(R.string.contacts_source_policy))
                                if (src.mobileSafety) add(str(R.string.contacts_source_safety))
                            }
                            if (labels.isNotEmpty()) {
                                Text(
                                    labels.joinToString(" · "),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.error,
                                )
                            }
                        }
                    }
                }
            }

            if (rec.externalEmails.isNotEmpty()) {
                Section(
                    title = str(R.string.contacts_external_email),
                    footer = str(R.string.contacts_dmarc_hint),
                ) {
                    rec.externalEmails.forEachIndexed { idx, email ->
                        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                SelectionContainer(Modifier.weight(1f)) {
                                    Text(email.address, style = MaterialTheme.typography.bodyMedium.code())
                                }
                                CopyButton(str(R.string.text_copy_d6e9651), key = email.address) {
                                    client.clipboard.copy(email.address)
                                }
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(str(R.string.contacts_bypass_screener), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                                Switch(
                                    checked = email.trustScreener,
                                    onCheckedChange = { checked ->
                                        val updated = rec.externalEmails.mapIndexed { i, item ->
                                            if (i == idx) item.copy(trustScreener = checked) else item
                                        }
                                        client.contacts.upsert(
                                            id = entry.id,
                                            parent = entry.revision,
                                            input = ContactInput(
                                                nickname = rec.nickname,
                                                displayName = rec.displayName,
                                                groups = rec.groups,
                                                notes = rec.notes,
                                                dmsg = rec.dmsg,
                                                externalEmails = updated,
                                                fields = rec.fields,
                                                blocked = rec.blocked,
                                            ),
                                        ) {}
                                    },
                                )
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Text(str(R.string.contacts_auto_images), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                                Switch(
                                    checked = email.autoLoadImages,
                                    onCheckedChange = { checked ->
                                        val updated = rec.externalEmails.mapIndexed { i, item ->
                                            if (i == idx) item.copy(autoLoadImages = checked) else item
                                        }
                                        client.contacts.upsert(
                                            id = entry.id,
                                            parent = entry.revision,
                                            input = ContactInput(
                                                nickname = rec.nickname,
                                                displayName = rec.displayName,
                                                groups = rec.groups,
                                                notes = rec.notes,
                                                dmsg = rec.dmsg,
                                                externalEmails = updated,
                                                fields = rec.fields,
                                                blocked = rec.blocked,
                                            ),
                                        ) {}
                                    },
                                )
                            }
                        }
                    }
                }
            }

            if (rec.groups.isNotEmpty()) {
                Section(title = str(R.string.contacts_groups)) {
                    Text(rec.groups.joinToString(", "), Modifier.padding(16.dp), style = MaterialTheme.typography.bodyMedium)
                }
            }

            rec.notes?.takeIf { it.isNotBlank() }?.let { notes ->
                Section(title = str(R.string.contacts_notes)) {
                    SelectionContainer {
                        Text(notes, Modifier.padding(16.dp), style = MaterialTheme.typography.bodyMedium)
                    }
                }
            }

            Section(footer = str(R.string.contacts_block_footer)) {
                ListRow(
                    headline = str(if (rec.blocked) R.string.contacts_unblock_action else R.string.contacts_block_action),
                    icon = if (rec.blocked) Icons.Outlined.CheckCircle else Icons.Outlined.Block,
                    destructive = !rec.blocked,
                    onClick = { confirmingBlock = true },
                )
                ListRow(
                    headline = str(R.string.contacts_delete_action),
                    icon = Icons.Outlined.Delete,
                    destructive = true,
                    onClick = { confirmingDelete = true },
                )
            }
        }
    }

    if (editing && entry != null) {
        ContactEditorDialog(
            entry = entry,
            onDismiss = { editing = false },
            onSave = { input, onError ->
                client.contacts.upsert(entry.id, entry.revision, input, onError = onError) {
                    editing = false
                }
            },
        )
    }

    if (confirmingBlock && entry != null) {
        val blocked = entry.record.blocked
        AlertDialog(
            onDismissRequest = { confirmingBlock = false },
            title = { Text(str(if (blocked) R.string.contacts_unblock_action else R.string.contacts_block_action)) },
            text = { Text(str(if (blocked) R.string.contacts_unblock_confirm else R.string.contacts_block_confirm)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmingBlock = false
                    client.contacts.setBlocked(entry.id, !blocked)
                }) {
                    Text(
                        str(if (blocked) R.string.contacts_unblock_action else R.string.contacts_block_action),
                        color = if (blocked) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.error,
                    )
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmingBlock = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    if (confirmingDelete && entry != null) {
        AlertDialog(
            onDismissRequest = { confirmingDelete = false },
            title = { Text(str(R.string.contacts_delete_action)) },
            confirmButton = {
                TextButton(onClick = {
                    confirmingDelete = false
                    client.contacts.delete(entry.id, entry.revision) {
                        client.navigation.back()
                    }
                }) {
                    Text(str(R.string.contacts_delete_action), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmingDelete = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }

    val warnings = safetyReport?.warnings.orEmpty()
    if (showSafetyDialog && entry != null && warnings.isNotEmpty()) {
        var verifiedChecked by remember(entry.id, warnings) { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { showSafetyDialog = false },
            title = { Text(str(R.string.contacts_security_warning), color = MaterialTheme.colorScheme.error) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    warnings.forEach { warning ->
                        OutlinedCard(border = BorderStroke(1.dp, MaterialTheme.colorScheme.error)) {
                            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                if (warning.kind == "handle_transferred") {
                                    Text(str(R.string.contacts_handle_changed), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.error)
                                    Text(str(R.string.contacts_handle_changed_body), style = MaterialTheme.typography.bodySmall)
                                    warning.expectedAccountId?.let { Text(formatAccountChunks(it), style = MaterialTheme.typography.bodySmall.code()) }
                                    warning.observedAccountId?.let { Text(formatAccountChunks(it), style = MaterialTheme.typography.bodySmall.code(), color = MaterialTheme.colorScheme.error) }
                                } else {
                                    Text(str(R.string.contacts_root_reset), style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.error)
                                    Text(str(R.string.contacts_root_reset_body), style = MaterialTheme.typography.bodySmall)
                                }
                            }
                        }
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = verifiedChecked, onCheckedChange = { verifiedChecked = it })
                        Text(str(R.string.contacts_verified_oob), style = MaterialTheme.typography.bodyMedium)
                    }
                }
            },
            confirmButton = {
                TextButton(
                    enabled = verifiedChecked,
                    onClick = {
                        val transfer = warnings.firstOrNull { it.kind == "handle_transferred" }
                        val reset = warnings.firstOrNull { it.kind == "content_root_reset" }
                        client.contacts.confirmIdentityChange(
                            id = entry.id,
                            newAccountId = transfer?.observedAccountId,
                            newPinnedHandle = transfer?.pinnedHandle,
                            newResetGeneration = reset?.observedResetGeneration,
                        ) { showSafetyDialog = false }
                    },
                ) {
                    Text(str(R.string.contacts_update_pin), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { showSafetyDialog = false }) {
                    Text(str(R.string.text_cancel_998b9c4))
                }
            },
        )
    }
}

@Composable
private fun ContactEditorDialog(
    entry: ContactEntry?,
    onDismiss: () -> Unit,
    onSave: (ContactInput, (String) -> Unit) -> Unit,
) {
    val rec = entry?.record
    var nickname by remember(entry) { mutableStateOf(rec?.nickname.orEmpty()) }
    var displayName by remember(entry) { mutableStateOf(rec?.displayName.orEmpty()) }
    var groupsText by remember(entry) { mutableStateOf(rec?.groups?.joinToString(", ").orEmpty()) }
    var accountId by remember(entry) { mutableStateOf(rec?.dmsg?.accountId.orEmpty()) }
    var pinnedHandle by remember(entry) { mutableStateOf(rec?.dmsg?.pinnedHandle.orEmpty()) }
    var inboxAllow by remember(entry) { mutableStateOf(rec?.dmsg?.inboxAllow ?: true) }
    var externalEmails by remember(entry) { mutableStateOf(rec?.externalEmails.orEmpty()) }
    var newEmail by remember(entry) { mutableStateOf("") }
    var notes by remember(entry) { mutableStateOf(rec?.notes.orEmpty()) }
    var errorCode by remember(entry) { mutableStateOf<String?>(null) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(str(if (entry == null) R.string.contacts_new else R.string.contacts_edit)) },
        text = {
            Column(
                modifier = Modifier.verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                errorCode?.let { Notice(errorText(it), warning = true) }
                OutlinedTextField(
                    value = nickname,
                    onValueChange = { nickname = it },
                    label = { Text(str(R.string.contacts_private_nickname)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = displayName,
                    onValueChange = { displayName = it },
                    label = { Text(str(R.string.contacts_display_name)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = groupsText,
                    onValueChange = { groupsText = it },
                    label = { Text(str(R.string.contacts_groups)) },
                    placeholder = { Text(str(R.string.contacts_groups_placeholder)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = accountId,
                    onValueChange = { accountId = it.trim() },
                    label = { Text(str(R.string.text_account_id_e4ff381)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = pinnedHandle,
                    onValueChange = { pinnedHandle = it.trim().removePrefix("@") },
                    label = { Text(str(R.string.contacts_handle)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (accountId.isNotBlank()) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(str(R.string.contacts_allow_inbox), style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                        Switch(checked = inboxAllow, onCheckedChange = { inboxAllow = it })
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OutlinedTextField(
                        value = newEmail,
                        onValueChange = { newEmail = it },
                        label = { Text(str(R.string.contacts_external_email)) },
                        singleLine = true,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(
                        enabled = newEmail.contains("@"),
                        onClick = {
                            val addr = newEmail.trim().lowercase()
                            if (addr.contains("@") && externalEmails.none { it.address == addr }) {
                                externalEmails = externalEmails + ContactExternalEmail(addr)
                            }
                            newEmail = ""
                        },
                    ) {
                        Text(str(R.string.contacts_add))
                    }
                }
                externalEmails.forEach { email ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(email.address, style = MaterialTheme.typography.bodySmall.code(), modifier = Modifier.weight(1f))
                        TextButton(onClick = { externalEmails = externalEmails.filterNot { it.address == email.address } }) {
                            Text(str(R.string.contacts_delete), color = MaterialTheme.colorScheme.error)
                        }
                    }
                }
                OutlinedTextField(
                    value = notes,
                    onValueChange = { notes = it },
                    label = { Text(str(R.string.contacts_notes)) },
                    minLines = 2,
                    maxLines = 5,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            TextButton(onClick = {
                errorCode = null
                val parsedGroups = groupsText.split(",").map { it.trim() }.filter { it.isNotEmpty() }
                val dmsg = accountId.trim().takeIf { it.isNotEmpty() }?.let { acc ->
                    ContactDmsgLink(
                        accountId = acc,
                        pinnedHandle = pinnedHandle.trim().removePrefix("@").ifEmpty { null },
                        knownResetGeneration = rec?.dmsg?.knownResetGeneration,
                        inboxAllow = inboxAllow,
                        verifiedAt = rec?.dmsg?.verifiedAt,
                    )
                }
                val input = ContactInput(
                    nickname = nickname.trim(),
                    displayName = displayName.trim().ifEmpty { null },
                    groups = parsedGroups,
                    notes = notes.trim().ifEmpty { null },
                    dmsg = dmsg,
                    externalEmails = externalEmails,
                    fields = rec?.fields.orEmpty(),
                    blocked = rec?.blocked ?: false,
                )
                onSave(input) { code -> errorCode = code }
            }) {
                Text(str(R.string.text_save_ec8e6d5))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(str(R.string.text_cancel_998b9c4))
            }
        },
    )
}
