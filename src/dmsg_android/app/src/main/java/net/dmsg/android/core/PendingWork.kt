package net.dmsg.android.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement

/** Runs work again when its next item is due. An earlier time replaces a later one. */
internal class DueTimer(private val scope: CoroutineScope, private val now: () -> Long = System::currentTimeMillis) {
    private var at: Long? = null
    private var job: Job? = null
    val waiting: Boolean get() = at != null

    fun wait(until: ULong?, run: () -> Unit) {
        val due = until?.toLong() ?: return
        if (at?.let { it <= due } == true) return
        job?.cancel()
        at = due
        job = scope.launch {
            // A clock that moved must not turn a due time into a busy loop.
            delay((due - now()).coerceAtLeast(250))
            at = null
            run()
        }
    }

    fun cancel() { job?.cancel(); job = null; at = null }
}

/** One entry of the engine's list of what has not left this device or waits for the person. */
data class PendingWork(
    val kind: Kind, val id: String, val subject: String, val state: String, val error: String?, val attention: Boolean,
    val channel: String?, val emailId: String?, val folder: String?, val remoteFolder: String?,
    val canEdit: Boolean, val canResume: Boolean, val canPause: Boolean, val canCancel: Boolean,
    val canDismiss: Boolean, val canSettle: Boolean,
) {
    enum class Kind { MAIL, MARK, CHANNEL, CONTACTS }
    val inMail: Boolean get() = kind == Kind.MAIL || kind == Kind.MARK
}

fun parsePendingWork(value: JsonElement): List<PendingWork> = value.arrayRows().map {
    PendingWork(
        kind = PendingWork.Kind.valueOf(it.required("kind").uppercase()), id = it.required("id"), subject = it.required("subject"),
        state = it.required("state"), error = it.text("error"), attention = it.requiredFlag("attention"),
        channel = it.text("channel"), emailId = it.text("email_id"), folder = it.text("folder"), remoteFolder = it.text("remote_folder"),
        canEdit = it.flag("can_edit"), canResume = it.flag("can_resume"), canPause = it.flag("can_pause"), canCancel = it.flag("can_cancel"),
        canDismiss = it.flag("can_dismiss"), canSettle = it.flag("can_settle"),
    )
}
