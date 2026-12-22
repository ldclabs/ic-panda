package net.dmsg.android.core

import kotlinx.serialization.json.*

const val LOCAL_ACCOUNT = "00000000000000000000"

data class SavedAccount(val id: String, val device: String, val current: Boolean, val bound: Boolean, val quickUnlock: Boolean, val moved: Boolean, val lastLogin: ULong?)
data class LocalContent(val versions: ULong, val bytes: ULong, val unbacked: ULong, val unbackedBytes: ULong, val pending: ULong, val lastSync: ULong?)
data class MailAutomation(val send: Boolean, val replay: Boolean, val evict: Boolean)
internal fun parseMailAutomation(value: JsonObject) =
    MailAutomation(value.requiredFlag("send"), value.requiredFlag("replay"), value.requiredFlag("evict"))
data class DisplayCacheUsage(
    val bytes: ULong, val domains: Int, val mailBytes: ULong, val clearable: ULong,
    val automation: MailAutomation? = null, val cleared: ULong? = null,
)
fun parseSavedAccounts(value: JsonElement) = value.arrayRows().map { SavedAccount(it.required("account"), it.required("device_id"), it.requiredFlag("current"), it.requiredFlag("bound"), it.requiredFlag("fast_unlock"), it.requiredFlag("moved"), it.unsigned("login_unlocked_at")) }
fun parseLocalContent(value: JsonElement) = value.objectValue().let { LocalContent(it.requiredUnsigned("versions"), it.requiredUnsigned("bytes"), it.requiredUnsigned("unbacked_versions"), it.requiredUnsigned("unbacked_bytes"), it.requiredUnsigned("pending_sync"), it.unsigned("last_sync_ok_at")) }
fun parseDisplayUsage(value: JsonElement): DisplayCacheUsage {
    val rows = value.objectValue().rows("domains")
    var bytes = 0uL
    var clearable = 0uL
    for (row in rows) {
        val size = row.requiredUnsigned("sealed_bytes")
        val available = row.unsigned("clearable_bytes") ?: size
        check(ULong.MAX_VALUE - bytes >= size && available <= size) { "INTEGRITY_FAILED" }
        bytes += size
        clearable += available
    }
    val mail = rows.firstOrNull { it.text("kind") == "email-bodies" }?.unsigned("sealed_bytes") ?: 0uL
    val automation = (value.objectValue()["automation"] as? JsonObject)?.let(::parseMailAutomation)
    return DisplayCacheUsage(bytes, rows.size, mail, clearable, automation)
}

class AccountWorkspaceCoordinator(private val client: ClientController) {
    val accounts = ReadStore<List<SavedAccount>> { it.isEmpty() }
    val local = ReadStore<LocalContent>()
    val cache = ReadStore<DisplayCacheUsage>()
    fun accounts(resolveNames: Boolean = true) {
        val request = accounts.begin()
        client.perform({ parseSavedAccounts(it.accounts().decode()) }, key = "account:local-list", replace = true, quiet = true, onError = { accounts.fail(request, it) }) { values ->
            accounts.accept(request, values)
            val online = values.filter { it.id != LOCAL_ACCOUNT }
            if (resolveNames && client.state.value.unlocked && client.state.value.session?.accountKind == "cloud" && online.isNotEmpty()) client.perform({ core -> parseParticipants(client.operation { core.channelNames(online.map { it.id }.take(100), true, it) }.decode()) }, key = "account:local-names", replace = true, quiet = true) { names ->
                client.rememberAccountNames(names.filterKeys { it != client.state.value.session?.account || client.profile.saved.value() == null }.mapValues { it.value.name })
            }
        }
    }
    fun local() { val request = local.begin(); client.perform({ parseLocalContent(it.localOnly().decode()) }, key = "account:local-only", replace = true, quiet = true, onError = { local.fail(request, it) }) { local.accept(request, it) } }
    fun cache() = loadUsage(null)

    private fun loadUsage(before: ULong?) {
        val request = cache.begin()
        client.perform({ parseDisplayUsage(it.displayCacheStatus().decode()) }, key = "account:display-cache",
            replace = true, quiet = true, onError = { cache.fail(request, it) }) { usage ->
            cache.accept(request, usage.copy(cleared = before?.let { it - minOf(it, usage.bytes) }))
        }
    }

    fun automation(feature: String, enabled: Boolean) {
        client.perform({ it.setMailAutomation(feature, enabled) }, key = "account:mail-automation") {
            cache()
            client.email.browse()
            client.email.runMail()
        }
    }

    fun clearCache() {
        val before = cache.value()?.bytes ?: return
        client.perform({ it.clearDisplayCache() }, key = "account:clear-cache") {
            client.profile.clear(retainForm = true); client.participants.clear(); client.cloudFiles.clear()
            loadUsage(before)
            client.notice("CACHE_CLEARED")
        }
    }

    fun remove() {
        val account = client.state.value.session?.account ?: return
        if (local.value() == null || local.state.value is ReadState.Stale || local.state.value is ReadState.Failed) return
        client.removeLocalAccount(account)
    }
    fun clear() { accounts.reset(); local.reset(); cache.reset() }
}
