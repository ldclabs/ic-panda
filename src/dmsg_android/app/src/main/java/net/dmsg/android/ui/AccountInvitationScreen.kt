package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.localizedNumber
import net.dmsg.android.platform.str
import net.dmsg.core.PasskeyOperation

private val transientPollCodes = setOf("UNAVAILABLE", "NETWORK_UNAVAILABLE", "EXECUTION_UNKNOWN", "SYNC_BUSY", "POLICY_STALE")

/** This login cannot join the account the person asked for. */
private val wrongLoginStages = setOf("other_account", "linked_login_required")

/** Nobody can approve this request any more; one approved in time is no longer waiting. */
internal fun JsonObject.expired(): Boolean =
    (unsigned("expires_at") ?: ULong.MAX_VALUE) <= System.currentTimeMillis().toULong()

internal val grantableDeviceCapabilities = listOf(
    "ContentSign",
    "VaultUnlock",
    "RootManage",
    "FormalApprove",
    "WalletApprove",
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun AccountJoinScreen(client: ClientController, openLogin: (String) -> Unit) {
    val context = LocalContext.current
    val state by client.state.collectAsStateWithLifecycle()
    val qr by client.qr.state.collectAsStateWithLifecycle()
    var modeIndex by remember { mutableIntStateOf(0) }
    var token by remember { mutableStateOf("") }
    var view by remember { mutableStateOf<JsonObject?>(null) }
    var targetQuery by remember { mutableStateOf("") }
    var replaceTarget by remember { mutableStateOf("") }
    var activeJoin by remember { mutableStateOf<JsonObject?>(null) }
    var failure by remember { mutableStateOf<String?>(null) }
    var manual by remember { mutableStateOf(false) }
    var paused by remember { mutableStateOf(false) }
    var retryAdvance by remember { mutableStateOf(false) }
    var visible by remember { mutableStateOf(true) }
    val stage = view?.text("stage")
    val activeStage = activeJoin?.text("stage")
    val key = "access:join-invitation"
    val working = state.busy || state.working(key)
    // A login the account already knows needs no @handle or account ID.
    val linked = state.session?.state == "pairing_required"

    fun edit(input: String) { token = input; view = null; failure = null; paused = false; retryAdvance = false }
    fun close() { if (visible && !working) client.showAccountInvitation(false) }
    fun unlockJoinedWorkspace() {
        if (state.busy || client.isWorking(key) || state.concealed) return
        client.perform({ it.refreshAccount() }, transition = true, key = key, quiet = true, onError = { code ->
            if (visible) failure = code
        }) { result ->
            if (visible) {
                failure = null
                if (result.state == "unlocked") client.showAccountInvitation(false)
            }
        }
    }
    fun failed(code: String) {
        failure = code
        val current = view
        if (code == "EXPIRED") {
            view = null
            paused = true
        } else if (code in setOf("AUTH_REQUIRED", "LOGIN_EXPIRED") && current != null) {
            view = JsonObject(current.filterKeys { it == "account" || it == "expires_at" } + ("stage" to JsonPrimitive("sign_in")))
            paused = true
        } else {
            paused = code !in transientPollCodes
        }
    }
    fun check(advance: Boolean = false) {
        val input = token.trim()
        if (input.isEmpty() || state.busy || client.isWorking(key) || state.concealed || client.qr.state.value is QrRequest) return
        retryAdvance = advance
        fun currentInput() = visible && token.trim() == input
        fun onError(code: String) { if (currentInput()) failed(code) }
        val current = view
        val phase = current?.text("stage")
        if (advance && phase in setOf("waiting_device", "waiting_root", "authorized") && state.session?.principal == current?.text("principal")) {
            client.perform({ it.pollJoinProgress(current?.text("account")).decode().objectValue() }, key = key, quiet = true, userInitiated = false, onError = ::onError) { progress ->
                if (!currentInput()) return@perform
                failure = null
                if (progress.text("stage") == "ready_to_unlock") {
                    if (current != null) {
                        view = JsonObject(current + ("stage" to JsonPrimitive("ready_to_unlock")))
                        paused = true
                    }
                    if (progress.flag("auto_unlock")) unlockJoinedWorkspace()
                } else if (progress.text("stage") == "waiting_root" && current != null && phase != "waiting_root") {
                    view = JsonObject(current + ("stage" to JsonPrimitive("waiting_root")))
                } else if (progress.text("stage") == "waiting_approval" && current?.expired() == true) {
                    failed("EXPIRED")
                }
            }
        } else {
            client.perform({ it.accountInvitation(input, if (advance) current?.text("principal") else null, advance && phase == "bind_login").decode().objectValue() },
                key = key, quiet = true, onError = ::onError) { next ->
                if (currentInput()) {
                    failure = null
                    if (next.text("stage") == "authorized" && state.unlocked && state.session?.account == next.text("account")) {
                        client.showAccountInvitation(false)
                    } else if (next.text("stage") == "authorized" && next.flag("single_enroll") && next.flag("needs_presence")) {
                        view = JsonObject(next + ("stage" to JsonPrimitive("ready_to_unlock")))
                        paused = true
                    } else {
                        view = next
                    }
                }
            }
        }
    }
    fun generateActiveQr(replacesOverride: String = replaceTarget) {
        if (state.busy || client.isWorking(key) || state.concealed) return
        val requestedTarget = targetQuery.trim().ifEmpty { null }
        val requestedReplaces = replacesOverride.trim().ifEmpty { null }
        if (activeJoin?.text("replaces") != requestedReplaces) activeJoin = null
        failure = null
        paused = false
        client.perform({ it.activeJoinRequest(requestedTarget, requestedReplaces).decode().objectValue() },
            key = key, quiet = true, onError = { code -> if (visible) failure = code }) { next ->
            if (!visible) return@perform
            activeJoin = next
            failure = null
            if (next.text("stage") == "ready_to_unlock" && next.flag("auto_unlock")) {
                unlockJoinedWorkspace()
            }
        }
    }
    fun pollActiveJoin() {
        val current = activeJoin ?: return
        val account = current.text("account") ?: return
        if (state.busy || client.isWorking(key) || state.concealed) return
        client.perform({ it.pollJoinProgress(account).decode().objectValue() },
            key = key, quiet = true, userInitiated = false, onError = { code ->
                if (visible && code !in transientPollCodes) { failure = code; paused = true }
            }) { progress ->
            if (!visible) return@perform
            if (progress.text("stage") == "ready_to_unlock") {
                activeJoin = JsonObject(current + ("stage" to JsonPrimitive("ready_to_unlock")))
                paused = true
                if (progress.flag("auto_unlock")) unlockJoinedWorkspace()
            } else if (progress.text("stage") == "waiting_root" && activeStage != "waiting_root") {
                activeJoin = JsonObject(current + ("stage" to JsonPrimitive("waiting_root")))
            } else if (progress.text("stage") == "waiting_approval" && current.expired()) {
                generateActiveQr()
            }
        }
    }

    BackHandler { if (working) Unit else if (manual) manual = false else close() }
    DisposableEffect(Unit) { onDispose { visible = false } }
    LaunchedEffect(Unit) {
        client.perform({ it.savedAccountInvitation() }, quiet = true) { saved ->
            if (visible && saved != null && token.isBlank()) { modeIndex = 0; edit(saved); check() }
        }
    }
    LaunchedEffect(qr.result) {
        client.qr.consume("join-account")?.let { modeIndex = 0; edit(it); check() }
    }
    LaunchedEffect(state.session?.principal, state.busy, state.concealed) {
        val signedIn = state.session?.principal
        if (!state.busy && !state.concealed) {
            if (modeIndex == 0 && view != null && view?.text("principal") != signedIn && token.isNotBlank()) {
                paused = false
                check()
            } else if (modeIndex == 1 && signedIn != null && (targetQuery.isNotBlank() || linked) &&
                (activeJoin == null || activeStage in wrongLoginStages && activeJoin?.text("principal") != signedIn)) {
                generateActiveQr()
            }
        }
    }
    LaunchedEffect(modeIndex, stage, activeStage, paused, state.concealed, state.session?.principal) {
        val shouldPoll = if (modeIndex == 1) activeStage in setOf("waiting_approval", "waiting_root")
        else stage in setOf("waiting_login", "waiting_device", "waiting_root", "authorized")
        while (!paused && !state.concealed && shouldPoll) {
            delay(3000)
            if (modeIndex == 1) pollActiveJoin() else check(advance = true)
        }
    }
    if (state.concealed) return
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
        if (manual) {
            Column(Modifier.fillMaxSize()) {
                TopAppBar(
                    title = { Text(str(R.string.text_join_an_existing_account_cc7175b)) },
                    navigationIcon = { IconButton(onClick = { manual = false }) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_back_5db5cac)) } },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                )
                JoinAccountScreen(client)
            }
            LaunchedEffect(state.session?.state) { if (state.session?.state != "no_account") { manual = false; close() } }
            return@Surface
        }
        Column(Modifier.fillMaxSize()) {
            TopAppBar(
                title = { Text(str(R.string.access_existing_account)) },
                navigationIcon = { IconButton(onClick = ::close, enabled = !working) { Icon(Icons.Outlined.Close, str(R.string.text_close_6cf4a77)) } },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
            )
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).imePadding().navigationBarsPadding().padding(pagePadding()),
                verticalArrangement = Arrangement.spacedBy(16.dp)) {
                if (view == null && activeJoin == null) {
                    SegmentedChoice(
                        labels = listOf(str(R.string.text_scan_invitation_27f0014), str(R.string.join_show_phone_qr)),
                        selected = modeIndex,
                        enabled = !working,
                    ) { next ->
                        modeIndex = next
                        failure = null
                        paused = false
                    }
                }
                failure?.let {
                    Notice(if (it == "EXPIRED") str(R.string.text_this_invitation_has_expired_ask_for_a_new_invitation_d58d62e) else errorText(it), true)
                    if (modeIndex == 0 && stage != "ready_to_unlock" && it != "EXPIRED") OutlinedButton(onClick = { paused = false; check(retryAdvance) }, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                        Text(str(R.string.text_retry_563171c))
                    }
                }
                if (modeIndex == 0) {
                    val current = view
                    if (current == null) {
                        DetailCard {
                            Text(str(R.string.join_scan_hint), style = MaterialTheme.typography.bodyMedium)
                            Button(onClick = { client.qr.open("join-account") }, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                                Icon(Icons.Outlined.QrCodeScanner, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_scan_invitation_27f0014))
                            }
                            OutlinedTextField(token, ::edit, Modifier.fillMaxWidth(), label = { Text(str(R.string.text_paste_invitation_0989300)) })
                            OutlinedButton(onClick = { check() }, enabled = token.isNotBlank() && !working, modifier = Modifier.fillMaxWidth()) {
                                Text(str(R.string.text_review_9a1a906))
                            }
                        }
                        if (state.session?.state == "no_account") Section {
                            ListRow(str(R.string.text_create_binding_request_598bc7a), icon = Icons.Outlined.Key) { manual = true }
                        }
                    } else {
                        DetailCard {
                            LabelValue(str(R.string.text_account_id_43f0a66), current.required("account"), code = true)
                            if (stage == "bind_login") current.text("principal")?.let { LabelValue(str(R.string.join_identity), it, code = true) }
                            current.text("code")?.let {
                                Text(str(R.string.join_code), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                SelectionContainer { Text(it, style = MaterialTheme.typography.headlineSmall.code().tabular(), color = MaterialTheme.colorScheme.primary) }
                                Text(str(R.string.join_compare_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            current.text("device_id")?.let { LabeledCode(str(R.string.text_device_id_b31993b), it) }
                        }
                        when (stage) {
                            "sign_in", "other_account", "linked_login_required" -> {
                                if (failure == null) {
                                    if (stage == "other_account") Notice(str(R.string.join_other))
                                    else if (stage == "linked_login_required") Notice(str(R.string.access_linked_login))
                                }
                                if (stage == "other_account") {
                                    current.text("current_account")?.let { Section { CodeRow(str(R.string.text_current_account_59c0362), it) } }
                                }
                                JoinSignInActions(client, state, allowRegister = stage != "linked_login_required", openLogin = openLogin)
                            }
                            "ready_to_unlock" -> {
                                if (failure == null) Notice(str(R.string.join_ready_to_unlock))
                                Button(onClick = ::unlockJoinedWorkspace, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                                    Text(str(R.string.text_unlock_workspace_ec9cb2a))
                                }
                            }
                            "bind_login", "device" -> Button(onClick = { check(true) }, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                                Text(str(if (stage == "bind_login") R.string.join_confirm else R.string.text_send_device_request_c245e0d))
                            }
                            else -> {
                                if (stage == "waiting_device" && !current.flag("single_enroll")) {
                                    Section { ListRow(str(R.string.join_identity), value = str(R.string.text_completed_6ff49bc)) }
                                }
                                if (failure == null) {
                                    Notice(str(if (stage == "waiting_root" || state.session?.state == "root_required") R.string.pair_preparing_vault else if (stage == "waiting_login") R.string.join_wait_login else R.string.join_wait_device))
                                }
                            }
                        }
                        OutlinedButton(onClick = { edit(""); client.qr.open("join-account") }, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                            Icon(Icons.Outlined.QrCodeScanner, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_scan_invitation_27f0014))
                        }
                    }
                } else {
                    DetailCard {
                        OutlinedTextField(
                            value = targetQuery,
                            onValueChange = { targetQuery = it; activeJoin = null; replaceTarget = ""; failure = null },
                            modifier = Modifier.fillMaxWidth(),
                            singleLine = true,
                            enabled = !working,
                            label = { Text(str(R.string.join_target_label)) },
                            supportingText = {
                                Text(str(if (state.session?.state == "logged_out") R.string.join_signin_to_show_qr else R.string.join_target_hint))
                            },
                        )
                        if (state.session?.state == "logged_out") {
                            JoinSignInActions(client, state, allowRegister = true, openLogin = openLogin)
                        } else if (activeJoin == null) {
                            Button(
                                onClick = { generateActiveQr() },
                                enabled = !working && (targetQuery.isNotBlank() || linked),
                                modifier = Modifier.fillMaxWidth(),
                            ) { Text(str(R.string.join_generate_qr)) }
                        }
                    }
                    activeJoin?.let { active ->
                        val quota = parseDeviceQuota(active.objOrNull("quota"))
                        when (activeStage) {
                            in wrongLoginStages -> {
                                if (failure == null) Notice(str(if (activeStage == "other_account") R.string.join_other else R.string.access_linked_login))
                                JoinSignInActions(client, state, allowRegister = activeStage == "other_account", openLogin = openLogin)
                            }
                            "ready_to_unlock" -> {
                                if (failure == null) Notice(str(R.string.join_ready_to_unlock))
                                Button(onClick = ::unlockJoinedWorkspace, enabled = !working, modifier = Modifier.fillMaxWidth()) {
                                    Text(str(R.string.text_unlock_workspace_ec9cb2a))
                                }
                            }
                            else -> {
                                if (failure == null && quota?.quotaFull == true && replaceTarget.isEmpty()) {
                                    Notice(str(R.string.device_quota_full_notice))
                                }
                                DetailCard {
                                    active.text("handle")?.takeIf { it.isNotBlank() }?.let {
                                        LabelValue(str(R.string.text_name_dd4dc4c), "@$it")
                                    }
                                    active.text("account")?.let { LabelValue(str(R.string.text_account_id_43f0a66), it, code = true) }
                                    active.text("code")?.let {
                                        Text(str(R.string.join_code), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                        SelectionContainer { Text(it, style = MaterialTheme.typography.headlineSmall.code().tabular(), color = MaterialTheme.colorScheme.primary) }
                                        Text(str(R.string.join_compare_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                    if (quota != null && quota.deviceLimit > 0) {
                                        LabelValue(
                                            str(R.string.text_devices_bebe058),
                                            str(R.string.device_quota_used_format, localizedNumber(quota.deviceCount), localizedNumber(quota.deviceLimit)),
                                        )
                                    }
                                }
                                if (quota?.quotaFull == true && quota.replaceableDevices.isNotEmpty()) {
                                    Section(title = str(R.string.device_replaces)) {
                                        RadioChoiceRow(
                                            title = str(R.string.device_replace_none),
                                            selected = replaceTarget.isEmpty(),
                                            enabled = !working,
                                        ) {
                                            replaceTarget = ""
                                            generateActiveQr("")
                                        }
                                        quota.replaceableDevices.forEach { dev ->
                                            RadioChoiceRow(
                                                title = dev.displayLabel(deviceRoleText(dev.role)),
                                                selected = replaceTarget == dev.id,
                                                enabled = !working,
                                            ) {
                                                replaceTarget = dev.id
                                                generateActiveQr(dev.id)
                                            }
                                        }
                                    }
                                }
                                active.text("token")?.let { activeToken ->
                                    QrCode(activeToken, str(R.string.access_existing_account))
                                    DetailCard {
                                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            TextButton(onClick = { context.sharePlainText(client, activeToken) }) {
                                                Icon(Icons.Outlined.Share, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.pair_share_request))
                                            }
                                            CopyButton(str(R.string.text_copy_request_b707c92), key = activeToken) { client.clipboard.copy(activeToken) }
                                            TextButton(onClick = { generateActiveQr() }, enabled = !working) {
                                                Icon(Icons.Outlined.Refresh, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_refresh_cba212b))
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if (state.working(key)) LinearProgressIndicator(Modifier.fillMaxWidth())
            }
        }
    }
}

@Composable private fun JoinSignInActions(
    client: ClientController,
    state: UiState,
    allowRegister: Boolean,
    openLogin: (String) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        if (state.session?.passkeyAvailable == true) {
            Button(onClick = { client.passkey() }, enabled = !state.busy, modifier = Modifier.fillMaxWidth()) {
                Text(str(R.string.access_existing_passkey))
            }
            if (allowRegister) OutlinedButton(onClick = { client.passkey(PasskeyOperation.REGISTER) }, enabled = !state.busy, modifier = Modifier.fillMaxWidth()) {
                Text(str(R.string.text_create_passkey_fb912be))
            }
        }
        OutlinedButton(onClick = { client.login(open = openLogin) }, enabled = !state.busy, modifier = Modifier.fillMaxWidth()) {
            Text(str(R.string.text_sign_in_with_internet_identity_4d3941e))
        }
    }
}

@Composable internal fun AccountInviteHostScreen(client: ClientController) {
    val state by client.state.collectAsStateWithLifecycle()
    var invite by remember { mutableStateOf<JsonObject?>(null) }
    var candidate by remember { mutableStateOf<JsonObject?>(null) }
    var receipt by remember { mutableStateOf<String?>(null) }
    var chosenReplaces by remember { mutableStateOf("") }
    var chosenRole by remember { mutableStateOf("Administrator") }
    var chosenCaps by remember { mutableStateOf(setOf("ContentSign", "VaultUnlock", "RootManage")) }
    var loginDone by remember { mutableStateOf(false) }
    var finished by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var pollWarning by remember { mutableStateOf<String?>(null) }
    var turn by remember { mutableIntStateOf(0) }
    var alive by remember { mutableStateOf(true) }
    val key = "devices:account-invite"
    val submitting = state.working(key) && (candidate != null || invite == null)

    BackHandler(enabled = submitting) {}

    fun cancelOnRelay(id: String?) {
        id?.let { client.perform({ core -> core.cancelAccountInvitation(it) }, quiet = true) }
    }
    fun pollError(id: String, code: String) {
        if (code in transientPollCodes) {
            pollWarning = code
        } else {
            pollWarning = null
            receipt = null
            candidate = null
            error = code
            cancelOnRelay(id)
        }
    }
    DisposableEffect(Unit) {
        alive = true
        onDispose {
            alive = false
            cancelOnRelay(invite?.text("id"))
        }
    }
    LaunchedEffect(turn) {
        val replacesArg = chosenReplaces.ifEmpty { null }
        invite = null; candidate = null; receipt = null; finished = false; loginDone = false; error = null; pollWarning = null
        client.perform({ it.startDeviceInvitation(replacesArg).decode().objectValue() },
            key = key, onError = { error = it }) { value ->
            if (alive) invite = value
            else cancelOnRelay(value.text("id"))
        }
    }
    LaunchedEffect(invite, finished, error, state.concealed) {
        val id = invite?.text("id") ?: return@LaunchedEffect
        while (!finished && error == null && !state.concealed) {
            delay(2000)
            if (client.isWorking(key)) continue
            val pending = receipt
            if (pending != null) {
                client.perform({ it.approval(pending).decode().objectValue().required("state") }, key = key, quiet = true, onError = { pollError(id, it) }) { result ->
                    pollWarning = null
                    if (result == "done") {
                        if (candidate?.text("kind") == "login_binding") loginDone = true
                        else { finished = true; cancelOnRelay(id) }
                        receipt = null; candidate = null
                    } else if (result in setOf("failed", "rejected", "expired", "cancelled")) {
                        receipt = null; candidate = null; error = "PAIR_REFRESH"
                        cancelOnRelay(id)
                    }
                }
            } else if (candidate == null) {
                client.perform({ it.accountInvitationStatus(id).decode().objectValue()["candidate"] as? JsonObject },
                    key = key, quiet = true, onError = { pollError(id, it) }) { next ->
                    pollWarning = null
                    if (next != null && (!loginDone || next.text("kind") != "login_binding")) {
                        chosenRole = next.text("role") ?: "Administrator"
                        val initialCaps = next.optionalStrings("capabilities").filter { it in grantableDeviceCapabilities }.toSet()
                        chosenCaps = initialCaps.ifEmpty { setOf("ContentSign", "VaultUnlock", "RootManage") }
                        candidate = next
                    }
                }
            }
        }
    }
    if (state.concealed) return
    val pending = receipt
    if (pending != null) {
        ApprovalsScreen(client, state, pending) {}
        return
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        val shown = candidate
        when {
            error != null -> {
                Notice(if (error in setOf("PAIR_REFRESH", "EXPIRED", "VERSION_CONFLICT")) str(R.string.pair_refresh_request) else errorText(error!!), true)
                Button(onClick = { turn++ }, modifier = Modifier.fillMaxWidth()) { Text(str(R.string.text_retry_563171c)) }
            }
            invite?.text("route") == "quota_full" -> {
                val quota = parseDeviceQuota(invite?.objOrNull("quota"))
                Notice(str(R.string.device_quota_full_notice))
                val replaceable = quota?.replaceableDevices.orEmpty()
                if (replaceable.isNotEmpty()) {
                    Section(title = str(R.string.device_replaces)) {
                        replaceable.forEach { dev ->
                            RadioChoiceRow(
                                title = dev.displayLabel(deviceRoleText(dev.role)),
                                selected = chosenReplaces == dev.id,
                                enabled = !state.working(key),
                            ) { chosenReplaces = dev.id }
                        }
                    }
                    Button(
                        onClick = { turn++ },
                        enabled = chosenReplaces.isNotEmpty() && !state.working(key),
                        modifier = Modifier.fillMaxWidth(),
                    ) { Text(str(R.string.text_continue_fd19155)) }
                }
            }
            invite?.text("route") == "handoff" -> {
                val admins = invite?.strings("approvers").orEmpty()
                Notice(str(if (admins.isEmpty()) R.string.pair_no_approver else R.string.pair_continue_elsewhere))
                if (admins.isNotEmpty()) DetailCard {
                    admins.forEach { SelectionContainer { Text(it, style = MaterialTheme.typography.bodySmall.code()) } }
                }
            }
            finished -> EmptyState(str(R.string.text_completed_6ff49bc), icon = Icons.Outlined.CheckCircleOutline)
            shown != null -> {
                pollWarning?.let { Notice(errorText(it), true) }
                DetailCard {
                    shown.text("code")?.let {
                        Text(str(R.string.join_code), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        SelectionContainer { Text(it, style = MaterialTheme.typography.headlineSmall.code().tabular(), color = MaterialTheme.colorScheme.primary) }
                        Text(str(R.string.join_compare_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    val metaSummary = listOfNotNull(shown.text("device_label"), shown.text("device_platform")).joinToString(" · ")
                    if (metaSummary.isNotBlank()) {
                        LabelValue(str(R.string.device_name), metaSummary)
                    }
                    shown.text("device_id")?.let { LabeledCode(str(R.string.text_device_id_b31993b), it) }
                    shown.text("principal")?.let { LabelValue(str(R.string.join_identity), it, code = true) }
                    if (!shown.flag("flexible_role")) {
                        shown.text("role")?.let { LabelValue(str(R.string.text_role_b9e0249), deviceRoleText(it)) }
                        if (shown.containsKey("capabilities")) {
                            LabelValue(str(R.string.text_permissions_be9338a), shown.optionalStrings("capabilities").joinToString(", ", transform = ::deviceCapabilityText))
                        }
                    }
                }
                if (shown.flag("flexible_role")) {
                    DeviceRoleAndPermissionsEditor(
                        role = chosenRole,
                        capabilities = chosenCaps,
                        enabled = !state.working(key),
                        onRoleChange = { nextRole ->
                            chosenRole = nextRole
                            chosenCaps = if (nextRole == "Administrator") setOf("ContentSign", "VaultUnlock", "RootManage")
                            else setOf("ContentSign", "VaultUnlock")
                        },
                        onCapabilitiesChange = { chosenCaps = it },
                    )
                }
                Button(
                    onClick = {
                        val flexible = shown.flag("flexible_role")
                        val roleArg = if (flexible) chosenRole else null
                        val capsArg = if (flexible) grantableDeviceCapabilities.filter { it in chosenCaps } else null
                        val replacesArg = (shown.text("replaces") ?: chosenReplaces).trim().ifEmpty { null }
                        client.perform({ core ->
                            val candidateToken = shown.required("token")
                            core.approveDeviceEnrollment(candidateToken, roleArg, capsArg, replacesArg).decode().objectValue()
                        }, key = key, onError = { error = if (it in setOf("EXPIRED", "VERSION_CONFLICT")) "PAIR_REFRESH" else it }) { result ->
                            val preflight = (result["requests"] as? JsonArray)?.firstOrNull()?.objectValue()?.text("id")
                            if (preflight != null) {
                                client.approvals.open(preflight)
                            } else {
                                receipt = result.required("id")
                            }
                        }
                    },
                    enabled = !state.working(key) && (!shown.flag("flexible_role") || chosenCaps.isNotEmpty()),
                    modifier = Modifier.fillMaxWidth(),
                ) { Text(str(R.string.text_review_9a1a906)) }
            }
            loginDone -> {
                pollWarning?.let { Notice(errorText(it), true) } ?: Notice(str(R.string.join_wait_device))
            }
            invite?.text("token") != null -> {
                pollWarning?.let { Notice(errorText(it), true) }
                val inviteToken = invite!!.required("token")
                QrCode(inviteToken, str(R.string.text_authorize_another_device_d67d951))
                DetailCard {
                    state.session?.account?.let { LabelValue(str(R.string.text_account_id_43f0a66), it, code = true) }
                    val quota = parseDeviceQuota(invite?.objOrNull("quota"))
                    if (quota != null && quota.deviceLimit > 0) {
                        LabelValue(
                            str(R.string.text_devices_bebe058),
                            str(R.string.device_quota_used_format, localizedNumber(quota.deviceCount), localizedNumber(quota.deviceLimit)),
                        )
                    }
                    chosenReplaces.takeIf { it.isNotEmpty() }?.let {
                        LabeledCode(str(R.string.device_replaces), it.take(16))
                    }
                    Text(str(R.string.join_show_hint), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    CopyButton(str(R.string.text_copy_request_b707c92), outlined = true, key = inviteToken) { client.clipboard.copy(inviteToken) }
                }
            }
            else -> LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
}

@Composable internal fun DeviceRoleAndPermissionsEditor(
    role: String,
    capabilities: Set<String>,
    enabled: Boolean,
    onRoleChange: (String) -> Unit,
    onCapabilitiesChange: (Set<String>) -> Unit,
) {
    val roles = listOf("Administrator", "Member")
    DetailCard {
        Text(str(R.string.text_role_b9e0249), style = MaterialTheme.typography.titleSmall)
        SegmentedChoice(
            labels = roles.map(::deviceRoleText),
            selected = roles.indexOf(role).coerceAtLeast(0),
            enabled = enabled,
        ) { idx -> onRoleChange(roles[idx]) }
    }
    Section(title = str(R.string.text_permissions_be9338a)) {
        grantableDeviceCapabilities.forEach { cap ->
            val capAllowed = enabled && !(role == "Member" && cap == "RootManage")
            SelectionRow(
                title = deviceCapabilityText(cap),
                checked = cap in capabilities,
                enabled = capAllowed,
            ) { checked ->
                onCapabilitiesChange(if (checked) capabilities + cap else capabilities - cap)
            }
        }
    }
}

internal fun deviceRoleText(role: String): String = when (role) {
    "Administrator" -> str(R.string.text_administrator_f8e6ab3)
    "Member" -> str(R.string.text_member_9b8c32d)
    else -> role
}

internal fun deviceCapabilityText(capability: String): String = when (capability) {
    "ContentSign" -> str(R.string.device_content_signing)
    "VaultUnlock" -> str(R.string.text_unlock_workspace_ec9cb2a)
    "RootManage" -> str(R.string.text_account_security_41c2886)
    "FormalApprove" -> str(R.string.text_approvals_1b5e94c)
    "PaymentOffer" -> str(R.string.text_payments_01597be)
    "WalletApprove" -> str(R.string.text_multisig_wallets_451404c)
    else -> capability
}
