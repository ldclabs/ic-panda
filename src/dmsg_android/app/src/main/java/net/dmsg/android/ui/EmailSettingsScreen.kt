package net.dmsg.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Label
import androidx.compose.material.icons.automirrored.outlined.Logout
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*
import java.security.SecureRandom

private fun generateRandomAliasName(): String {
    val words = listOf("moss", "fern", "pine", "sage", "reed", "cove", "vale", "mist", "oak", "dew")
    val chars = "abcdefghijklmnopqrstuvwxyz0123456789"
    val rng = SecureRandom()
    val word = words[rng.nextInt(words.size)]
    val suffix = (0 until 4).map { chars[rng.nextInt(chars.length)] }.joinToString("")
    return "$word-$suffix"
}

@Composable
fun EmailSettingsScreen(client: ClientController, state: UiState, openCategories: () -> Unit = {}) {
    val publication by client.email.keyPublication.state.collectAsStateWithLifecycle()
    val settingsState by client.email.settings.state.collectAsStateWithLifecycle()
    val categoryConfigState by client.email.categoryConfig.state.collectAsStateWithLifecycle()
    val guardConfigState by client.email.guardConfig.state.collectAsStateWithLifecycle()
    var showAddDomain by remember { mutableStateOf(false) }
    var resumeDomain by remember { mutableStateOf<ClaimedDomainResponse?>(null) }
    var rotate by remember { mutableStateOf(false) }
    var showAddAlias by remember { mutableStateOf(false) }
    var showOutboundDialog by remember { mutableStateOf(false) }
    var confirmResetGuard by remember { mutableStateOf(false) }
    var unbindDomainTarget by remember { mutableStateOf<String?>(null) }
    var assignDomainTarget by remember { mutableStateOf<String?>(null) }
    var revokePrefixTarget by remember { mutableStateOf<Pair<String, String>?>(null) }
    var leaveDomainTarget by remember { mutableStateOf<String?>(null) }
    var destroyAliasTarget by remember { mutableStateOf<String?>(null) }

    val counts by client.email.counts.collectAsStateWithLifecycle()
    LaunchedEffect(state.epoch) {
        client.email.loadSettings()
        client.email.readKeyPublication()
        client.email.loadCategoryConfig()
        client.email.loadGuardConfig()
        client.email.browse()
    }

    val myAccount = state.session?.account.orEmpty()
    val settings = settingsState.valueOrNull()
    val liveAliases = remember(settings) { settings?.aliases.orEmpty().filter { it.status != "tombstoned" } }
    val domains = settings?.domains.orEmpty()
    val domainBindings = settings?.domainBindings.orEmpty()

    fun memberRows(domain: EmailDomainItem): List<EmailDomainMember> =
        if (domain.members.isNotEmpty()) domain.members
        else domain.senders.map { EmailDomainMember(localPart = it, memberAccount = myAccount, status = "active") }

    fun otherMemberCount(domain: EmailDomainItem): Int =
        memberRows(domain).map { it.memberAccount }.filter { it.isNotEmpty() && it != myAccount }.toSet().size

    fun distinctAccountCount(domain: EmailDomainItem): Int =
        buildSet {
            if (myAccount.isNotEmpty()) add(myAccount)
            memberRows(domain).forEach { if (it.memberAccount.isNotEmpty()) add(it.memberAccount) }
        }.size.coerceAtLeast(1)

    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()).testTag("email-settings"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ReadFeedback(settingsState) { client.email.loadSettings() }

        if (settings != null) {
            if (settings.excessAliases > 0 || settings.excessDomains > 0) {
                Notice(
                    text = str(if (settings.outboundAllowed) R.string.email_downgrade_paid_notice else R.string.email_downgrade_free_notice),
                    warning = true,
                ) {
                    if (settings.outboundAllowed) {
                        TextButton(onClick = { showOutboundDialog = true }) {
                            Text(str(R.string.email_choose_outbound))
                        }
                    }
                }
            }

            Section(title = str(R.string.email_external_policy)) {
                val policies = listOf("external_off" to R.string.email_external_off, "external_screener" to R.string.email_external_screener,
                    "external_open" to R.string.email_external_open)
                policies.forEach { (value, label) ->
                    RadioChoiceRow(str(label), selected = settings.externalPolicy == value, enabled = !state.working("email:settings-update")) {
                        client.email.updateSettings(externalPolicy = value)
                    }
                }
            }
            settings.inboundTls?.let { tls ->
                Section(title = str(R.string.mail_smtp), footer = str(R.string.mail_tls_hint)) {
                    listOf("any" to R.string.mail_tls_any, "tls" to R.string.mail_tls, "pq_tls" to R.string.mail_pq_tls).forEach { (value, label) ->
                        RadioChoiceRow(str(label), selected = tls == value, enabled = !state.working("email:settings-update")) { client.email.updateInboundTls(value) }
                    }
                }
            }

            SectionTitle(str(R.string.email_custom_domains))
            Section(footer = str(R.string.email_custom_domains_hint)) {
                InfoRow(label = str(R.string.email_quota), value = "${domains.size} / ${settings.domainLimit}")
                domains.forEach { domain ->
                    val rows = memberRows(domain)
                    val ownerRows = rows.filter { it.memberAccount == myAccount }
                    val accountCount = distinctAccountCount(domain)
                    val statusLabel = when {
                        domain.reputationSuspended -> str(R.string.email_domain_reputation_paused)
                        domain.status == "active_full" -> str(R.string.text_active_45e5d33)
                        domain.status == "active_inbound_only" -> str(R.string.email_inbound_only)
                        domain.status == "pending_verify" -> str(R.string.email_pending_dns)
                        else -> str(R.string.email_dns_issue)
                    }
                    CodeRow(label = statusLabel, value = domain.domainNorm)
                    SettingToggle(
                        title = str(R.string.email_catch_all),
                        checked = domain.catchAll,
                        enabled = !state.working("email:domain:update:" + domain.domainNorm),
                        change = { next -> client.email.manageDomain("update", domain.domainNorm, catchAll = next) },
                    )
                    if (domain.status != "pending_verify" || rows.isNotEmpty()) {
                        InfoRow(
                            label = str(R.string.email_domain_members_heading),
                            value = str(
                                R.string.email_domain_members_summary,
                                accountCount,
                                settings.domainMemberLimit,
                                rows.size,
                                settings.domainPrefixLimit,
                            ),
                        )
                        if (settings.domainMemberLimit <= 1) {
                            Notice(text = str(R.string.email_domain_member_upgrade_hint))
                        }
                        rows.forEach { row ->
                            val isSelf = row.memberAccount == myAccount
                            val addr = "${row.localPart}@${domain.domainNorm}"
                            val badge = str(
                                if (row.status == "active") R.string.text_active_45e5d33
                                else R.string.email_domain_member_pending,
                            )
                            val who = if (isSelf) str(R.string.email_domain_owner_self) else row.memberAccount
                            CodeRow(
                                label = "$badge · $who",
                                value = addr,
                                onCopy = { client.clipboard.copy(addr) },
                            )
                            if (!isSelf || ownerRows.size > 1) {
                                ListRow(
                                    headline = str(R.string.email_domain_revoke_prefix_row, addr),
                                    icon = Icons.Outlined.RemoveCircleOutline,
                                    destructive = true,
                                    enabled = !state.working("email:domain-member:revoke:" + domain.domainNorm),
                                ) {
                                    revokePrefixTarget = domain.domainNorm to row.localPart
                                }
                            }
                        }
                        ListRow(
                            headline = str(R.string.email_domain_assign_member),
                            icon = Icons.Outlined.PersonAdd,
                            enabled = domain.status != "pending_verify" && settings.domainMemberLimit > 1,
                        ) {
                            assignDomainTarget = domain.domainNorm
                        }
                    }
                    if (domain.canVerifyDns(settings.outboundAllowed)) {
                        ListRow(str(R.string.email_verify_dns), icon = Icons.Outlined.Dns) {
                            val instructions = domain.instructions ?: client.email.claimedDomains[domain.domainNorm]
                            val openWizard = instructions != null &&
                                (domain.status != "active_inbound_only" || instructions.dkim.isNotEmpty())
                            if (openWizard) {
                                resumeDomain = instructions
                                showAddDomain = true
                            } else client.email.manageDomain("verify", domain.domainNorm) { result ->
                                client.noticeText(str(domainStatusLabel(result?.status)))
                                if (
                                    result != null &&
                                    result.status == "active_inbound_only" &&
                                    settings.outboundAllowed &&
                                    result.dkimVerifiedAt == null &&
                                    result.dkim.isNotEmpty()
                                ) {
                                    resumeDomain = result
                                    showAddDomain = true
                                }
                            }
                        }
                    }
                    ListRow(str(R.string.email_unbind_domain), icon = Icons.Outlined.LinkOff, destructive = true) {
                        unbindDomainTarget = domain.domainNorm
                    }
                }
                ListRow(
                    headline = str(R.string.email_add_domain),
                    icon = Icons.Outlined.Add,
                    enabled = domains.size < settings.domainLimit,
                ) {
                    resumeDomain = null; showAddDomain = true
                }
            }

            if (domainBindings.isNotEmpty()) {
                SectionTitle(str(R.string.email_shared_domains_title))
                Section(footer = str(R.string.email_shared_domains_hint)) {
                    domainBindings.forEach { binding ->
                        val pending = binding.prefixes.filter { it.status == "pending_accept" }
                        val active = binding.prefixes.filter { it.status == "active" }
                        val statusLabel = when {
                            binding.reputationSuspended -> str(R.string.email_domain_reputation_paused)
                            binding.domainStatus == "suspended_dns" -> str(R.string.email_dns_issue)
                            binding.outboundEnabled -> str(R.string.text_active_45e5d33)
                            else -> str(R.string.email_inbound_only)
                        }
                        CodeRow(label = statusLabel, value = binding.domainNorm)
                        InfoRow(label = str(R.string.email_shared_domain_owner), value = binding.ownerAccount)
                        if (pending.isNotEmpty()) {
                            val list = pending.joinToString(", ") { "${it.localPart}@${binding.domainNorm}" }
                            Notice(text = str(R.string.email_shared_domain_pending_notice, list)) {
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    TextButton(
                                        enabled = !state.working("email:domain-member:accept:" + binding.domainNorm),
                                        onClick = {
                                            client.email.manageDomainMember("accept", binding.domainNorm) {
                                                client.noticeText(str(R.string.email_shared_domain_accepted))
                                            }
                                        },
                                    ) {
                                        Text(str(R.string.email_shared_domain_accept))
                                    }
                                    TextButton(
                                        enabled = !state.working("email:domain-member:decline:" + binding.domainNorm),
                                        onClick = {
                                            client.email.manageDomainMember("decline", binding.domainNorm) {
                                                client.noticeText(str(R.string.email_shared_domain_declined))
                                            }
                                        },
                                    ) {
                                        Text(str(R.string.email_shared_domain_decline), color = MaterialTheme.colorScheme.error)
                                    }
                                }
                            }
                        }
                        active.forEach { prefix ->
                            val addr = "${prefix.localPart}@${binding.domainNorm}"
                            CodeRow(
                                label = str(R.string.text_active_45e5d33),
                                value = addr,
                                onCopy = { client.clipboard.copy(addr) },
                            )
                        }
                        if (active.isNotEmpty()) {
                            ListRow(
                                headline = str(R.string.email_shared_domain_leave),
                                icon = Icons.AutoMirrored.Outlined.Logout,
                                destructive = true,
                                enabled = !state.working("email:domain-member:leave:" + binding.domainNorm),
                            ) {
                                leaveDomainTarget = binding.domainNorm
                            }
                        }
                    }
                }
            }

            SectionTitle(str(R.string.email_privacy_aliases))
            Section(footer = str(R.string.mail_alias_slots_hint)) {
                InfoRow(label = str(R.string.mail_aliases_kept), value = "${liveAliases.size} / ${settings.aliasLimit}")
                liveAliases.forEach { alias ->
                    val address = "${alias.aliasNorm}@dmsg.net"
                    CodeRow(
                        label = str(if (alias.status == "active") R.string.text_active_45e5d33 else R.string.email_paused),
                        value = address,
                        onCopy = { client.clipboard.copy(address) },
                    )
                    SettingToggle(
                        title = str(if (alias.status == "active") R.string.text_active_45e5d33 else R.string.email_paused),
                        checked = alias.status == "active",
                        enabled = !state.working("email:alias:pause:" + alias.aliasNorm) && !state.working("email:alias:resume:" + alias.aliasNorm),
                        change = { active -> client.email.manageAlias(if (active) "resume" else "pause", alias.aliasNorm) },
                    )
                    ListRow(str(R.string.email_destroy_alias), icon = Icons.Outlined.DeleteForever, destructive = true) {
                        destroyAliasTarget = alias.aliasNorm
                    }
                }
                if (settings.aliasAnnualCap > 0 && settings.aliasAnnualUsed >= settings.aliasAnnualCap) {
                    Notice(str(R.string.mail_alias_year_full))
                }
                ListRow(
                    headline = str(R.string.email_create_alias),
                    icon = Icons.Outlined.Add,
                    enabled = liveAliases.size < settings.aliasLimit && settings.aliasAnnualUsed < settings.aliasAnnualCap,
                ) {
                    showAddAlias = true
                }
            }

        }
        Section(title = str(R.string.mail_key_title), footer = str(R.string.mail_key_auto_hint)) {
            when (val read = publication) {
                is ReadState.Ready -> {
                    val key = read.value
                    InfoRow(label = str(R.string.text_state_91c2d40), value = str(when (key.status) {
                        "published" -> R.string.text_published_e9a862a
                        "missing" -> R.string.mail_key_not_published
                        else -> R.string.text_status_needs_updating_1842722
                    }))
                    key.generation?.let { InfoRow(label = str(R.string.mail_key_generation), value = net.dmsg.android.platform.localizedNumber(it)) }
                    if (key.canPublish) {
                        if (key.status == "published") {
                            ListRow(str(R.string.email_rotate_key), icon = Icons.Outlined.Refresh, enabled = !state.working("email:publish-key")) { rotate = true }
                        } else {
                            ListRow(str(R.string.email_publish_key), icon = Icons.Outlined.Key, enabled = !state.working("email:publish-key")) {
                                client.email.publishKey(false) { client.noticeText(str(R.string.mail_saved)) }
                            }
                        }
                    }
                }
                is ReadState.Failed, is ReadState.Stale -> {
                    InfoRow(label = str(R.string.text_state_91c2d40), value = str(R.string.mail_key_unconfirmed))
                    ListRow(str(R.string.text_retry_563171c), icon = Icons.Outlined.Refresh) { client.email.readKeyPublication() }
                }
                else -> LinearProgressIndicator(Modifier.fillMaxWidth())
            }
        }
        categoryConfigState.valueOrNull()?.let { catConfig ->
            val catReady = !state.working("email:category-config")
            Section(title = str(R.string.email_categories_title), footer = str(R.string.email_categories_hint)) {
                SettingToggle(
                    title = str(R.string.email_categories_enable),
                    checked = catConfig.enabled,
                    change = { enabled -> client.email.updateCategoryConfig(enabled = enabled) },
                    enabled = catReady,
                )
                if (catConfig.enabled) {
                    ListRow(
                        headline = str(R.string.email_categories_manage),
                        supporting = "${catConfig.enabledCategories.size} / ${EmailCategory.entries.size}",
                        icon = Icons.AutoMirrored.Outlined.Label,
                    ) {
                        openCategories()
                    }
                }
            }
        }
        guardConfigState.valueOrNull()?.let { guardConfig ->
            val guardReady = !state.working("email:guard-config")
            Section(title = str(R.string.email_guard_section_title), footer = str(R.string.email_guard_fold_spam_hint)) {
                SettingToggle(
                    title = str(R.string.email_guard_fold_spam),
                    checked = guardConfig.foldSuspectedSpam,
                    change = { fold -> client.email.updateGuardConfig(foldSuspectedSpam = fold) },
                    enabled = guardReady,
                )
                InfoRow(
                    label = str(R.string.email_guard_section_title),
                    value = str(R.string.email_guard_learned_stats, guardConfig.learnedSpam, guardConfig.learnedHam),
                )
                ListRow(
                    headline = str(R.string.email_guard_reset_learned),
                    icon = Icons.Outlined.Restore,
                    destructive = true,
                    enabled = guardReady && (guardConfig.learnedSpam > 0 || guardConfig.learnedHam > 0),
                ) {
                    confirmResetGuard = true
                }
            }
        }
        // A local setting: it works offline, and what waits goes as soon as it is allowed.
        counts.automation?.let { flags ->
            val ready = !state.working("account:mail-automation")
            Section(title = str(R.string.mail_automation), footer = str(R.string.mail_automation_hint)) {
                SettingToggle(str(R.string.auto_send_mail), flags.send, { client.accountWorkspace.automation("send", it) }, enabled = ready)
                SettingToggle(str(R.string.auto_replay_mail), flags.replay, { client.accountWorkspace.automation("replay", it) }, enabled = ready)
            }
        }
    }

    if (confirmResetGuard) ConfirmDialog(
        title = str(R.string.email_guard_reset_confirm_title),
        text = str(R.string.email_guard_reset_confirm_body),
        confirmLabel = str(R.string.email_guard_reset_learned),
        destructive = true,
        onDismiss = { confirmResetGuard = false },
        onConfirm = {
            confirmResetGuard = false
            client.email.updateGuardConfig(resetLearned = true) {
                client.noticeText(str(R.string.email_guard_reset_done))
            }
        },
    )

    if (rotate) ConfirmDialog(
        title = str(R.string.email_rotate_key),
        text = str(R.string.email_key_hint),
        confirmLabel = str(R.string.email_rotate_key),
        onDismiss = { rotate = false },
        onConfirm = { rotate = false; client.email.publishKey(true) { client.noticeText(str(R.string.mail_saved)) } },
    )
    if (showAddDomain) {
        AddDomainWizardDialog(
            client = client,
            initial = resumeDomain,
            onCopy = { client.clipboard.copy(it) },
            onDismiss = { showAddDomain = false },
        )
    }

    if (showAddAlias) {
        CreateAliasDialog(
            client = client,
            onDismiss = { showAddAlias = false },
        )
    }

    if (showOutboundDialog && settings != null) {
        SelectOutboundDialog(
            client = client,
            settings = settings,
            onDismiss = { showOutboundDialog = false },
        )
    }

    assignDomainTarget?.let { domainNorm ->
        AssignDomainMemberDialog(
            client = client,
            domain = domainNorm,
            onDismiss = { assignDomainTarget = null },
        )
    }

    unbindDomainTarget?.let { target ->
        val otherCount = domains.firstOrNull { it.domainNorm == target }?.let { otherMemberCount(it) } ?: 0
        val bodyText = if (otherCount > 0) str(R.string.email_unbind_domain_force_body, otherCount) else str(R.string.email_unbind_domain_body)
        ConfirmDialog(
            title = str(R.string.email_unbind_domain_title),
            text = "$target\n\n$bodyText",
            confirmLabel = str(R.string.email_unbind_domain),
            destructive = true,
            onDismiss = { unbindDomainTarget = null },
            onConfirm = { unbindDomainTarget = null; client.email.unbindDomain(target, force = otherCount > 0) },
        )
    }

    revokePrefixTarget?.let { (domain, localPart) ->
        ConfirmDialog(
            title = str(R.string.email_domain_revoke_title),
            text = "$localPart@$domain\n\n" + str(R.string.email_domain_revoke_body),
            confirmLabel = str(R.string.email_domain_revoke_prefix),
            destructive = true,
            onDismiss = { revokePrefixTarget = null },
            onConfirm = {
                revokePrefixTarget = null
                client.email.manageDomainMember("revoke", domain, prefixes = listOf(localPart)) {
                    client.noticeText(str(R.string.email_domain_member_revoked))
                }
            },
        )
    }

    leaveDomainTarget?.let { target ->
        ConfirmDialog(
            title = str(R.string.email_shared_domain_leave_title),
            text = target + "\n\n" + str(R.string.email_shared_domain_leave_body),
            confirmLabel = str(R.string.email_shared_domain_leave),
            destructive = true,
            onDismiss = { leaveDomainTarget = null },
            onConfirm = {
                leaveDomainTarget = null
                client.email.manageDomainMember("leave", target) {
                    client.noticeText(str(R.string.email_shared_domain_left))
                }
            },
        )
    }

    destroyAliasTarget?.let { target ->
        ConfirmDialog(
            title = str(R.string.email_destroy_alias_title),
            text = target + "@dmsg.net\n\n" + str(R.string.email_destroy_alias_body),
            confirmLabel = str(R.string.email_destroy_alias),
            destructive = true,
            onDismiss = { destroyAliasTarget = null },
            onConfirm = { destroyAliasTarget = null; client.email.manageAlias("destroy", target) },
        )
    }
}

@Composable
private fun AddDomainWizardDialog(
    client: ClientController,
    initial: ClaimedDomainResponse?,
    onCopy: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    var step by remember { mutableIntStateOf(if (initial == null) 1 else 2) }
    var domain by remember { mutableStateOf("") }
    var catchAll by remember { mutableStateOf(true) }
    var sendersText by remember { mutableStateOf("me") }
    var claimed by remember { mutableStateOf(initial) }
    var verified by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(claimed?.domainNorm ?: str(R.string.email_add_domain)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                error?.let { Notice(text = if (it == "DNS_PENDING") str(R.string.email_pending_dns) else errorText(it), warning = true) }
                if (step == 1) {
                    OutlinedTextField(
                        value = domain,
                        keyboardOptions = identifierKeyboard,
                        onValueChange = { domain = it; error = null },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text(str(R.string.email_domain_label)) },
                        placeholder = { Text("yourdomain.com") },
                        singleLine = true,
                    )
                    SettingToggle(str(R.string.email_catch_all), catchAll, { catchAll = it })
                    OutlinedTextField(
                        value = sendersText,
                        onValueChange = { sendersText = it },
                        modifier = Modifier.fillMaxWidth(),
                        label = { Text(str(R.string.email_allowed_senders)) },
                        singleLine = true,
                    )
                } else if (step == 2 && claimed != null) {
                    if (verified == "active_inbound_only") {
                        Notice(text = str(R.string.email_inbound_only), warning = true)
                    }
                    Text(str(R.string.email_dns_instructions), style = MaterialTheme.typography.bodySmall)
                    claimed!!.verifyTxt?.let { txt ->
                        CodeRow(label = "TXT · ${txt.host}", value = txt.value, onCopy = { onCopy(txt.value) })
                    }
                    claimed!!.mx.forEach { (priority, host) ->
                        CodeRow(label = "MX $priority", value = host, onCopy = { onCopy(host) })
                    }
                    claimed!!.dkim.forEachIndexed { index, rec ->
                        CodeRow(label = "DKIM ${index + 1} · CNAME", value = rec.host, onCopy = { onCopy(rec.host) })
                        CodeRow(label = "CNAME · ${rec.host}", value = rec.value, onCopy = { onCopy(rec.value) })
                    }
                } else {
                    Text(str(domainStatusLabel(verified)), color = MaterialTheme.colorScheme.primary)
                }
            }
        },
        confirmButton = {
            if (step == 1) {
                TextButton(
                    enabled = !busy && validMailDomain(domain.trim()),
                    onClick = {
                        busy = true
                        error = null
                        val senders = sendersText.split(',', ';', ' ').map { it.trim() }.filter { it.isNotEmpty() }
                        client.email.manageDomain(
                            action = "claim",
                            domain = domain.trim(),
                            catchAll = catchAll,
                            senders = senders,
                            onError = { busy = false; error = it },
                            onDone = { res ->
                                busy = false
                                claimed = res
                                if (res != null) step = 2 else error = "INTEGRITY_FAILED"
                            },
                        )
                    },
                ) {
                    Text(str(R.string.email_continue_dns))
                }
            } else if (step == 2 && claimed != null) {
                TextButton(
                    enabled = !busy,
                    onClick = {
                        busy = true
                        error = null
                        val hadDkim = claimed!!.dkim.isNotEmpty()
                        client.email.manageDomain(
                            action = "verify",
                            domain = claimed!!.domainNorm,
                            onError = { busy = false; error = it },
                            onDone = { result ->
                                busy = false
                                verified = result?.status
                                val hasNewDkim = result != null && result.dkim.isNotEmpty() && !hadDkim
                                if (result != null && (result.verifyTxt != null || result.mx.isNotEmpty() || result.dkim.isNotEmpty())) {
                                    claimed = result
                                }
                                if (verified == "active_inbound_only" && result?.dkimVerifiedAt == null && hasNewDkim) step = 2
                                else if (verified in setOf("active_full", "active_inbound_only")) step = 3
                                else error = "DNS_PENDING"
                            },
                        )
                    },
                ) {
                    Text(str(R.string.email_verify_dns))
                }
            } else {
                TextButton(onClick = onDismiss) { Text(str(R.string.text_done_9ffd599)) }
            }
        },
        dismissButton = {
            TextButton(enabled = !busy, onClick = onDismiss) { Text(str(R.string.text_close_6cf4a77)) }
        },
    )
}

@Composable
private fun CreateAliasDialog(client: ClientController, onDismiss: () -> Unit) {
    var custom by remember { mutableStateOf(false) }
    var alias by remember { mutableStateOf(generateRandomAliasName()) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(str(R.string.email_create_alias)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                error?.let { Notice(text = if (it == "DNS_PENDING") str(R.string.email_pending_dns) else errorText(it), warning = true) }
                SegmentedChoice(
                    listOf(str(R.string.email_alias_random), str(R.string.email_alias_custom)),
                    if (custom) 1 else 0,
                ) { index ->
                    custom = index == 1
                    if (!custom) alias = generateRandomAliasName()
                }
                OutlinedTextField(
                    value = alias,
                    keyboardOptions = identifierKeyboard,
                    onValueChange = { alias = it; error = null },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = custom && !busy,
                    label = { Text(str(R.string.email_privacy_aliases)) },
                    singleLine = true,
                    suffix = { Text("@dmsg.net") },
                )
                if (!custom) {
                    TextButton(onClick = { alias = generateRandomAliasName() }) {
                        Text(str(R.string.email_regenerate))
                    }
                }
                Notice(text = str(R.string.email_alias_tombstone_warning))
            }
        },
        confirmButton = {
            TextButton(
                enabled = !busy && alias.isNotBlank(),
                onClick = {
                    busy = true
                    error = null
                    client.email.manageAlias(
                        action = "create",
                        alias = alias.trim(),
                        onError = { busy = false; error = it },
                        onDone = {
                            busy = false
                            onDismiss()
                        },
                    )
                },
            ) {
                Text(str(R.string.email_create_alias))
            }
        },
        dismissButton = {
            TextButton(enabled = !busy, onClick = onDismiss) { Text(str(R.string.text_cancel_998b9c4)) }
        },
    )
}

@Composable
private fun SelectOutboundDialog(client: ClientController, settings: EmailSettings, onDismiss: () -> Unit) {
    val state by client.state.collectAsStateWithLifecycle()
    val busy = state.working("email:settings-update")
    val liveAliases = remember(settings) { settings.aliases.filter { it.status != "tombstoned" } }
    var pickedAliases by remember { mutableStateOf(liveAliases.filter { it.outboundEnabled }.map { it.aliasNorm }.toSet()) }
    var pickedDomains by remember { mutableStateOf(settings.domains.filter { it.outboundEnabled }.map { it.domainNorm }.toSet()) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(str(R.string.email_choose_outbound)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (liveAliases.isNotEmpty()) {
                    Text("${str(R.string.email_privacy_aliases)} (${pickedAliases.size}/${settings.aliasLimit})")
                    liveAliases.forEach { a ->
                        SelectionRow(
                            title = "${a.aliasNorm}@dmsg.net",
                            checked = a.aliasNorm in pickedAliases,
                            enabled = !busy && (a.aliasNorm in pickedAliases || pickedAliases.size < settings.aliasLimit),
                            change = { on ->
                                pickedAliases = if (on && pickedAliases.size < settings.aliasLimit) pickedAliases + a.aliasNorm
                                else if (!on) pickedAliases - a.aliasNorm
                                else pickedAliases
                            },
                        )
                    }
                }
                if (settings.domains.isNotEmpty()) {
                    Text("${str(R.string.email_custom_domains)} (${pickedDomains.size}/${settings.domainLimit})")
                    settings.domains.forEach { d ->
                        SelectionRow(
                            title = d.domainNorm,
                            checked = d.domainNorm in pickedDomains,
                            enabled = !busy && (d.domainNorm in pickedDomains || pickedDomains.size < settings.domainLimit),
                            change = { on ->
                                pickedDomains = if (on && pickedDomains.size < settings.domainLimit) pickedDomains + d.domainNorm
                                else if (!on) pickedDomains - d.domainNorm
                                else pickedDomains
                            },
                        )
                    }
                }
            }
        },
        confirmButton = {
            TextButton(enabled = !busy && pickedAliases.size <= settings.aliasLimit && pickedDomains.size <= settings.domainLimit, onClick = {
                client.email.updateSettings(
                    outboundAliases = pickedAliases.sorted(),
                    outboundDomains = pickedDomains.sorted(),
                ) { onDismiss() }
            }) {
                Text(str(R.string.text_save_ec8e6d5))
            }
        },
        dismissButton = {
            TextButton(enabled = !busy, onClick = onDismiss) { Text(str(R.string.text_cancel_998b9c4)) }
        },
    )
}

private fun domainStatusLabel(status: String?): Int = when (status) {
    "active_full" -> R.string.email_domain_verified
    "active_inbound_only" -> R.string.email_inbound_only
    "pending_verify" -> R.string.email_pending_dns
    else -> R.string.email_dns_issue
}

@Composable
private fun AssignDomainMemberDialog(
    client: ClientController,
    domain: String,
    onDismiss: () -> Unit,
) {
    var memberAccount by remember { mutableStateOf("") }
    var prefixesText by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(str(R.string.email_domain_assign_title)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("@$domain", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                error?.let { Notice(text = errorText(it), warning = true) }
                OutlinedTextField(
                    value = memberAccount,
                    keyboardOptions = identifierKeyboard,
                    onValueChange = { memberAccount = it; error = null },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !busy,
                    label = { Text(str(R.string.email_domain_member_account_label)) },
                    placeholder = { Text(str(R.string.email_domain_member_account_placeholder)) },
                    singleLine = true,
                )
                OutlinedTextField(
                    value = prefixesText,
                    keyboardOptions = identifierKeyboard,
                    onValueChange = { prefixesText = it; error = null },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !busy,
                    label = { Text(str(R.string.email_domain_member_prefixes_label)) },
                    placeholder = { Text("alice, sales") },
                    singleLine = true,
                )
                Text(str(R.string.email_domain_assign_pending_hint), style = MaterialTheme.typography.bodySmall)
            }
        },
        confirmButton = {
            TextButton(
                enabled = !busy && memberAccount.isNotBlank() && prefixesText.isNotBlank(),
                onClick = {
                    val prefixes = prefixesText
                        .split(',', ';', ' ')
                        .map { it.trim().lowercase() }
                        .filter { it.isNotEmpty() }
                    if (prefixes.isEmpty()) return@TextButton
                    busy = true
                    error = null
                    client.email.manageDomainMember(
                        action = "assign",
                        domain = domain,
                        memberAccount = memberAccount.trim(),
                        prefixes = prefixes,
                        onError = { busy = false; error = it },
                        onDone = {
                            busy = false
                            client.noticeText(str(R.string.email_domain_member_assigned))
                            onDismiss()
                        },
                    )
                },
            ) {
                Text(str(R.string.email_domain_assign_member))
            }
        },
        dismissButton = {
            TextButton(enabled = !busy, onClick = onDismiss) { Text(str(R.string.text_cancel_998b9c4)) }
        },
    )
}

@Composable
fun EmailCategoriesSettingsScreen(client: ClientController, state: UiState) {
    val configState by client.email.categoryConfig.state.collectAsStateWithLifecycle()
    val busy = state.working("email:category-config") || state.working("email:category-rules")
    LaunchedEffect(state.epoch) {
        client.email.loadCategoryConfig()
    }
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(pagePadding())
            .testTag("email-categories-settings"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ReadFeedback(configState) { client.email.loadCategoryConfig() }
        val config = configState.valueOrNull()
        if (config != null) {
            Section(title = str(R.string.email_categories_title), footer = str(R.string.email_categories_hint)) {
                SelectionRow(
                    title = str(R.string.email_category_primary),
                    checked = true,
                    enabled = false,
                    subtitle = str(R.string.email_category_primary_hint),
                ) {}
                EmailCategory.OPTIONAL.forEach { cat ->
                    val enabled = cat in config.enabledCategories
                    SelectionRow(
                        title = str(emailCategoryLabelRes(cat)),
                        checked = enabled,
                        enabled = !busy,
                        subtitle = str(emailCategoryHintRes(cat)),
                    ) { checked ->
                        val next = config.enabledCategories.toMutableSet()
                        next.add(EmailCategory.PRIMARY)
                        if (checked) next.add(cat) else next.remove(cat)
                        val ordered = EmailCategory.entries.filter { it in next }.map { it.key }
                        client.email.updateCategoryConfig(enabledCategories = ordered)
                    }
                }
            }
            Section(title = str(R.string.email_category_rules_title)) {
                if (config.rules.isEmpty()) {
                    InfoRow(label = str(R.string.email_category_rules_empty), value = "")
                } else {
                    config.rules.forEach { rule ->
                        ListRow(
                            headline = rule.sender,
                            supporting = str(emailCategoryLabelRes(rule.category)),
                            icon = Icons.Outlined.DeleteOutline,
                            destructive = true,
                            enabled = !busy,
                        ) {
                            client.email.removeCategoryRule(rule.sender) {
                                client.noticeText(str(R.string.email_category_rule_removed))
                            }
                        }
                    }
                }
            }
        }
    }
}
