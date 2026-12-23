package net.dmsg.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import net.dmsg.android.R
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.PendingWork
import net.dmsg.android.core.UiState
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

/**
 * Something this device still has to send, or that waits for the person. Mail shows its own entries
 * above the list; the to-do page shows those that need the person and passes [open].
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable internal fun PendingWorkRow(client: ClientController, state: UiState, row: PendingWork, open: (() -> Unit)? = null) {
    val enabled = !state.working("email:job:" + row.id)
    var dismissing by remember(row.id) { mutableStateOf(false) }
    @Composable fun Choice(label: Int, tag: String? = null, action: () -> Unit) {
        TextButton(onClick = action, enabled = enabled, modifier = if (tag == null) Modifier else Modifier.testTag(tag)) { Text(str(label)) }
    }
    fun decide(action: String): () -> Unit = { client.email.jobAction(row.id, action) }
    DetailCard(Modifier.testTag("pending-" + row.kind.name.lowercase())) {
        Text(
            text = when {
                row.kind == PendingWork.Kind.CONTACTS -> str(R.string.contacts_title)
                row.subject.isBlank() -> str(R.string.email_no_subject)
                else -> row.subject
            },
            style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
        val details = MaterialTheme.typography.bodyMedium
        val quiet = MaterialTheme.colorScheme.onSurfaceVariant
        if (row.state == "paused") Text(str(R.string.mail_paused), style = details, color = quiet)
        val reason = when (row.error) {
            null -> str(R.string.text_waiting_to_sync_865c0a0).takeIf { row.state != "paused" }
            "VERSION_CONFLICT" -> str(R.string.text_conflicting_version_ffce550)
            "AUTH_REQUIRED" -> str(R.string.approval_login) + " · " + str(R.string.text_waiting_to_sync_865c0a0)
            "EXECUTION_UNKNOWN" -> if (row.kind == PendingWork.Kind.MAIL) str(R.string.mail_uncertain) else errorText(row.error)
            "INTEGRITY_FAILED" -> if (row.kind == PendingWork.Kind.MAIL) str(R.string.mail_damaged) else errorText(row.error)
            else -> if (row.kind == PendingWork.Kind.MAIL) emailSendError(row.error) else errorText(row.error)
        }
        if (row.kind == PendingWork.Kind.CONTACTS) Text(str(R.string.contacts_projection_pending), style = details, color = quiet)
        if (reason != null) Text(reason, style = details, color = quiet)
        if (row.kind == PendingWork.Kind.MARK) {
            val remote = EmailFolderTab.entries.find { it.key == row.remoteFolder }
            val target = EmailFolderTab.entries.find { it.key == row.folder }
            if (remote != null && target != null) Text(str(remote.label) + " → " + str(target.label), style = details, color = quiet)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            when (row.kind) {
                PendingWork.Kind.MARK -> {
                    Choice(R.string.keep_remote_mail, action = decide("keep_remote"))
                    Choice(R.string.text_retry_563171c, action = decide("retry_change"))
                }
                PendingWork.Kind.CHANNEL -> if (open != null) Choice(R.string.text_open_item_37482aa, "pending-open", open)
                PendingWork.Kind.CONTACTS -> Choice(R.string.text_sync_now_bf05b83, "pending-sync") { client.contacts.syncProjection() }
                PendingWork.Kind.MAIL -> {
                    if (row.canEdit) {
                        if (open != null) Choice(R.string.text_open_item_37482aa, "pending-open", open)
                        else Choice(R.string.email_write_mode, action = decide("edit"))
                    }
                    if (row.canResume) Choice(R.string.mail_resume, action = decide("resume"))
                    if (row.canPause) Choice(R.string.text_pause_c65f066, action = decide("pause"))
                    if (row.canSettle) Choice(R.string.mail_settle_sent, "pending-settle", decide("sent"))
                    if (row.canCancel) Choice(R.string.text_cancel_998b9c4, action = decide("cancel"))
                    else if (row.canDismiss) Choice(R.string.mail_dismiss, "pending-dismiss") { dismissing = true }
                }
            }
        }
    }
    if (dismissing) AlertDialog(
        onDismissRequest = { dismissing = false },
        title = { Text(str(R.string.mail_dismiss)) },
        text = { Text(str(R.string.mail_dismiss_body)) },
        confirmButton = {
            TextButton(onClick = { dismissing = false; client.email.jobAction(row.id, "dismiss") }) {
                Text(str(R.string.mail_dismiss), color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton(onClick = { dismissing = false }) { Text(str(R.string.text_cancel_998b9c4)) } },
    )
}
