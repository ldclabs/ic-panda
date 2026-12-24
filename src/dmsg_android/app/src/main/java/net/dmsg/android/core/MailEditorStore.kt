package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import net.dmsg.core.DraftState
import net.dmsg.core.MobileEngine
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.*
import net.dmsg.core.EmailEditorCheckpoint

/** The open composer and kept drafts belong to one unlocked workspace. Only the Rust core writes them to disk. */
internal class MailEditorStore(private val client: ClientController) {
    private val active = MutableStateFlow<MailComposition?>(null)
    val composition = active.asStateFlow()
    private val drafts = mutableMapOf<String, MailDraft>()
    private val selections = mutableMapOf<String, Pair<Int, Int>>()
    var focused: String? = null
    fun selection(field: String) = selections[field]
    fun select(field: String, start: Int, end: Int) { selections[field] = start to end }

    // Capture one writer per unlocked editor. An overlapping Send joins the latest save.
    internal class Writer {
        private val turn = Mutex()
        private var persisted = 0uL
        suspend fun save(core: MobileEngine, checkpoint: EmailEditorCheckpoint) = turn.withLock {
            // The next keystroke replaces the operation; the write it started still ends.
            withContext(NonCancellable) {
                if (persisted < checkpoint.revision) {
                    if (core.saveEmailEditorCheckpoint(checkpoint) != DraftState.SAVED) error("VERSION_CONFLICT")
                    persisted = checkpoint.revision
                }
            }
        }
    }
    var writer = Writer()
        private set

    private var revision = 0uL
    private var saved = 0uL

    /** The oldest edit no write has started for: typing without a pause saves too. */
    private var unsavedSince: Long? = null
    private var loaded = false
    private var loading = false
    private var loadFailed = false
    private var requested: MailComposition? = null

    fun draft(key: String): MailDraft? = drafts[key]

    fun load() {
        if (loaded || loading || loadFailed) return
        loading = true
        client.perform({ it.emailEditorCheckpoint() }, key = "email:editor:load", quiet = true, refreshSession = false,
            onError = { loading = false; loadFailed = true; client.showError(it) }) { checkpoint ->
            loading = false
            try {
                val state = checkpoint?.let { Json.parseToJsonElement(it.state).jsonObject }
                if (state != null) check(state.requiredUnsigned("version") == 1uL)
                val restored = state?.get("drafts")?.jsonObject.orEmpty().mapValues { (_, value) -> decodeDraft(value.jsonObject) }
                val composer = (state?.get("active") as? JsonObject)?.let(::decodeComposition)
                drafts.putAll(restored)
                revision = checkpoint?.revision ?: 0uL
                saved = revision
                loaded = true
                active.value = composer
                requested?.let { if (composer == null) open(it) }
                requested = null
            } catch (_: Exception) { loadFailed = true; client.showError("INTEGRITY_FAILED") }
        }
    }

    fun open(composer: MailComposition) {
        if (!loaded) { requested = composer; loadFailed = false; load(); return }
        if (active.value != composer) { focused = null; selections.clear() }
        active.value = composer
        changed()
    }

    fun close(composer: MailComposition) {
        if (active.value != composer) return
        focused = null; selections.clear()
        active.value = null
        changed()
    }

    fun edit(key: String, value: MailDraft?) {
        if (!loaded || drafts[key] == value) return
        if (value == null) drafts.remove(key) else drafts[key] = value
        changed(debounceMs = 350L)
    }

    private fun changed(debounceMs: Long = 0L) {
        revision++
        val checkpoint = pending() ?: return
        val writes = writer
        val now = System.nanoTime() / 1_000_000
        val since = unsavedSince ?: now
        val wait = debounceMs.coerceAtMost(since + 2_000 - now).coerceAtLeast(0)
        unsavedSince = if (wait == 0L) null else since
        client.perform({ writes.save(it, checkpoint) }, key = "email:editor:save", replace = true, quiet = true, refreshSession = false, debounceMs = wait,
            onError = client::showError) {
            saved = maxOf(saved, checkpoint.revision)
            if (saved == revision) unsavedSince = null
        }
    }

    fun prepareSubmission(key: String, draft: MailDraft): ULong? {
        if (!loaded || active.value?.key != key) return null
        if (drafts[key] != draft) {
            drafts[key] = draft
            revision++
        }
        return revision
    }

    fun returnToDraft(id: String, done: () -> Unit) {
        if (!loaded || active.value != null) return client.showError("VERSION_CONFLICT")
        val expected = revision
        val checkpoint = pending()
        val writes = writer
        client.perform({ core ->
            if (checkpoint != null) writes.save(core, checkpoint)
            val row = core.emailJobDraft(id).decode().objectValue()
            val to = row.required("to")
            val cc = row.text("cc").orEmpty()
            val bcc = row.text("bcc").orEmpty()
            val from = row.text("from_address").orEmpty()
            val reply = row.text("in_reply_to")
            val composer = MailComposition(to = to, cc = cc, from = from, key = reply?.let { "reply:" + it } ?: "to:" + to,
                inReplyTo = reply, threadId = row.text("thread_id"))
            val draft = MailDraft(from = from, to = to, cc = cc, bcc = bcc, subject = row.required("subject"), body = row.required("text"),
                bodyFormat = normalizeMailBodyFormat(row.text("body_format")), attachments = row.rows("attachments").map {
                    EmailLibraryAttachment(it.required("file"), it.required("version"), it.required("name"), it.requiredUnsigned("size"))
                })
            val entry = buildJsonObject {
                put("key", composer.key)
                put("active", encodeComposition(composer))
                put("value", encodeDraft(draft))
            }
            core.emailReturnDraft(id, expected, entry.toString())
            composer to draft
        }, key = "email:job:$id") { (composer, draft) ->
            if (revision == expected && active.value == null) {
                drafts[composer.key] = draft
                revision++
                saved = revision
                active.value = composer
            }
            done()
        }
    }

    fun consumed(key: String, submitted: ULong) {
        if (revision != submitted || active.value?.key != key) return
        drafts.remove(key)
        active.value = null
        focused = null
        selections.clear()
        revision++
        saved = revision
    }

    fun pending(): EmailEditorCheckpoint? {
        if (!loaded || saved == revision) return null
        val state = buildJsonObject {
            put("version", 1)
            active.value?.let { put("active", encodeComposition(it)) }
            putJsonObject("drafts") { drafts.forEach { (key, draft) -> put(key, encodeDraft(draft)) } }
        }
        return EmailEditorCheckpoint(revision, state.toString())
    }

    fun suspendReads() { loading = false; loadFailed = false }

    fun clear() {
        active.value = null; drafts.clear(); requested = null; focused = null; selections.clear()
        writer = Writer()
        revision = 0u; saved = 0u; unsavedSince = null; loaded = false; loading = false; loadFailed = false
    }
}

private fun encodeComposition(c: MailComposition) = buildJsonObject {
    put("initialTo", c.to); put("initialFrom", c.from); put("initialSubject", c.subject); put("initialBody", c.body)
    if (c.key.startsWith("reply:")) put("replyDraftID", c.key.removePrefix("reply:"))
    if (c.key.startsWith("legacy:")) put("legacyDraftID", c.key.removePrefix("legacy:"))
    c.inReplyTo?.let { put("inReplyTo", it) }; c.threadId?.let { put("threadId", it) }
}

private fun decodeComposition(o: JsonObject): MailComposition {
    val to = o.required("initialTo")
    return MailComposition(to = to, from = o.required("initialFrom"), subject = o.required("initialSubject"), body = o.required("initialBody"),
        key = o.text("legacyDraftID")?.let { "legacy:" + it } ?: o.text("replyDraftID")?.let { "reply:" + it } ?: "to:" + to,
        inReplyTo = o.text("inReplyTo"), threadId = o.text("threadId"))
}

private fun encodeDraft(d: MailDraft) = buildJsonObject {
    put("fromAddress", d.from); put("toText", d.to); put("ccText", d.cc); put("bccText", d.bcc)
    put("subject", d.subject); put("bodyText", d.body); put("bodyFormat", d.bodyFormat); put("cloudExpiryDays", d.expiryDays)
    put("uncertain", d.uncertain); put("checkedSent", d.checkedSent)
    putJsonArray("attachments") { d.attachments.forEach { a -> add(buildJsonObject {
        put("file", a.file); put("version", a.version); put("name", a.name); put("size", JsonPrimitive(a.size.toString().toBigInteger()))
    }) } }
}

private fun decodeDraft(o: JsonObject) = MailDraft(from = o.required("fromAddress"), to = o.required("toText"),
    cc = o.required("ccText"), bcc = o.required("bccText"), subject = o.required("subject"), body = o.required("bodyText"),
    bodyFormat = normalizeMailBodyFormat(o.text("bodyFormat")),
    expiryDays = o.requiredUnsigned("cloudExpiryDays").toInt(), uncertain = o.requiredFlag("uncertain"), checkedSent = o.flag("checkedSent", false),
    attachments = o.rows("attachments").map { EmailLibraryAttachment(it.required("file"), it.required("version"), it.required("name"), it.requiredUnsigned("size")) })
