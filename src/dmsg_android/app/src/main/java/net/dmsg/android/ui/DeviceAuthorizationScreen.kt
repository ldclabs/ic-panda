package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import net.dmsg.android.platform.localizedNumber
import net.dmsg.android.platform.str
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import net.dmsg.android.core.*
import net.dmsg.android.platform.SidecarCrypto

@Composable fun JoinAccountScreen(client: ClientController) {
    val state by client.state.collectAsStateWithLifecycle()
    var account by remember { mutableStateOf("") }
    var token by remember { mutableStateOf<String?>(null) }
    var submitted by remember { mutableStateOf<String?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).imePadding().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        failure?.let { Notice(errorText(it), true) }
            ?: Notice(str(R.string.text_ask_an_authorized_administrator_to_approve_this_login_identity_ap_76d01ae))
        DetailCard {
            Text(str(R.string.text_join_an_existing_account_cc7175b), style = MaterialTheme.typography.titleLarge)
            OutlinedTextField(account, { account = it.trim(); token = null; submitted = null; failure = null }, Modifier.fillMaxWidth(), singleLine = true, label = { Text(str(R.string.text_account_id_43f0a66)) })
            Button(
                onClick = {
                    val requested = account
                    client.perform({ core -> (core.createBindingRequest(requested).decode() as? JsonPrimitive)?.takeIf { it.isString }?.content ?: error("INTEGRITY_FAILED") }, key = "access:binding", onError = { failure = it }) {
                        if (account == requested) { token = it; submitted = requested; failure = null }
                    }
                },
                enabled = validAccount(account) && !state.working("access:binding"),
                modifier = Modifier.fillMaxWidth(),
            ) { Text(str(R.string.text_create_binding_request_598bc7a)) }
        }
        token?.let { request ->
            QrCode(request, str(R.string.text_binding_request_8d16877))
            DetailCard {
                state.session?.principal?.let { LabelValue(str(R.string.join_identity), it, code = true) }
                SelectionContainer { Text(request, style = MaterialTheme.typography.bodySmall.code(), maxLines = 5) }
                CopyButton(str(R.string.text_copy_request_b707c92), outlined = true, key = request) { client.clipboard.copy(request) }
                Button(
                    onClick = { submitted?.let { target -> client.perform({ it.acceptBinding(target) }, transition = true, onError = { failure = it }) { client.showAccess(AccessPage.WELCOME) } } },
                    enabled = !state.busy,
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(str(R.string.text_continue_after_approval_0bcc500)) }
            }
        }
    }
}

@Composable fun DevicePairingScreen(client: ClientController) {
    val state by client.state.collectAsStateWithLifecycle()
    var activeJoin by remember { mutableStateOf<JsonObject?>(null) }
    var replaceTarget by remember { mutableStateOf("") }
    var failure by remember { mutableStateOf<String?>(null) }
    var needsLogin by remember { mutableStateOf(false) }
    var readyToUnlock by remember { mutableStateOf(false) }
    var polling by rememberSaveable(state.session?.deviceId) { mutableStateOf(true) }
    val preparing = state.session?.state == "root_required"

    fun request(replaces: String = replaceTarget) {
        val replacesArg = replaces.trim().ifEmpty { null }
        if (activeJoin?.text("replaces") != replacesArg) activeJoin = null
        client.perform({ core ->
            core.activeJoinRequest(state.session?.account, replacesArg).decode().objectValue()
        }, key = "access:pair-request", onError = { failure = it }) { value ->
            activeJoin = value
            failure = null
        }
    }
    fun unlockNow() {
        if (state.busy || state.concealed) return
        client.perform({ it.refreshAccount() }, transition = true, userInitiated = true, onError = { code ->
            failure = code
            needsLogin = code in setOf("AUTH_REQUIRED", "LOGIN_EXPIRED")
        }) { failure = null }
    }
    fun pollProgress() {
        if (state.busy || state.concealed || needsLogin || readyToUnlock || !polling || client.qr.state.value is QrRequest) return
        if (client.isWorking("access:pair-request") || state.session?.state !in setOf("pairing_required", "root_required")) return
        client.perform({ it.pollJoinProgress(state.session?.account).decode().objectValue() },
            key = "access:pair-poll", quiet = true, userInitiated = false, onError = { code ->
                if (code in setOf("AUTH_REQUIRED", "LOGIN_EXPIRED")) {
                    failure = code; needsLogin = true; polling = false
                }
            }) { progress ->
            if (progress.text("stage") == "ready_to_unlock") {
                readyToUnlock = true
                polling = false
                if (progress.flag("auto_unlock")) unlockNow()
            } else if (progress.text("stage") == "waiting_approval" && activeJoin?.expired() == true) {
                request()
            }
        }
    }
    LaunchedEffect(Unit) {
        if (state.session?.state == "pairing_required") request()
        while (true) {
            delay(4000)
            pollProgress()
        }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).imePadding().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        val currentFailure = failure
        val quota = parseDeviceQuota(activeJoin?.objOrNull("quota"))
        when {
            currentFailure != null -> Notice(errorText(currentFailure), true)
            readyToUnlock -> Notice(str(R.string.join_ready_to_unlock))
            preparing -> Notice(str(R.string.pair_preparing_vault))
            quota?.quotaFull == true && replaceTarget.isEmpty() -> Notice(str(R.string.device_quota_full_notice))
            state.session?.state == "pairing_required" -> Notice(str(R.string.text_your_existing_device_makes_the_final_decision_compare_the_complet_0fdf511))
        }
        if (state.session?.state == "pairing_required" && !readyToUnlock) {
            val encoded = activeJoin?.text("token")
            if (encoded != null) {
                QrCode(encoded)
                DetailCard {
                    activeJoin?.text("code")?.let {
                        Text(str(R.string.join_code), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        SelectionContainer { Text(it, style = MaterialTheme.typography.headlineSmall.code().tabular(), color = MaterialTheme.colorScheme.primary) }
                        Text(str(R.string.join_compare_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    LabeledCode(str(R.string.text_device_id_b31993b), state.session?.deviceId.orEmpty())
                    if (quota != null && quota.deviceLimit > 0) {
                        LabelValue(
                            str(R.string.text_devices_bebe058),
                            str(R.string.device_quota_used_format, localizedNumber(quota.deviceCount), localizedNumber(quota.deviceLimit)),
                        )
                    }
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        CopyButton(str(R.string.text_copy_device_request_7bde6dd), key = encoded) { client.clipboard.copy(encoded) }
                        TextButton(onClick = { request() }, enabled = !state.working("access:pair-request")) {
                            Icon(Icons.Outlined.Refresh, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_refresh_request_b86a6e2))
                        }
                    }
                }
                if (quota?.quotaFull == true && quota.replaceableDevices.isNotEmpty()) {
                    Section(title = str(R.string.device_replaces)) {
                        RadioChoiceRow(
                            title = str(R.string.device_replace_none),
                            selected = replaceTarget.isEmpty(),
                            enabled = !state.working("access:pair-request"),
                        ) {
                            replaceTarget = ""
                            request("")
                        }
                        quota.replaceableDevices.forEach { dev ->
                            RadioChoiceRow(
                                title = dev.displayLabel(deviceRoleText(dev.role)),
                                selected = replaceTarget == dev.id,
                                enabled = !state.working("access:pair-request"),
                            ) {
                                replaceTarget = dev.id
                                request(dev.id)
                            }
                        }
                    }
                }
            } else DetailCard {
                if (state.working("access:pair-request")) LinearProgressIndicator(Modifier.fillMaxWidth())
                else OutlinedButton(onClick = { request() }, modifier = Modifier.fillMaxWidth()) { Text(str(R.string.text_show_device_request_8145c2f)) }
            }
            OutlinedButton(onClick = { client.showAccountInvitation(true) }, modifier = Modifier.fillMaxWidth()) {
                Icon(Icons.Outlined.QrCodeScanner, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_scan_invitation_27f0014))
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (needsLogin) Button(onClick = { client.showAccess(AccessPage.WELCOME) }, modifier = Modifier.fillMaxWidth()) {
                Text(str(R.string.text_return_to_sign_in_b22d5c4))
            } else Button(
                onClick = ::unlockNow,
                enabled = !state.busy && !state.working("access:pair-request"),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(str(if (readyToUnlock || !polling || state.session?.state == "locked") R.string.text_unlock_workspace_ec9cb2a else R.string.text_check_authorization_039f8a2))
            }
            OutlinedButton(onClick = { client.showAccess(AccessPage.HANDOVER) }, modifier = Modifier.fillMaxWidth()) {
                Text(str(R.string.text_replace_an_old_device_186797a))
            }
        }
        Section {
            ListRow(str(R.string.text_all_devices_lost_c768f48), glyph = R.drawable.glyph_recovery) { client.showAccess(AccessPage.RECOVERY) }
        }
    }
}

@Composable internal fun DeviceRequestCode(client: ClientController, token: String, device: String?, key: String? = null) {
    val context = LocalContext.current
    QrCode(token)
    DetailCard {
        if (device != null) LabeledCode(str(R.string.text_device_id_b31993b), device, chunked = true)
        if (key != null) LabeledCode(str(R.string.pair_key_fingerprint), key, chunked = true)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            TextButton(onClick = { context.sharePlainText(client, token) }) { Icon(Icons.Outlined.Share, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.pair_share_request)) }
            CopyButton(str(R.string.text_copy_request_b707c92), key = token) { client.clipboard.copy(token) }
        }
    }
}

private fun pairingReceipt(token: String, role: String = "", caps: Set<String> = emptySet(), replaces: String = ""): String =
    "pair:" + SidecarCrypto.sha256Hex("${token.trim()}|$role|${caps.sorted().joinToString(",")}|$replaces".toByteArray())

@Composable fun PairApprovalScreen(client: ClientController, enrollmentOnly: Boolean = false) {
    val state by client.state.collectAsStateWithLifecycle()
    var token by remember { mutableStateOf("") }
    var reviewError by remember { mutableStateOf<String?>(null) }
    var preview by remember { mutableStateOf<JsonObject?>(null) }
    var enrollment by remember { mutableStateOf<JsonObject?>(null) }
    var chosenRole by remember { mutableStateOf("Administrator") }
    var chosenCaps by remember { mutableStateOf(setOf("ContentSign", "VaultUnlock", "RootManage")) }
    var chosenReplaces by remember { mutableStateOf("") }
    var visible by remember { mutableStateOf(true) }
    DisposableEffect(Unit) { visible = true; onDispose { visible = false } }

    fun edit(value: String) {
        token = value; preview = null; enrollment = null; reviewError = null; chosenReplaces = ""
    }

    val flexible = preview?.flag("flexible_role") == true
    val requestKey = remember(token, flexible, chosenRole, chosenCaps, chosenReplaces) {
        pairingReceipt(
            token,
            if (flexible) chosenRole else "",
            if (flexible) chosenCaps else emptySet(),
            if (flexible) chosenReplaces else "",
        )
    }

    fun submitInspected(input: String, inspected: JsonObject, role: String, caps: Set<String>, replaces: String) {
        val isFlexible = inspected.flag("flexible_role")
        val roleArg = if (isFlexible) role else null
        val capsArg = if (isFlexible) grantableDeviceCapabilities.filter { it in caps } else null
        val replacesArg = if (isFlexible) replaces else null
        val key = pairingReceipt(input, roleArg.orEmpty(), capsArg?.toSet().orEmpty(), replacesArg.orEmpty())
        client.approvals.request(
            key,
            active = { visible && token.trim() == input },
            onError = { code -> if (visible && input == token.trim()) reviewError = code },
        ) { core ->
            core.approveDeviceEnrollment(input, roleArg, capsArg, replacesArg)
        }
    }

    fun inspectOrApprove() {
        val input = token.trim()
        if (input.isEmpty()) return
        reviewError = null
        client.perform({ it.inspectPairingRequest(input).decode().objectValue() }, key = "pair:inspect", replace = true,
            quiet = true, onError = { code -> if (visible && input == token.trim()) reviewError = code }) { inspected ->
            if (!visible || input != token.trim()) return@perform
            val isApprovalKey = inspected.required("kind") == "approval_key"
            if (enrollmentOnly && !isApprovalKey) { reviewError = "INVALID_INPUT"; return@perform }
            val nextRole = inspected.text("role") ?: "Administrator"
            val nextCaps = inspected.optionalStrings("capabilities").filter { it in grantableDeviceCapabilities }.toSet()
                .ifEmpty { setOf("ContentSign", "VaultUnlock", "RootManage") }
            val nextReplaces = inspected.text("replaces").orEmpty()
            chosenRole = nextRole
            chosenCaps = nextCaps
            chosenReplaces = nextReplaces
            preview = inspected
            val needsOptions = inspected.flag("flexible_role") || inspected.required("route") == "quota_full"
            if (!needsOptions && inspected.required("route") == "approve") {
                submitInspected(input, inspected, nextRole, nextCaps, nextReplaces)
            }
        }
    }

    val qr by client.qr.state.collectAsStateWithLifecycle()
    LaunchedEffect(qr.result) { client.qr.consume("pair-approval")?.let { edit(it); inspectOrApprove() } }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).imePadding().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        val inspected = preview
        val route = inspected?.text("route")
        val quota = parseDeviceQuota(inspected?.objOrNull("quota"))
        when {
            reviewError != null -> {
                val code = reviewError!!
                Notice(if (code == "EXPIRED" || code == "VERSION_CONFLICT") str(R.string.pair_refresh_request) else errorText(code), true)
            }
            route == "done" -> Notice(str(R.string.text_completed_6ff49bc))
            route == "refresh" -> Notice(str(R.string.pair_refresh_request))
            route == "quota_full" && chosenReplaces.isEmpty() -> Notice(str(R.string.device_quota_full_notice))
        }
        if (route != "handoff") {
            DetailCard {
                Text(str(if (enrollmentOnly) R.string.text_review_an_enrollment_request_65ae501 else R.string.text_authorize_another_device_d67d951), style = MaterialTheme.typography.titleMedium)
                OutlinedTextField(token, ::edit, Modifier.fillMaxWidth(), minLines = 2, maxLines = 5, label = { Text(str(R.string.text_device_request_a29f5e8)) })
                OutlinedButton(onClick = { client.qr.open("pair-approval") }, modifier = Modifier.fillMaxWidth()) {
                    Icon(Icons.Outlined.QrCodeScanner, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_scan_device_request_c50056e))
                }
                if (inspected == null) {
                    Button(onClick = ::inspectOrApprove, enabled = token.isNotBlank() && !state.working("pair:inspect"), modifier = Modifier.fillMaxWidth()) {
                        Text(str(R.string.text_review_request_cb6fb73))
                    }
                }
            }
            ApprovalReceipt(client, requestKey)
        }
        if (inspected != null) {
            if (route != "handoff") {
                DetailCard {
                    inspected.text("code")?.let {
                        Text(str(R.string.join_code), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        SelectionContainer { Text(it, style = MaterialTheme.typography.headlineSmall.code().tabular(), color = MaterialTheme.colorScheme.primary) }
                        Text(str(R.string.join_compare_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    val metaSummary = listOfNotNull(inspected.text("device_label"), inspected.text("device_platform")).joinToString(" · ")
                    if (metaSummary.isNotBlank()) {
                        LabelValue(str(R.string.device_name), metaSummary)
                    }
                    inspected.text("device_id")?.let { LabeledCode(str(R.string.text_device_id_b31993b), it) }
                    inspected.text("principal")?.let { LabelValue(str(R.string.join_identity), it, code = true) }
                }
                if (inspected.flag("flexible_role")) {
                    DeviceRoleAndPermissionsEditor(
                        role = chosenRole,
                        capabilities = chosenCaps,
                        enabled = !state.working("approval:request:$requestKey"),
                        onRoleChange = { nextRole ->
                            chosenRole = nextRole
                            chosenCaps = if (nextRole == "Administrator") setOf("ContentSign", "VaultUnlock", "RootManage")
                            else setOf("ContentSign", "VaultUnlock")
                        },
                        onCapabilitiesChange = { chosenCaps = it },
                    )
                }
                // This device only goes when the request says so: its successor then finishes the handover.
                val replaceable = quota?.replaceableDevices.orEmpty().filter { !it.current || it.id == inspected.text("replaces") }
                if (inspected.flag("flexible_role") && (route == "quota_full" || quota?.quotaFull == true || inspected.text("replaces") != null) && replaceable.isNotEmpty()) {
                    Section(title = str(R.string.device_replaces)) {
                        if (route != "quota_full" && quota?.quotaFull != true) {
                            RadioChoiceRow(
                                title = str(R.string.device_replace_none),
                                selected = chosenReplaces.isEmpty(),
                            ) { chosenReplaces = "" }
                        }
                        replaceable.forEach { dev ->
                            RadioChoiceRow(
                                title = dev.displayLabel(deviceRoleText(dev.role)),
                                selected = chosenReplaces == dev.id,
                            ) { chosenReplaces = dev.id }
                        }
                    }
                }
                if (route == "approve" || route == "quota_full") {
                    val quotaBlocked = route == "quota_full" && chosenReplaces.isEmpty()
                    val capsValid = !inspected.flag("flexible_role") || chosenCaps.isNotEmpty()
                    Button(
                        onClick = { submitInspected(token.trim(), inspected, chosenRole, chosenCaps, chosenReplaces) },
                        enabled = !quotaBlocked && capsValid && !state.working("approval:request:$requestKey"),
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text(str(R.string.device_continue_approval)) }
                }
            } else {
                DetailCard {
                    Text(str(if (enrollment == null) R.string.pair_continue_elsewhere else R.string.pair_enable_approvals), style = MaterialTheme.typography.titleMedium)
                    Text(str(R.string.pair_scan_with_admin), style = MaterialTheme.typography.bodyMedium)
                }
                if (enrollment == null) {
                    DeviceRequestCode(client, token.trim(), inspected.text("device_id"), inspected.text("key_id"))
                    val devices = inspected.strings("approvers")
                    if (devices.isEmpty()) {
                        if (reviewError == null) Notice(str(R.string.pair_no_approver))
                        Section { ListRow(str(R.string.text_account_recovery_04aaf7e), glyph = R.drawable.glyph_recovery) { client.navigation.open("recovery") } }
                    } else DetailCard {
                        devices.forEach { id -> LabeledCode(value = id, chunked = true) }
                    }
                }
                if (enrollment == null && inspected.requiredFlag("can_enroll")) {
                    OutlinedButton(
                        onClick = {
                            val input = token
                            client.perform({ it.approvalKeyRequest(false).decode().objectValue() }, key = "pair:enrollment") {
                                if (visible && token == input) enrollment = it
                            }
                        },
                        enabled = !state.working("pair:enrollment"),
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text(str(R.string.pair_enable_approvals)) }
                }
                enrollment?.let { key ->
                    if (reviewError == null && inspected.required("kind") in setOf("device_pair", "device_enroll")) {
                        Notice(str(R.string.pair_after_registration))
                    }
                    DeviceRequestCode(client, key.required("token"), key.required("device_id"), key.required("key_id"))
                }
                OutlinedButton(onClick = { edit(""); client.qr.open("pair-approval") }, modifier = Modifier.fillMaxWidth()) {
                    Icon(Icons.Outlined.QrCodeScanner, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_scan_device_request_c50056e))
                }
            }
        }
    }
}

@Composable fun MovedWorkspaceScreen(client: ClientController) {
    val state by client.state.collectAsStateWithLifecycle()
    var confirming by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Notice(str(R.string.text_its_device_bound_keys_cannot_be_replaced_automatically_keep_the_c_c11e52c))
        DetailCard {
            Text(str(R.string.text_this_workspace_came_from_another_device_d9830c7), style = MaterialTheme.typography.titleLarge)
            Button(onClick = { confirming = true }, enabled = !state.busy, modifier = Modifier.fillMaxWidth()) {
                Text(str(R.string.text_set_aside_and_start_a_new_device_1e89498))
            }
        }
    }
    if (confirming) ConfirmDialog(
        title = str(R.string.text_keep_this_copy_and_continue_4a04eef),
        text = str(R.string.text_the_copied_workspace_stays_on_this_device_for_later_import_or_rev_2d360d1),
        confirmLabel = str(R.string.text_continue_fd19155),
        onDismiss = { confirming = false },
        onConfirm = { confirming = false; client.perform({ it.setAsideMoved() }, transition = true) { client.showAccess(AccessPage.WELCOME) } },
    )
}
