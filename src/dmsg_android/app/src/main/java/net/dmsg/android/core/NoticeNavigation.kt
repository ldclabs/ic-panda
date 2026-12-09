package net.dmsg.android.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

/** A notification is an opaque lookup key, never a user-supplied account/action. */
@JvmInline value class NoticeRoute private constructor(val value: String) {
    companion object {
        fun parse(value: String?): NoticeRoute? {
            if (value == null) return null
            val id = value.removePrefix("local:")
            val size = if (value.startsWith("local:")) 64 else 128
            return value.takeIf { id.length == size && id.all { it in 'a'..'f' || it in '0'..'9' } }?.let(::NoticeRoute)
        }
    }
}
data class NoticeDestination(val account: String, val target: NoticeTarget, val ended: Boolean)
fun parseNoticeDestination(value: JsonElement): NoticeDestination = value.objectValue().let {
    NoticeDestination(it.required("account").also { account -> check(validAccount(account)) { "INTEGRITY_FAILED" } }, parseNoticeTarget(it["target"]!!), it.requiredFlag("ended"))
}

/** Resolving or choosing an account never acknowledges observation or approval. */
class NoticeNavigation(private val client: ClientController, private val scope: CoroutineScope) {
    val destination = ReadStore<NoticeDestination>()
    private var requestRoute: NoticeRoute? = null
    private var owner: SessionStamp? = null
    private var intention = 0L
    private var local: NoticeDestination? = null
    private var routed: Pair<Long, SessionStamp>? = null
    private var retryJob: Job? = null
    fun open(item: ReminderItem) {
        client.beginNavigationIntent()
        retryJob?.cancel(); retryJob = null
        requestRoute = null; intention = client.navigationIntent; owner = client.currentStamp(); routed = null
        local = NoticeDestination(item.account, item.target, false)
        destination.accept(destination.begin(false), local!!)
        client.persistNavigation()
        continueIfReady()
    }
    fun resolve(route: NoticeRoute, force: Boolean = false) = resolveAttempt(route, force = force, attempt = 0)
    private fun resolveAttempt(route: NoticeRoute, force: Boolean, attempt: Int) {
        val stamp = client.currentStamp() ?: return
        val intent = client.navigationIntent
        if (attempt == 0 && !force && requestRoute == route && owner == stamp && intention == intent && destination.state.value !is ReadState.Idle) {
            continueIfReady(); return
        }
        retryJob?.cancel(); retryJob = null
        requestRoute = route; owner = stamp; intention = intent; routed = null
        val request = destination.begin(false)
        client.perform({ parseNoticeDestination(it.notificationResolve(route.value).decode()) }, key = "notices:resolve", replace = true, quiet = true, onError = { code ->
            if (intention != intent || client.navigationIntent != intent) return@perform
            if (code in setOf("LOCKED", "CANCELLED")) {
                if (client.state.value.concealed || !client.isAppForeground) {
                    destination.reset(); requestRoute = null; return@perform
                }
                if (attempt < 2) {
                    retryJob = scope.launch {
                        if (code == "LOCKED") delay(100)
                        client.syncSessionIfStale()
                        if (intention == intent && client.navigationIntent == intent && requestRoute == route && !client.state.value.concealed && client.isAppForeground) {
                            resolveAttempt(route, force = true, attempt = attempt + 1)
                        }
                    }
                    return@perform
                }
            }
            destination.fail(request, code)
        }) {
            if (intention == intent && client.navigationIntent == intent) { destination.accept(request, it); continueIfReady() }
        }
    }
    fun retry() { requestRoute?.let { resolve(it, true) } }
    fun continueIfReady() {
        if (destination.state.value is ReadState.Idle) local?.let { destination.accept(destination.begin(false), it) }
        val value = destination.value() ?: return
        val stamp = client.currentStamp() ?: return
        if (value.ended || value.account != stamp.account || !client.accepts(stamp) || client.navigationIntent != intention || routed == (intention to stamp)) return
        routed = intention to stamp
        client.notifications.openTarget(value.account, value.target)
        local = null
        client.finishNoticeRoute()
        destination.reset(); requestRoute = null
    }
    fun switchAccount() { destination.value()?.takeIf { !it.ended }?.let { client.switchAccount(it.account) } }
    fun dismiss() { clear(discard = true); client.finishNoticeRoute() }
    /** Clear decrypted target metadata, retaining the root's opaque pending route. */
    fun save(): String? = local?.let { value -> buildJsonObject {
        put("account", value.account); put("target", Json.parseToJsonElement(value.target.json())); put("ended", value.ended)
    }.toString() }
    fun restore(saved: String?) {
        if (saved == null || saved.length > 2048) return
        local = runCatching { parseNoticeDestination(Json.parseToJsonElement(saved)) }.getOrNull()
        intention = if (client.navigationIntent == 0L) 1L else client.navigationIntent
    }
    fun clear(discard: Boolean = false) {
        retryJob?.cancel(); retryJob = null
        client.cancelOperation("notices:resolve"); destination.reset(); requestRoute = null; owner = null; routed = null
        if (discard) local = null
    }
}
