package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.serialization.json.*
import net.dmsg.core.*
import java.security.SecureRandom

fun requestId(): String = ByteArray(32).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
fun validAccount(value: String) = value.matches(Regex("[0-9a-v]{19}[0g]"))

data class LetterDraft(val id: String = requestId(), val recipient: String = "", val text: String = "", val invitation: String? = null, val updatedAt: ULong = 0u) {
    val bytes: Int get() = text.toByteArray(Charsets.UTF_8).size
    val valid: Boolean get() = validAccount(recipient) && text.isNotBlank() && bytes <= 6000 && (invitation.isNullOrEmpty() || invitation.matches(Regex("[0-9a-f]{64}")))
    fun input() = LetterDraftInput(id, recipient, text, invitation?.takeIf { it.isNotBlank() })
}
fun parseLetterDrafts(value: JsonElement) = value.arrayRows().map { LetterDraft(it.required("id"), it.required("recipient"), it.required("text"), it.text("invitation"), it.requiredUnsigned("updated_at")) }

/** Private letters now live in Mail: this receives them and keeps their unfinished drafts through a lock. */
class LetterCoordinator(private val client: ClientController) {
    val saved = ReadStore<List<LetterDraft>> { it.isEmpty() }
    private val mutable = MutableStateFlow<Map<String, LetterDraft>>(emptyMap())
    val drafts = mutable.asStateFlow()
    private val dirty = mutableSetOf<String>()
    private val turns = mutableMapOf<String, Mutex>()
    private var revision = 0L

    /** Mail lists the letters this device holds, and its own sync reads more of them only once there is one. */
    fun receive() = client.perform({ it.inbox(true) }, key = "letter:inbox", replace = true, quiet = true, refreshSession = false) { client.email.browse() }

    fun loadSavedDrafts() {
        val started = revision
        client.read(saved, "letter:drafts", work = { parseLetterDrafts(it.letterDrafts().decode()) }) { values ->
            val local = mutable.value.filterKeys { it in dirty || started != revision }
            mutable.value = values.associateBy { it.id } + local
        }
    }

    fun update(draft: LetterDraft) {
        client.activity()
        mutable.value += draft.id to draft; dirty += draft.id; revision++
        client.perform({ it.saveLetterDraft(draft.id, draft.recipient, draft.text, draft.invitation?.takeIf(String::isNotBlank)) },
            key = "letter:save:" + draft.id, replace = true, serial = turns.getOrPut(draft.id) { Mutex() }, refreshSession = false) {
            if (mutable.value[draft.id] == draft) dirty -= draft.id
        }
    }

    internal fun restore(input: LetterDraftInput) {
        if (input.id in dirty) return
        mutable.value += input.id to LetterDraft(input.id, input.recipient, input.text, input.invitation)
        dirty += input.id
        revision++
    }

    fun pending(): List<LetterDraftInput> = mutable.value.values.filter { it.id in dirty }.map { it.input() }

    fun acknowledge(inputs: List<LetterDraftInput>) {
        inputs.forEach { input -> if (mutable.value[input.id]?.input() == input) dirty -= input.id }
    }

    fun clear(retainDrafts: Boolean = false) {
        saved.reset()
        if (!retainDrafts) { mutable.value = emptyMap(); dirty.clear(); revision++ }
    }
}
