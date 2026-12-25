package net.dmsg.android.ui

import android.icu.text.AlphabeticIndex
import androidx.compose.foundation.clickable
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

private enum class ContactScopeTab(val key: String, val label: Int) {
    ALL("all", R.string.contacts_all),
    DMSG("dmsg", R.string.contacts_dmsg),
    EXTERNAL("external", R.string.contacts_external),
    BLOCKED("blocked", R.string.contacts_blocked),
}

@Composable
fun ContactsScreen(client: ClientController, state: UiState, select: (String) -> Unit, selectedId: String?) {
    val hitsState by client.contacts.hits.state.collectAsStateWithLifecycle()
    val groups by client.contacts.groups.collectAsStateWithLifecycle()
    val projection by client.contacts.projection.collectAsStateWithLifecycle()
    val pendingJobs by client.contacts.pendingJobs.collectAsStateWithLifecycle()
    val projectionFailure by client.contacts.projectionFailure.collectAsStateWithLifecycle()
    var scope by remember { mutableStateOf(ContactScopeTab.entries.first { it.key == client.contacts.lastFilter }) }
    var activeGroup by remember { mutableStateOf(client.contacts.lastGroup) }
    var query by remember { mutableStateOf(client.contacts.lastQuery) }
    val editor by client.contacts.editor.collectAsStateWithLifecycle()
    var vcardOpen by remember { mutableStateOf(false) }
    var menuOpen by remember { mutableStateOf(false) }
    var unblock by remember { mutableStateOf<String?>(null) }
    var newBlockedRule by remember { mutableStateOf("") }
    var searchAll by remember { mutableStateOf(false) }
    val global by client.search.global.state.collectAsStateWithLifecycle()
    LaunchedEffect(query, searchAll) { if (searchAll) client.search.searchAll(query) }
    val listState = key(scope, activeGroup, query) { rememberLazyListState() }

    LaunchedEffect(state.epoch, scope, activeGroup, query) {
        client.contacts.browse(query = query, filterKind = scope.key, group = activeGroup)
    }

    val shortWindow = LocalWindowInfo.current.containerDpSize.height < 480.dp
    val rows = hitsState.valueOrNull().orEmpty()
    val locale = AppLanguage.locale()
    val directory = remember(rows, locale, query, scope) {
        if (query.isNotBlank() || scope == ContactScopeTab.BLOCKED) listOf(null to rows)
        else {
            val index = AlphabeticIndex<Unit>(locale).buildImmutableIndex()
            val collator = java.text.Collator.getInstance(locale)
            rows.groupBy { index.getBucketIndex(it.entry.record.effectiveName) }.toSortedMap().map { (bucket, hits) ->
                index.getBucket(bucket).label to hits.sortedWith { a, b ->
                    collator.compare(a.entry.record.effectiveName, b.entry.record.effectiveName)
                }
            }
        }
    }
    val blockedExternalRules = remember(projection, query) {
        val term = query.trim()
        projection?.blockedExternal.orEmpty().union(projection?.standaloneBlockedExternal.orEmpty())
            .filter { it.contains(term, ignoreCase = true) }.sorted()
    }
    val otherBlockedAccounts = remember(rows, projection, query) {
        val term = query.trim()
        val listedAccounts = rows.mapNotNull { it.entry.record.dmsg?.accountId }.toSet()
        projection?.effectiveBlockedAccounts.orEmpty()
            .filter { it !in listedAccounts && it.contains(term, ignoreCase = true) }
    }

    WorkspaceBrowser(
        title = str(R.string.contacts_title),
        query = query,
        change = { query = it },
        prompt = str(R.string.contacts_search),
        actions = {
            if (shortWindow) IconButton(onClick = { client.contacts.editor.value = ContactEditorDraft(null) }) {
                Icon(Icons.Outlined.PersonAdd, str(R.string.contacts_new))
            }
            Box {
                IconButton(onClick = { menuOpen = true }) { Icon(Icons.Outlined.MoreVert, str(R.string.more)) }
                DropdownMenu(menuOpen, { menuOpen = false }) {
                    DropdownMenuItem(text = { Text(str(R.string.contacts_vcard)) }, leadingIcon = { Icon(Icons.Outlined.ImportExport, null) },
                        onClick = { menuOpen = false; vcardOpen = true })
                    DropdownMenuItem(text = { Text(str(R.string.text_refresh_cba212b)) }, leadingIcon = { Icon(Icons.Outlined.Refresh, null) },
                        onClick = { menuOpen = false; client.contacts.browse(query, scope.key, activeGroup, syncRemote = true) })
                }
            }
        },
    ) { searching ->
        LaunchedEffect(searching) { if (!searching) searchAll = false }
        if (!searching && !shortWindow) {
            ScreenFab {
                val atTop by remember(listState) { derivedStateOf { listState.firstVisibleItemIndex == 0 } }
                ExtendedFloatingActionButton(
                    onClick = { client.contacts.editor.value = ContactEditorDraft(null) },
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
                if (searching) BrowseScopes {
                    BrowseChoice(activeGroup ?: str(if (scope == ContactScopeTab.ALL) R.string.contacts_title else scope.label), !searchAll) { searchAll = false }
                    BrowseChoice(str(R.string.search_scope_all), searchAll) { searchAll = true }
                } else Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    BrowseScopes {
                        ContactScopeTab.entries.forEach { tab ->
                            BrowseChoice(
                                label = str(tab.label),
                                selected = scope == tab,
                            ) {
                                scope = tab
                                activeGroup = null
                            }
                        }
                    }
                    if (groups.isNotEmpty() && scope == ContactScopeTab.ALL) {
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
            if (searching && searchAll) {
                globalSearchResults(client, query, global) { client.search.searchAll(query) }
                return@LazyColumn
            }
            if (pendingJobs > 0) {
                item(key = "projection-pending") {
                    val state = if (projectionFailure == null) R.string.contacts_projection_pending
                        else R.string.text_local_rules_are_saved_online_synchronization_needs_attention_fc85a7d
                    Notice(text = str(state)) {
                        TextButton(onClick = client.contacts::syncProjection) {
                            Text(str(R.string.contacts_retry_sync))
                        }
                    }
                }
            }
            if (scope == ContactScopeTab.BLOCKED && (query.isBlank() || blockedExternalRules.isNotEmpty())) {
                item(key = "external-blocklist") {
                    DetailCard {
                        Text(str(R.string.contacts_blocked_email_rules), style = MaterialTheme.typography.titleSmall)
                        if (query.isBlank()) Column(
                            modifier = Modifier.fillMaxWidth(),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            OutlinedTextField(
                                value = newBlockedRule,
                                keyboardOptions = mailboxKeyboard,
                                onValueChange = { newBlockedRule = it },
                                modifier = Modifier.fillMaxWidth(),
                                singleLine = true,
                                label = { Text(str(R.string.email_domain_label) + " / " + str(R.string.contacts_external_email)) },
                                placeholder = { Text(str(R.string.contacts_block_rule_placeholder)) },
                            )
                            FilledTonalButton(
                                onClick = {
                                    val normalized = newBlockedRule.trim().removePrefix("@").lowercase()
                                    if (normalized.isNotEmpty()) {
                                        client.contacts.blockExternal(normalized, true) { newBlockedRule = "" }
                                    }
                                },
                                enabled = !state.working("contacts:block-external") && (validMailbox(newBlockedRule.trim()) || validMailDomain(newBlockedRule.trim().removePrefix("@"))),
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
                                TextButton(onClick = { unblock = rule }) {
                                    Text(str(R.string.contacts_unblock))
                                }
                            }
                        }
                    }
                }
            }
            if (scope == ContactScopeTab.BLOCKED) {
                items(otherBlockedAccounts,
                    key = { "blocked-account:" + it },
                    contentType = { "blocked-account" }) { account ->
                    ListRow(account, supporting = str(R.string.contacts_blocked), trailing = {
                        TextButton(onClick = { unblock = account }) { Text(str(R.string.contacts_unblock)) }
                    })
                }
            }
            item(key = "feedback") {
                ReadFeedback(hitsState) { client.contacts.browse(query, scope.key, activeGroup) }
            }
            if (rows.isEmpty() && hitsState is ReadState.Empty && (scope != ContactScopeTab.BLOCKED || (blockedExternalRules.isEmpty() && otherBlockedAccounts.isEmpty()))) {
                item(key = "empty") {
                    EmptyState(
                        text = str(if (query.isBlank()) R.string.contacts_empty else R.string.contacts_no_results),
                        detail = str(if (query.isBlank()) R.string.contacts_empty_hint else R.string.contacts_search_empty_hint),
                        glyph = R.drawable.glyph_profile,
                    )
                }
            } else {
                directory.forEach { (label, members) ->
                    if (label != null) item { SectionTitle(label) }
                    items(members, key = { it.entry.id }, contentType = { "contact-row" }) { hit ->
                        val entry = hit.entry
                        val rec = entry.record
                        BrowseRow(
                            title = rec.effectiveName,
                            leading = { Avatar(rec.effectiveName, rec.dmsg?.accountId ?: entry.id) },
                            modifier = Modifier.clickable { select(entry.id) }.semantics { if (selectedId != null) selected = entry.id == selectedId },
                            supporting = {
                                val subtitle = hit.matchValue?.takeIf { query.isNotBlank() && it.isNotBlank() && it != rec.effectiveName } ?: rec.subtitle
                                if (subtitle.isNotEmpty()) Text(subtitle, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            },
                            trailing = {
                                Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                                    if (entry.id == selectedId) Icon(Icons.Outlined.Check, null, tint = MaterialTheme.colorScheme.primary)
                                    if (rec.dmsg?.verifiedAt != null) {
                                        Icon(
                                            Icons.Outlined.Verified,
                                            contentDescription = str(R.string.contacts_verified),
                                            tint = MaterialTheme.colorScheme.primary,
                                        )
                                    }
                                    if (rec.blocked || rec.dmsg?.accountId?.let { projection.blocksAccount(it) } == true) {
                                        Badge(
                                            containerColor = MaterialTheme.colorScheme.error,
                                            contentColor = MaterialTheme.colorScheme.onError,
                                        ) {
                                            Text(str(R.string.contacts_blocked))
                                        }
                                    }
                                }
                            },
                        )
                    }
                }
            }
        }
    }

    unblock?.let { target ->
        AlertDialog(onDismissRequest = { unblock = null }, title = { Text(str(R.string.contacts_unblock)) },
            text = { Text(target) }, confirmButton = { TextButton(onClick = {
                unblock = null
                if (validAccount(target)) client.contacts.unblockAccount(target) else client.contacts.blockExternal(target, false)
            }) { Text(str(R.string.contacts_unblock)) } },
            dismissButton = { TextButton(onClick = { unblock = null }) { Text(str(R.string.text_cancel_998b9c4)) } })
    }

    editor?.takeIf { it.entry == null }?.let { draft ->
        ContactEditorDialog(
            draft, client, onDismiss = { client.contacts.editor.value = null },
            onSave = { input, onError ->
                client.contacts.upsert(null, null, input, onError = onError) { saved ->
                    client.contacts.editor.value = null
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
    val pickers = LocalMailPickers.current
    AlertDialog(onDismissRequest = onDismiss, title = { Text(str(R.string.contacts_vcard_title)) },
        text = { Column(Modifier.verticalScroll(rememberScrollState())) {
            ListRow(str(R.string.contacts_vcard_import), supporting = str(R.string.mail_choose_vcard), icon = Icons.Outlined.FileOpen) {
                onDismiss(); pickers.importCard()
            }
            ListRow(str(R.string.contacts_vcard_export), supporting = str(R.string.mail_vcard_copy), icon = Icons.Outlined.SaveAlt) {
                onDismiss(); pickers.exportCard()
            }
        } }, confirmButton = { TextButton(onClick = onDismiss) { Text(str(R.string.text_close_6cf4a77)) } })
}

@Composable
fun ContactDetailScreen(client: ClientController, state: UiState, contactId: String) {
    val detailState by client.contacts.detail.state.collectAsStateWithLifecycle()
    val projection by client.contacts.projection.collectAsStateWithLifecycle()
    val editor by client.contacts.editor.collectAsStateWithLifecycle()
    var review by remember(contactId) { mutableStateOf<ContactSafetyReport?>(null) }
    var reviewError by remember(contactId) { mutableStateOf<String?>(null) }
    var confirmingBlock by remember(contactId) { mutableStateOf(false) }
    var confirmingDelete by remember(contactId) { mutableStateOf(false) }
    var showSafetyDialog by remember(contactId) { mutableStateOf(false) }

    LaunchedEffect(state.epoch, contactId) {
        client.contacts.loadDetail(contactId)
    }
    val entry = detailState.valueOrNull()?.takeIf { it.id == contactId }
    val revision = entry?.revision
    LaunchedEffect(contactId, revision) {
        showSafetyDialog = false
        review = null
        reviewError = null
        if (entry?.record?.dmsg != null) client.contacts.reviewIdentity(entry, onError = { reviewError = it }) { review = it }
    }
    ScreenBar(str(R.string.contacts_title), actions = {
        if (entry != null) IconButton(onClick = { client.contacts.editor.value = ContactEditorDraft(entry) }) {
            Icon(Icons.Outlined.Edit, str(R.string.contacts_edit))
        }
    })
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
            val blocked = rec.blocked || rec.dmsg?.accountId?.let { projection.blocksAccount(it) } == true
            if (review?.warnings?.isNotEmpty() == true) Notice(str(R.string.contacts_security_warning), warning = true) {
                TextButton(onClick = { showSafetyDialog = true }) { Text(str(R.string.mail_verify_identity)) }
            }
            DetailCard {
                Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Avatar(rec.effectiveName, rec.dmsg?.accountId ?: entry.id, size = 72.dp)
                    Text(rec.effectiveName, Modifier.semantics { heading() }, style = MaterialTheme.typography.headlineSmall,
                        textAlign = androidx.compose.ui.text.style.TextAlign.Center)
                    rec.displayName?.takeIf { it.isNotBlank() && it != rec.effectiveName }?.let {
                        Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    Text(str(when {
                        blocked -> R.string.contacts_blocked
                        rec.dmsg?.verifiedAt != null && review?.warnings.isNullOrEmpty() -> R.string.contacts_verified
                        rec.dmsg != null -> R.string.contacts_unverified
                        else -> R.string.contacts_external
                    }), style = MaterialTheme.typography.labelMedium,
                        color = if (blocked) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally)) {
                        var chooseAddress by remember(entry.id) { mutableStateOf(false) }
                        val dmsgBlocked = blocked || !review?.warnings.isNullOrEmpty()
                        val targets = buildList {
                            rec.dmsg?.let { add(ContactMailTarget(it.mailRecipient, it.accountId) to !dmsgBlocked) }
                            rec.externalEmails.forEach { add(ContactMailTarget(it.address) to (!blocked && !projection.blocksAddress(it.address))) }
                        }
                        if (targets.isNotEmpty()) Box {
                            Button(modifier = Modifier.testTag("contact-quick-compose"), enabled = targets.any { it.second },
                                onClick = {
                                    if (targets.size == 1) client.email.editors.open(targets.single().first.composition())
                                    else chooseAddress = true
                                }) {
                                Icon(Icons.Outlined.MailOutline, null)
                                Spacer(Modifier.width(8.dp))
                                Text(str(R.string.email_compose))
                            }
                            DropdownMenu(chooseAddress, { chooseAddress = false }) {
                                targets.forEach { (target, enabled) ->
                                    DropdownMenuItem(text = {
                                        Text(target.address, style = LocalTextStyle.current.copy(textDirection = TextDirection.Ltr))
                                    }, enabled = enabled,
                                        onClick = { chooseAddress = false; client.email.editors.open(target.composition()) })
                                }
                            }
                        }
                        if (rec.dmsg != null) OutlinedButton(enabled = !blocked, onClick = { showSafetyDialog = true }) {
                            Text(str(R.string.mail_verify_identity))
                        }
                    }
                }
            }

            rec.externalEmails.forEachIndexed { index, email ->
                Section(title = if (index == 0) str(R.string.contacts_external_email) else null,
                    footer = if (index == rec.externalEmails.lastIndex) str(R.string.contacts_dmarc_hint) else null) {
                    ListRow(email.address, icon = Icons.Outlined.MailOutline, supporting = str(R.string.email_compose),
                        enabled = !blocked && !projection.blocksAddress(email.address),
                        trailing = { CopyIconButton(str(R.string.text_copy_d6e9651), key = email.address) { client.clipboard.copy(email.address) } }
                    ) { client.email.editors.open(MailComposition(to = email.address)) }
                    fun update(item: ContactExternalEmail) {
                        val emails = rec.externalEmails.toMutableList().also { it[index] = item }
                        client.contacts.upsert(entry.id, entry.revision, ContactInput(rec.nickname, rec.displayName,
                            rec.groups, rec.notes, rec.dmsg, emails, rec.fields, rec.blocked)) {}
                    }
                    var rulesOpen by remember(entry.id, email.address) { mutableStateOf(false) }
                    ListRow(str(R.string.contacts_source_policy), trailing = {
                        Icon(if (rulesOpen) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, null)
                    }) { rulesOpen = !rulesOpen }
                    if (rulesOpen) {
                        SettingToggle(str(R.string.contacts_bypass_screener), email.trustScreener,
                            { update(email.copy(trustScreener = it)) }, enabled = !state.working("contacts:upsert"))
                        SettingToggle(str(R.string.contacts_auto_images), email.autoLoadImages,
                            { update(email.copy(autoLoadImages = it)) }, enabled = !state.working("contacts:upsert"))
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
                        dmsg.visibleHandle?.let { handle ->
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

            if (rec.groups.isNotEmpty()) {
                Section(title = str(R.string.contacts_groups)) {
                    Text(rec.groups.joinToString(", "), Modifier.padding(16.dp), style = MaterialTheme.typography.bodyMedium)
                }
            }

            if (rec.fields.isNotEmpty()) {
                Section(title = str(R.string.text_details_8b33589)) {
                    rec.fields.forEach { field ->
                        InfoRow(field.label, field.value, selectable = true, onCopy = { client.clipboard.copy(field.value) })
                    }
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
                    headline = str(if (blocked) R.string.contacts_unblock_action else R.string.contacts_block_action),
                    icon = if (blocked) Icons.Outlined.CheckCircle else Icons.Outlined.Block,
                    destructive = !blocked,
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


    editor?.takeIf { it.entry?.id == contactId }?.let { draft ->
        val original = requireNotNull(draft.entry)
        ContactEditorDialog(
            draft, client, onDismiss = { client.contacts.editor.value = null },
            onSave = { input, onError ->
                client.contacts.upsert(original.id, original.revision, input, onError = onError) {
                    client.contacts.editor.value = null
                }
            },
        )
    }

    if (confirmingBlock && entry != null) {
        val blocked = entry.record.blocked || entry.record.dmsg?.accountId?.let { projection.blocksAccount(it) } == true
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
                        val page = client.navigation.state.value.current
                        if (page.page == "contacts" && page.id == entry.id) client.navigation.back()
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

    if (showSafetyDialog && entry != null) {
        fun checkIdentity() {
            review = null; reviewError = null
            client.contacts.reviewIdentity(entry, onError = { reviewError = it }) { review = it }
        }
        LaunchedEffect(entry.id, entry.revision) { checkIdentity() }
        val warnings = review?.warnings.orEmpty()
        var verifiedChecked by remember(entry.id, warnings) { mutableStateOf(false) }
        AlertDialog(
            onDismissRequest = { showSafetyDialog = false },
            title = { Text(str(if (warnings.isEmpty()) R.string.mail_verify_identity else R.string.contacts_security_warning)) },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    entry.record.dmsg?.let { LabelValue(str(R.string.text_account_id_e4ff381), formatAccountChunks(it.accountId), code = true) }
                    if (review == null && reviewError == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                    reviewError?.let { Notice(if (it in setOf("UNAVAILABLE", "NETWORK_UNAVAILABLE")) str(R.string.mail_identity_unavailable) else errorText(it), warning = true) {
                        TextButton(onClick = ::checkIdentity) { Text(str(R.string.text_try_again_672e778)) }
                    } }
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
                    SelectionRow(str(R.string.contacts_verified_oob), verifiedChecked, enabled = review != null && review?.blocked == false) { verifiedChecked = it }
                }
            },
            confirmButton = {
                val report = review
                TextButton(enabled = verifiedChecked && report != null && !report.blocked && !state.working("contacts:verify"), onClick = {
                    if (report != null) client.contacts.acceptReview(entry, report, onError = { review = null; reviewError = it; verifiedChecked = false }) {
                        showSafetyDialog = false
                    }
                }) { Text(str(if (warnings.isEmpty()) R.string.contacts_mark_verified else R.string.contacts_update_pin)) }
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
    draft: ContactEditorDraft,
    client: ClientController,
    onDismiss: () -> Unit,
    onSave: (ContactInput, (String) -> Unit) -> Unit,
) {
    val rec = draft.entry?.record
    val entry = draft.entry
    val editingState by client.state.collectAsStateWithLifecycle()
    val saving = editingState.working("contacts:upsert")
    fun edit(next: ContactEditorDraft) {
        if (!saving) client.contacts.editor.value = next
    }
    var errorCode by remember(entry) { mutableStateOf<String?>(null) }

    var discard by remember { mutableStateOf(false) }
    val pending = draft.pendingEmail.trim().lowercase()
    val emails = if (pending.isEmpty() || draft.emails.any { it.address == pending }) draft.emails
        else draft.emails + ContactExternalEmail(pending)
    val validAddress = pending.isEmpty() || validMailbox(pending)
    val validId = draft.account.isEmpty() || validAccount(draft.account)
    val handleNeedsId = draft.handle.isNotBlank() && draft.account.isBlank()
    val trimmedHandle = draft.handle.trim().trimStart('@')
    val canonicalHandle = trimmedHandle.lowercase()
    val sameIdentity = draft.account == rec?.dmsg?.accountId && canonicalHandle.equals(rec.dmsg.pinnedHandle.orEmpty(), ignoreCase = true)
    val link = draft.account.takeIf(String::isNotBlank)?.let {
        ContactDmsgLink(
            accountId = it,
            pinnedHandle = canonicalHandle.ifEmpty { null },
            displayHandle = trimmedHandle.takeIf { h -> h.isNotEmpty() && h != canonicalHandle },
            knownResetGeneration = if (sameIdentity) rec.dmsg.knownResetGeneration else null,
            inboxAllow = draft.inboxAllow,
            verifiedAt = if (sameIdentity) rec.dmsg.verifiedAt else null,
        )
    }
    val groups = mailAddresses(draft.groups).distinct()
    val dirty = draft.nickname != rec?.nickname.orEmpty() || draft.displayName != rec?.displayName.orEmpty() ||
        groups != rec?.groups.orEmpty() || draft.account != rec?.dmsg?.accountId.orEmpty() ||
        draft.handle != rec?.dmsg?.visibleHandle.orEmpty() || draft.inboxAllow != (rec?.dmsg?.inboxAllow ?: true) ||
        emails != rec?.externalEmails.orEmpty() || draft.notes != rec?.notes.orEmpty()
    val hasIdentity = draft.nickname.isNotBlank() || draft.displayName.isNotBlank() || link != null || emails.isNotEmpty()
    fun close() { if (dirty) discard = true else onDismiss() }
    val formScroll = rememberScrollState()
    LaunchedEffect(errorCode) { if (errorCode != null) formScroll.scrollTo(0) }
    EditorForm(str(if (entry == null) R.string.contacts_new else R.string.contacts_edit), str(R.string.text_save_ec8e6d5),
        validAddress && validId && !handleNeedsId && hasIdentity && dirty, saving, ::close, save = {
            errorCode = null
            onSave(ContactInput(draft.nickname.trim(), draft.displayName.trim().ifEmpty { null }, groups,
                draft.notes.trim().ifEmpty { null }, link, emails, rec?.fields.orEmpty(), rec?.blocked ?: false)) {
                errorCode = it
            }
        }) {
            Column(Modifier.fillMaxWidth().verticalScroll(formScroll).padding(vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp)) {
                errorCode?.let { Notice(errorText(it), warning = true) }
                EditorField(
                    enabled = !saving,
                    value = draft.nickname,
                    onValueChange = { edit(draft.copy(nickname = it)) },
                    label = { Text(str(R.string.contacts_private_nickname)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                EditorField(
                    enabled = !saving,
                    value = draft.displayName,
                    onValueChange = { edit(draft.copy(displayName = it)) },
                    label = { Text(str(R.string.contacts_display_name)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    EditorField(
                        enabled = !saving,
                        value = draft.pendingEmail,
                        keyboardOptions = mailboxKeyboard,
                        isError = !validAddress,
                        supportingText = if (!validAddress) ({ Text(errorText("INVALID_EMAIL")) }) else null,
                        onValueChange = { edit(draft.copy(pendingEmail = it)) },
                        label = { Text(str(R.string.contacts_external_email)) },
                        singleLine = true,
                        modifier = Modifier.weight(1f).testTag("contact-email"),
                    )
                    TextButton(
                        enabled = !saving && pending.isNotEmpty() && validAddress,
                        onClick = {
                            edit(draft.copy(emails = emails, pendingEmail = ""))
                        },
                    ) {
                        Text(str(R.string.contacts_add))
                    }
                }
                draft.emails.forEach { email ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                    ) {
                        Text(email.address, style = MaterialTheme.typography.bodySmall.code(), modifier = Modifier.weight(1f))
                        TextButton(enabled = !saving, onClick = { edit(draft.copy(emails = draft.emails - email)) }) {
                            Text(str(R.string.contacts_delete), color = MaterialTheme.colorScheme.error)
                        }
                    }
                }
                EditorField(
                    enabled = !saving,
                    value = draft.groups,
                    onValueChange = { edit(draft.copy(groups = it)) },
                    label = { Text(str(R.string.contacts_groups)) },
                    placeholder = { Text(str(R.string.contacts_groups_placeholder)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                EditorField(
                    enabled = !saving,
                    value = draft.account,
                    keyboardOptions = identifierKeyboard,
                    isError = !validId || handleNeedsId,
                    supportingText = if (!validId || handleNeedsId) ({ Text(str(R.string.mail_valid_account)) }) else null,
                    onValueChange = { edit(draft.copy(account = it.trim())) },
                    label = { Text(str(R.string.text_account_id_e4ff381)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                EditorField(
                    enabled = !saving,
                    value = draft.handle,
                    keyboardOptions = identifierKeyboard,
                    onValueChange = { edit(draft.copy(handle = it.trim().removePrefix("@"))) },
                    label = { Text(str(R.string.contacts_handle)) },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (draft.account.isNotBlank()) {
                        SettingToggle(str(R.string.contacts_allow_inbox), draft.inboxAllow, { edit(draft.copy(inboxAllow = it)) })
                }
                EditorField(
                    enabled = !saving,
                    value = draft.notes,
                    onValueChange = { edit(draft.copy(notes = it)) },
                    label = { Text(str(R.string.contacts_notes)) },
                    minLines = 2,
                    maxLines = 5,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
    }
    if (discard) AlertDialog(onDismissRequest = { discard = false }, title = { Text(str(R.string.text_keep_your_changes_01fdac5)) },
        confirmButton = { TextButton(onClick = { discard = false }) { Text(str(R.string.text_keep_editing_4d9eb3d)) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text(str(R.string.text_discard_changes_9c7370b)) } })
}
