package net.dmsg.android.core

import android.content.ContentResolver
import android.net.Uri
import java.io.ByteArrayOutputStream
import net.dmsg.android.R
import net.dmsg.android.platform.str

internal fun VcardImportResult.description(): String = listOf(
    str(R.string.mail_imported) to imported, str(R.string.text_updated_9306ca8) to updated, str(R.string.mail_skipped) to skipped,
).joinToString(" · ") { (label, count) -> label + " " + net.dmsg.android.platform.localizedNumber(count) }

/** Picker results may arrive after foreground restoration, rotation or a workspace switch. */
internal class MailDocuments(private val client: ClientController, private val resolver: ContentResolver) {
    private var stamp: SessionStamp? = null
    private var attachment: EmailAttachment? = null

    fun begin(file: EmailAttachment? = null): Boolean {
        if (stamp != null) return false
        val owner = client.currentStamp()?.takeIf(client::accepts) ?: return false
        stamp = owner
        attachment = file
        client.beginExternalInteraction()
        return true
    }

    fun result(uri: Uri?, importing: Boolean) {
        val owner = stamp ?: return
        val file = attachment
        clear()
        if (uri == null) return
        client.deliverExternalResult("mail-document", owner) {
            if (uri.scheme != ContentResolver.SCHEME_CONTENT) { client.showError("INVALID_INPUT"); return@deliverExternalResult }
            if (importing) client.perform({ core ->
                val bytes = checkNotNull(resolver.openInputStream(uri)).use { input ->
                    val out = ByteArrayOutputStream()
                    val chunk = ByteArray(DEFAULT_BUFFER_SIZE)
                    while (true) {
                        val n = input.read(chunk)
                        if (n < 0) break
                        check(out.size() + n <= 8 * 1024 * 1024) { "FILE_LIMIT" }
                        out.write(chunk, 0, n)
                    }
                    out.toByteArray()
                }
                parseVcardImportResult(core.contactsImportVcard(bytes.decodeToString(throwOnInvalidSequence = true)).decode())
            }, key = "contacts:import-vcard") { result ->
                client.contacts.browse()
                client.safety.loadBlocks()
                client.noticeText(result.description())
            } else client.perform({ core ->
                val bytes = if (file == null) core.contactsExportVcard().toByteArray()
                    else core.emailAttachmentBytes(file.emailId, file.index.toUInt())
                try {
                    check(client.sessionCurrent(owner)) { "LOCKED" }
                    checkNotNull(resolver.openOutputStream(uri, "wt")).use { it.write(bytes) }
                } finally {
                    bytes.fill(0)
                }
            }, key = "mail:export", refreshSession = false) { client.notice("FILE_EXPORTED") }
        }
    }

    fun clear() { stamp = null; attachment = null }
}
