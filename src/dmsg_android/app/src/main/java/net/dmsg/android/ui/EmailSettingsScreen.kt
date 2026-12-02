package net.dmsg.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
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
fun EmailSettingsScreen(client: ClientController, state: UiState) {
    val settingsState by client.email.settings.state.collectAsStateWithLifecycle()
    val clipboard = LocalClipboardManager.current
    var showAddDomain by remember { mutableStateOf(false) }
    var showAddAlias by remember { mutableStateOf(false) }
    var showOutboundDialog by remember { mutableStateOf(false) }
    var unbindDomainTarget by remember { mutableStateOf<String?>(null) }
    var destroyAliasTarget by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(state.epoch) {
        client.email.loadSettings()
    }

    val settings = settingsState.valueOrNull()
    val liveAliases = remember(settings) { settings?.aliases.orEmpty().filter { it.status != "tombstoned" } }
    val domains = settings?.domains.orEmpty()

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

            SectionTitle(str(R.string.email_custom_domains))
            Section(footer = str(R.string.email_custom_domains_hint)) {
                InfoRow(label = str(R.string.email_quota), value = "${domains.size} / ${settings.domainLimit}")
                domains.forEach { domain ->
                    val statusLabel = when (domain.status) {
                        "active_full" -> str(R.string.text_active_45e5d33)
                        "active_inbound_only" -> str(R.string.email_inbound_only)
                        "pending_verify" -> str(R.string.email_pending_dns)
                        else -> str(R.string.email_dns_issue)
                    }
                    CodeRow(label = statusLabel, value = domain.domainNorm)
                    SettingToggle(
                        title = str(R.string.email_catch_all),
                        checked = domain.catchAll,
                        change = { next -> client.email.manageDomain("update", domain.domainNorm, catchAll = next) },
                    )
                    if (domain.status == "pending_verify" || domain.status == "suspended_dns") {
                        ListRow(str(R.string.email_verify_dns), icon = Icons.Outlined.Dns) {
                            client.email.manageDomain("verify", domain.domainNorm)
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
                    showAddDomain = true
                }
            }

            SectionTitle(str(R.string.email_privacy_aliases))
            Section(footer = str(R.string.email_alias_tombstone_hint)) {
                InfoRow(label = str(R.string.email_active_aliases), value = "${liveAliases.size} / ${settings.aliasLimit}")
                InfoRow(label = str(R.string.email_annual_creations), value = "${settings.aliasAnnualUsed} / ${settings.aliasAnnualCap}")
                liveAliases.forEach { alias ->
                    val address = "${alias.aliasNorm}@dmsg.net"
                    CodeRow(
                        label = str(if (alias.status == "active") R.string.text_active_45e5d33 else R.string.email_paused),
                        value = address,
                        onCopy = { clipboard.setText(AnnotatedString(address)) },
                    )
                    SettingToggle(
                        title = str(if (alias.status == "active") R.string.text_active_45e5d33 else R.string.email_paused),
                        checked = alias.status == "active",
                        change = { active -> client.email.manageAlias(if (active) "resume" else "pause", alias.aliasNorm) },
                    )
                    ListRow(str(R.string.email_destroy_alias), icon = Icons.Outlined.DeleteForever, destructive = true) {
                        destroyAliasTarget = alias.aliasNorm
                    }
                }
                ListRow(
                    headline = str(R.string.email_create_alias),
                    icon = Icons.Outlined.Add,
                    enabled = liveAliases.size < settings.aliasLimit,
                ) {
                    showAddAlias = true
                }
            }

            SectionTitle(str(R.string.email_policy_and_keys))
            Section(footer = str(R.string.email_key_hint)) {
                val policies = listOf("external_off", "external_screener", "external_open")
                val labels = listOf(
                    str(R.string.email_external_off),
                    str(R.string.email_external_screener),
                    str(R.string.email_external_open),
                )
                ListItem(
                    headlineContent = {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(str(R.string.email_external_policy))
                            SegmentedChoice(labels, policies.indexOf(settings.externalPolicy).coerceAtLeast(1)) { index ->
                                client.email.updateSettings(externalPolicy = policies[index])
                            }
                        }
                    },
                )
                ListRow(str(R.string.email_publish_key), icon = Icons.Outlined.Key) {
                    client.email.publishKey(rotate = false)
                }
                ListRow(str(R.string.email_rotate_key), icon = Icons.Outlined.Refresh) {
                    client.email.publishKey(rotate = true)
                }
            }
        }
    }

    if (showAddDomain) {
        AddDomainWizardDialog(
            client = client,
            onCopy = { clipboard.setText(AnnotatedString(it)) },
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

    unbindDomainTarget?.let { target ->
        AlertDialog(
            onDismissRequest = { unbindDomainTarget = null },
            title = { Text(str(R.string.email_unbind_domain_title)) },
            text = { Text(str(R.string.email_unbind_domain_body)) },
            confirmButton = {
                TextButton(onClick = {
                    unbindDomainTarget = null
                    client.email.manageDomain("unbind", target)
                }) {
                    Text(str(R.string.email_unbind_domain), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { unbindDomainTarget = null }) { Text(str(R.string.text_cancel_998b9c4)) }
            },
        )
    }

    destroyAliasTarget?.let { target ->
        AlertDialog(
            onDismissRequest = { destroyAliasTarget = null },
            title = { Text(str(R.string.email_destroy_alias_title)) },
            text = { Text(str(R.string.email_destroy_alias_body)) },
            confirmButton = {
                TextButton(onClick = {
                    destroyAliasTarget = null
                    client.email.manageAlias("destroy", target)
                }) {
                    Text(str(R.string.email_destroy_alias), color = MaterialTheme.colorScheme.error)
                }
            },
            dismissButton = {
                TextButton(onClick = { destroyAliasTarget = null }) { Text(str(R.string.text_cancel_998b9c4)) }
            },
        )
    }
}

@Composable
private fun AddDomainWizardDialog(
    client: ClientController,
    onCopy: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    var step by remember { mutableIntStateOf(1) }
    var domain by remember { mutableStateOf("") }
    var catchAll by remember { mutableStateOf(true) }
    var sendersText by remember { mutableStateOf("me") }
    var claimed by remember { mutableStateOf<ClaimedDomainResponse?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!busy) onDismiss() },
        title = { Text(str(R.string.email_add_domain)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                error?.let { Notice(text = it, warning = true) }
                if (step == 1) {
                    OutlinedTextField(
                        value = domain,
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
                    Text(str(R.string.email_dns_instructions), style = MaterialTheme.typography.bodySmall)
                    claimed!!.verifyTxt?.let { txt ->
                        CodeRow(label = "TXT · ${txt.host}", value = txt.value, onCopy = { onCopy(txt.value) })
                    }
                    CodeRow(label = "MX 10", value = "mx1.dmsg.net", onCopy = { onCopy("mx1.dmsg.net") })
                    CodeRow(label = "MX 20", value = "mx2.dmsg.net", onCopy = { onCopy("mx2.dmsg.net") })
                } else {
                    Text(str(R.string.email_domain_verified), color = MaterialTheme.colorScheme.primary)
                }
            }
        },
        confirmButton = {
            if (step == 1) {
                TextButton(
                    enabled = !busy && domain.isNotBlank(),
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
                                step = 2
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
                        client.email.manageDomain(
                            action = "verify",
                            domain = claimed!!.domainNorm,
                            onError = { busy = false; error = it },
                            onDone = {
                                busy = false
                                step = 3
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
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                error?.let { Notice(text = it, warning = true) }
                SegmentedChoice(
                    listOf(str(R.string.email_alias_random), str(R.string.email_alias_custom)),
                    if (custom) 1 else 0,
                ) { index ->
                    custom = index == 1
                    if (!custom) alias = generateRandomAliasName()
                }
                OutlinedTextField(
                    value = alias,
                    onValueChange = { alias = it; error = null },
                    modifier = Modifier.fillMaxWidth(),
                    enabled = custom && !busy,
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
    val liveAliases = remember(settings) { settings.aliases.filter { it.status != "tombstoned" } }
    var pickedAliases by remember { mutableStateOf(liveAliases.filter { it.outboundEnabled }.map { it.aliasNorm }.toSet()) }
    var pickedDomains by remember { mutableStateOf(settings.domains.filter { it.outboundEnabled }.map { it.domainNorm }.toSet()) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(str(R.string.email_choose_outbound)) },
        text = {
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (liveAliases.isNotEmpty()) {
                    Text("${str(R.string.email_privacy_aliases)} (${pickedAliases.size}/${settings.aliasLimit})")
                    liveAliases.forEach { a ->
                        SelectionRow(
                            title = "${a.aliasNorm}@dmsg.net",
                            checked = a.aliasNorm in pickedAliases,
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
            TextButton(onClick = {
                client.email.updateSettings(
                    outboundAliases = pickedAliases.sorted(),
                    outboundDomains = pickedDomains.sorted(),
                ) { onDismiss() }
            }) {
                Text(str(R.string.text_save_ec8e6d5))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(str(R.string.text_cancel_998b9c4)) }
        },
    )
}
