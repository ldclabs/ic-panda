package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.Deferred

private val ZERO_HASH = "0".repeat(64)
private fun isHex64(text: String?) = text != null && text.length == 64 && text.all { it in '0'..'9' || it in 'a'..'f' }
internal fun Route.isEmailInboxList(): Boolean = page == "email" && id == null && (field.isNullOrEmpty() || field == "inbox")

class NotificationCoordinator(private val client: ClientController) {
    val preferences = ReadStore<NoticePreferences>()
    val status = ReadStore<NoticeStatus>()
    val reminders = ReadStore<ReminderPage> { it.items.isEmpty() }
    private val draftValue = MutableStateFlow<NoticePreferences?>(null)
    val draft = draftValue.asStateFlow()
    private val errorValue = MutableStateFlow<String?>(null)
    val saveError = errorValue.asStateFlow()
    private var dirty = false
    private var saving = false
    private var policyWrite: Deferred<Unit>? = null
    private var saved: NoticePreferences? = null

    /** Coarse foreground route target; suppresses alerts without advancing `notified` or business read state. */
    fun activeTarget(): NoticeTarget? {
        if (!client.state.value.unlocked || client.state.value.concealed) return null
        val route = client.navigation.state.value.current
        return when (route.page) {
            "messages" -> route.id?.takeIf(::isHex64)?.let { NoticeTarget("channel", it) }
            "email", "inbox" -> NoticeTarget("email", null)
            "approvals" -> route.id?.takeIf(::isHex64)?.let { NoticeTarget("approval", it) }
            "wallet-proposal" -> if (!route.id.isNullOrBlank() && route.sequence != null) NoticeTarget("wallet", route.sequence.toString(), route.id) else null
            "recovery" -> NoticeTarget("recovery", ZERO_HASH)
            "membership" -> NoticeTarget("plan", ZERO_HASH)
            else -> null
        }
    }

    fun open(item: ReminderItem) = client.noticeNavigation.open(item)

    internal fun openTarget(account: String, target: NoticeTarget) {
        if (!client.state.value.unlocked || client.state.value.session?.account != account) return
        when (target.kind) {
            "channel" -> client.navigation.push(Route("messages", id = target.id))
            "inbox" -> {
                client.navigation.messageScope("email", "inbox")
                target.id?.let { client.navigation.select("legacy:" + it) }
            }
            "email" -> {
                val wasInbox = client.navigation.state.value.current.isEmailInboxList()
                client.navigation.messageScope("email", "inbox")
                val inbox = client.navigation.state.value.current
                val intent = client.navigationIntent
                val emailId = target.id
                if (emailId == null) {
                    if (wasInbox) client.email.browse("inbox", syncRemote = true)
                    else client.email.syncRemote()
                } else {
                    client.perform({ core ->
                        try {
                            core.emailGet(emailId, false)
                            true to false
                        } catch (error: Exception) {
                            if (client.errorCode(error) != "NOT_FOUND") throw error
                            val synced = receiveMail(core)
                            val found = try {
                                core.emailGet(emailId, false)
                                true
                            } catch (retry: Exception) {
                                if (client.errorCode(retry) != "NOT_FOUND") throw retry
                                false
                            }
                            found to synced
                        }
                    }, key = "notices:email-open", replace = true, quiet = true) { (found, synced) ->
                        if (synced) {
                            client.email.browse()
                            client.email.runMail()
                            client.notices.refresh()
                        }
                        if (found && client.navigationIntent == intent && client.navigation.state.value.current == inbox) {
                            client.navigation.select(emailId)
                        }
                    }
                }
            }
            "approval" -> client.approvals.open(target.id!!)
            "wallet" -> {
                val wallet = target.wallet
                val proposal = target.id?.toULongOrNull()
                if (wallet != null && proposal != null) client.navigation.push(Route("wallet-proposal", id = wallet, sequence = proposal))
                else client.showError("REMINDER_UNAVAILABLE")
            }
            "plan" -> client.navigation.push(Route("membership"))
            "recovery" -> client.navigation.push(Route("recovery", id = target.id))
            "task" -> client.navigation.push(Route(if (target.id!!.startsWith("conflicts:")) "conflicts" else "sync"))
            "service" -> client.navigation.push(Route(if (target.id!!.startsWith("network:")) "sync" else "notifications"))
            "summary" -> {
                if (target.category == "message") client.navigation.messageScope("messages")
                else client.navigation.push(Route("reminders"))
            }
            else -> client.showError("REMINDER_UNAVAILABLE")
        }
    }

    fun load() {
        val account = client.state.value.session?.account ?: return
        val request = preferences.begin()
        client.perform({ parseNoticePreferences(it.notificationPreferences(account).decode()) }, key = "notices:preferences", replace = true, quiet = true, refreshSession = false, onError = { preferences.fail(request, it) }) {
            check(it.accountId == account) { "INTEGRITY_FAILED" }
            preferences.accept(request, it); saved = it
            if (!dirty) draftValue.value = it
        }
        status()
    }

    fun status() {
        val request = status.begin()
        client.perform({ parseNoticeStatus(it.notificationStatus().decode()) }, key = "notices:status", replace = true, quiet = true, refreshSession = false, onError = { status.fail(request, it) }) { status.accept(request, it) }
    }

    fun edit(global: NoticeGlobal? = null, account: NoticeAccount? = null) {
        val current = draftValue.value ?: return
        client.activity()
        draftValue.value = current.copy(global = global ?: current.global, account = account ?: current.account)
        dirty = true
        policyWrite = client.push.changed(checkNotNull(draftValue.value))
        if (errorValue.value == null) save()
    }

    fun retrySave() {
        errorValue.value = null
        policyWrite = draftValue.value?.let(client.push::changed)
        save()
    }

    private fun save() {
        val original = saved ?: return; val submitted = draftValue.value ?: return
        if (!dirty || saving || !submitted.global.valid || original.accountId != client.state.value.session?.account) return
        saving = true
        val pendingPolicy = policyWrite
        client.perform({ core ->
            pendingPolicy?.await()
            if (submitted.global != original.global || original.globalConflict) core.notificationSetGlobal(original.global.revision, submitted.global.json())
            if (submitted.account != null && original.account != null && (submitted.account != original.account || original.accountConflict)) core.notificationSetAccount(original.accountId!!, original.account.revision, submitted.account.json())
            parseNoticePreferences(core.notificationPreferences(original.accountId).decode())
        }, key = "notices:save", quiet = true, onError = {
            saving = false; errorValue.value = it
            // A global save may have succeeded before an account CAS failed. Reload each revision,
            // retain the edit, and require explicit review/retry instead of silently overwriting.
            load()
        }) { value ->
            saving = false; saved = value
            val request = preferences.begin(); preferences.accept(request, value)
            if (draftValue.value == submitted) { dirty = false; draftValue.value = value }
            else {
                draftValue.value = draftValue.value?.let { current -> current.copy(global = current.global.copy(revision = value.global.revision), account = current.account?.copy(revision = value.account!!.revision, remoteRevision = value.account.remoteRevision)) }
                save()
            }
            status(); client.notices.refresh(); client.push.reconcile(force = true)
        }
    }

    fun list(more: Boolean = false) {
        val account = client.state.value.session?.account ?: return
        if (more && reminders.state.value is ReadState.Loading) return
        val page = reminders.value(); val offset = if (more) page?.next ?: return else 0u
        val request = reminders.begin()
        client.perform({ parseReminderPage(it.notificationItems(account, offset).decode()) }, key = "notices:list", replace = true, quiet = true, onError = { reminders.fail(request, it) }) { value ->
            check(value.items.all { it.account == account }) { "INTEGRITY_FAILED" }
            reminders.accept(request, if (more) value.copy(items = (page!!.items + value.items).distinctBy { it.id }) else value)
        }
        status()
    }

    fun refresh() = client.perform({ it.notificationRefresh() }, key = "notices:refresh", quiet = true, onError = { list(); load() }) { list(); load() }

    /** Null takes a later reminder back. */
    fun snooze(item: ReminderItem, until: ULong?) = client.perform({ it.notificationSnooze(item.account, item.id, item.version.toString(), until) }, key = "notices:snooze:" + item.id) { list(); client.notices.refresh(receive = true) }

    fun clear(retainDraft: Boolean = false) {
        preferences.reset(); status.reset(); reminders.reset(); saving = false
        if (!retainDraft) { draftValue.value = null; errorValue.value = null; dirty = false; saved = null; policyWrite = null }
    }
}
