package net.dmsg.android.platform

import android.content.Context
import net.dmsg.android.core.*
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import org.json.JSONObject
import java.io.File
import java.time.Instant

/** Independent, non-secret receiver policy. Never opens a workspace or content root. */
class PushDeliveryStore internal constructor(private val file: File) {
    constructor(context: Context) : this(File(context.noBackupFilesDir, "push-delivery-v1.json"))

    data class Lease(val account: String, val installation: String, val registration: String, val revision: ULong, val expires: Long, val tokenHash: String, val preferences: NoticePreferences)
    data class RegistrationPolicy(val sequence: Long, val consented: Boolean, val canRegister: Boolean)
    private fun read(): JSONObject = runCatching {
        require(file.isFile && file.length() <= MAX_BYTES)
        JSONObject(file.readBytes().toString(Charsets.UTF_8)).also {
            require(it.getInt("version") == 1 && it.getJSONObject("leases").length() <= 16)
        }
    }.getOrElse { JSONObject().put("version", 1).put("sequence", 0L).put("armed", false).put("blocked", true).put("leases", JSONObject()).put("events", JSONObject()).put("suspended", JSONObject()) }
    private fun write(value: JSONObject, policyChange: Boolean = true) {
        if (policyChange) value.put("sequence", value.getLong("sequence") + 1)
        value.put("written", System.currentTimeMillis())
        val bytes = value.toString().toByteArray()
        require(bytes.size <= MAX_BYTES) { "PUSH_STATE_LIMIT" }
        file.parentFile?.mkdirs()
        PrivateFiles.atomicWrite(file, bytes)
    }
    fun sequence(): Long = synchronized(lock) { read().getLong("sequence") }
    fun consented(): Boolean = synchronized(lock) { read().optBoolean("armed") }
    fun registrationPolicy(account: String): RegistrationPolicy = synchronized(lock) {
        val s = read()
        RegistrationPolicy(
            sequence = s.getLong("sequence"),
            consented = s.optBoolean("armed"),
            canRegister = s.optJSONObject("suspended")?.optBoolean(account) != true,
        )
    }
    // Older builds marked a pending edit without updating the cached categories.
    // Keep that lease quiet until we have a current preference snapshot.
    private fun blocked(s: JSONObject, account: String): Boolean =
        s.optBoolean("blocked", true) || s.optJSONObject("pending")?.optBoolean(account) == true
    fun blocked(account: String): Boolean = synchronized(lock) { blocked(read(), account) }
    fun armed(): Boolean = synchronized(lock) { val s = read(); s.optBoolean("armed") && s.optJSONObject("global")?.optBoolean("enabled") == true }
    fun block() = synchronized(lock) { write(read().put("blocked", true)) }
    fun consent(account: String) = synchronized(lock) { val s = read().put("armed", true); s.optJSONObject("suspended")?.remove(account); write(s) }
    fun canRegister(account: String) = synchronized(lock) { read().optJSONObject("suspended")?.optBoolean(account) != true }
    fun lease(account: String): Lease? = synchronized(lock) { read().getJSONObject("leases").optJSONObject(account)?.let { decodeLease(account, it) } }
    fun leases(): List<Lease> = synchronized(lock) {
        val rows = read().getJSONObject("leases")
        rows.keys().asSequence().mapNotNull { id -> rows.optJSONObject(id)?.let { decodeLease(id, it) } }.toList()
    }
    private fun decodeLease(account: String, row: JSONObject): Lease? = runCatching {
        Lease(account, row.getString("installation"), row.getString("registration"), row.getString("revision").toULong(), row.getLong("expires"), row.getString("token_hash"), parseNoticePreferences(Json.parseToJsonElement(row.getString("preferences")))).also {
            require(validAccount(it.account) && validNoticeHash(it.installation) && validNoticeHash(it.registration) && validNoticeHash(it.tokenHash) && it.revision > 0uL && it.preferences.accountId == account)
        }
    }.getOrNull()
    fun forget(account: String, expectedSequence: Long? = null): Boolean = synchronized(lock) {
        val s = read()
        if (expectedSequence != null && s.getLong("sequence") != expectedSequence) return@synchronized false
        (s.optJSONObject("suspended") ?: JSONObject().also { s.put("suspended", it) }).put(account, true)
        s.getJSONObject("leases").remove(account)
        s.optJSONObject("pending")?.remove(account)
        write(s)
        true
    }
    fun put(value: Lease, preferencesJson: String, expectedSequence: Long): Boolean = synchronized(lock) {
        val s = read(); if (s.getLong("sequence") != expectedSequence || s.optJSONObject("suspended")?.optBoolean(value.account) == true) return@synchronized false
        require(value.preferences.accountId == value.account && value.preferences.account?.enabled == true)
        val rows = s.getJSONObject("leases"); require(rows.has(value.account) || rows.length() < 16)
        rows.put(value.account, JSONObject().put("installation", value.installation).put("registration", value.registration).put("revision", value.revision.toString()).put("expires", value.expires).put("token_hash", value.tokenHash).put("preferences", preferencesJson))
        s.put("global", JSONObject(value.preferences.global.json()))
        s.optJSONObject("pending")?.remove(value.account)
        s.put("blocked", false)
        write(s); true
    }
    /**
     * Apply an edit before any asynchronous save or account cleanup. This device obeys its own
     * latest choice at once, whether or not the service has it yet, and keeps receiving the rest.
     */
    fun edit(preferences: NoticePreferences) = synchronized(lock) {
        val s = read().put("global", JSONObject(preferences.global.json()))
        val leases = s.getJSONObject("leases")
        val account = preferences.account
        preferences.accountId?.let { id ->
            if (account != null) s.optJSONObject("pending")?.remove(id)
            if (account?.enabled == false) leases.remove(id)
            else if (account != null) leases.optJSONObject(id)?.let { row ->
                val saved = JSONObject(row.getString("preferences"))
                row.put("preferences", saved.put("global", JSONObject(preferences.global.json())).put("account", JSONObject(account.json())).toString())
            }
        }
        write(s)
    }
    private fun permittedLease(s: JSONObject, value: RemoteNotice, now: Long): Lease? {
        if (!s.optBoolean("armed") || now < s.optLong("written", now) - 60000 || value.expires <= now) return null
        val rows = s.getJSONObject("leases")
        val lease = rows.keys().asSequence().mapNotNull { decodeLease(it, rows.getJSONObject(it)) }.firstOrNull { it.registration == value.registration } ?: return null
        if (blocked(s, lease.account) || lease.expires <= now || !value.route.value.startsWith(lease.installation)) return null
        val global = runCatching { parseNoticeGlobal(Json.parseToJsonElement(s.getJSONObject("global").toString()).jsonObject) }.getOrNull() ?: return null
        val allowed = global.enabled && global.pausedUntil?.let { it > now.toULong() } != true &&
            (global.quiet?.until(Instant.ofEpochMilli(now)) == null || value.category == "security" && global.securityException) &&
            lease.preferences.account?.let { it.enabled && it.categories[value.category]?.enabled == true } == true
        return if (allowed) lease else null
    }
    private fun recordSeen(s: JSONObject, value: RemoteNotice, now: Long): Boolean {
        val events = s.getJSONObject("events")
        events.keys().asSequence().toList().filter { events.optLong(it) <= now }.forEach(events::remove)
        val repeated = events.has(value.event)
        if (!repeated && events.length() >= MAX_EVENTS) {
            val overflow = events.length() - MAX_EVENTS + 1
            events.keys().asSequence().map { it to events.optLong(it) }.sortedBy { it.second }.take(overflow).toList().forEach { (key, _) -> events.remove(key) }
        }
        events.put(value.event, value.expires)
        write(s, policyChange = false)
        return repeated
    }
    fun permitted(value: RemoteNotice, now: Long = System.currentTimeMillis()): Boolean = synchronized(lock) {
        permittedLease(read(), value, now) != null
    }
    /** Persist before OS submission, so a restarted receiver cannot repeat the sound. */
    fun seen(value: RemoteNotice, now: Long = System.currentTimeMillis()): Boolean = synchronized(lock) {
        recordSeen(read(), value, now)
    }
    fun deliver(value: RemoteNotice, now: Long = System.currentTimeMillis(), post: (Boolean, Boolean) -> Unit): Boolean = synchronized(lock) {
        val s = read()
        val lease = permittedLease(s, value, now) ?: return@synchronized false
        val repeated = recordSeen(s, value, now)
        post(value.sound && lease.preferences.account?.categories?.get(value.category)?.sound == true, repeated)
        true
    }
    companion object { private const val MAX_BYTES = 2 * 1024 * 1024; private const val MAX_EVENTS = 1024; private val lock = Any() }
}
