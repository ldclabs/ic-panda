package net.dmsg.android.core

private val domainLabel = Regex("[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?")
private val mailboxLocal = Regex("""[a-zA-Z0-9!#$%&'*+/=?^_`{|}~.\-]{1,64}""")

internal fun validMailDomain(value: String): Boolean =
    value.length in 3..253 && '.' in value && value.split('.').all(domainLabel::matches)

internal fun validMailbox(value: String): Boolean =
    value.length in 5..254 && mailboxLocal.matches(value.substringBefore('@')) &&
        '@' in value && validMailDomain(value.substringAfter('@'))

internal fun mailAddresses(raw: String): List<String> =
    raw.split(',', ';', '，', '；', '、', '\n').map(String::trim).filter(String::isNotEmpty)

internal fun appendMailRecipient(current: String, picked: String, replacing: String? = null): String {
    val items = mailAddresses(current).toMutableList()
    val existing = items.indexOfFirst { it.equals(picked, ignoreCase = true) }
    if (existing >= 0) {
        items[existing] = picked
        if (replacing != null && !replacing.equals(picked, ignoreCase = true)) {
            items.removeAll { it.equals(replacing, ignoreCase = true) }
        }
        return items.joinToString(", ")
    }
    val accountIndex = replacing?.let { target -> items.indexOfFirst { it.equals(target, ignoreCase = true) } } ?: -1
    if (accountIndex >= 0) items[accountIndex] = picked else items.add(picked)
    return items.joinToString(", ")
}

internal fun preferredMailRecipient(address: String, handles: Map<String, String>): String =
    handles[address.trim().lowercase()] ?: address

internal fun preferredMailRecipients(raw: String, handles: Map<String, String>): String =
    if (handles.isEmpty()) raw else mailAddresses(raw).joinToString(", ") { preferredMailRecipient(it, handles) }

internal fun replyAllCcRecipients(
    candidates: List<String>,
    selfAddr: String,
    primaryRaw: String,
    handles: Map<String, String>,
): List<String> {
    val seen = buildSet {
        selfAddr.trim().lowercase().takeIf { it.isNotEmpty() }?.let(::add)
        mailAddresses(primaryRaw).forEach { addr ->
            add(addr.lowercase())
            add(preferredMailRecipient(addr, handles).lowercase())
        }
    }.toMutableSet()
    return buildList {
        for (addr in candidates) {
            val trimmed = addr.trim()
            if (trimmed.isEmpty()) continue
            val norm = trimmed.lowercase()
            val preferred = preferredMailRecipient(trimmed, handles)
            val prefNorm = preferred.lowercase()
            if (norm !in seen && prefNorm !in seen) {
                seen.add(norm)
                seen.add(prefNorm)
                add(preferred)
            }
        }
    }
}

internal fun privacyAlias(address: String): Boolean {
    val local = address.lowercase().takeIf { it.endsWith("@dmsg.net") }?.substringBefore('@')?.substringBefore('+') ?: return false
    return '-' in local || '.' in local
}

internal fun externalMailRecipient(address: String, from: String): Boolean =
    '@' in address && !address.startsWith('@') &&
        (!address.endsWith("@dmsg.net", ignoreCase = true) || privacyAlias(address) || privacyAlias(from))

internal fun replyIdentity(raw: String?): String {
    val address = raw?.trim()?.lowercase()?.takeIf(::validMailbox) ?: return ""
    return if (privacyAlias(address)) address.substringBefore('@').substringBefore('+') + "@dmsg.net" else address
}

internal data class MailComposition(
    val to: String = "",
    val cc: String = "",
    val from: String = "",
    val subject: String = "",
    val body: String = "",
    val key: String = "to:" + to,
    val inReplyTo: String? = null,
    val threadId: String? = null,
)

internal data class MailDraft(
    val from: String = "",
    val to: String = "",
    val cc: String = "",
    val bcc: String = "",
    val subject: String = "",
    val body: String = "",
    val bodyFormat: String = "plain",
    val attachments: List<EmailLibraryAttachment> = emptyList(),
    val expiryDays: Int = 7,
    val uncertain: Boolean = false,
    val checkedSent: Boolean = false,
)

private val handlePattern = Regex("[a-zA-Z0-9][a-zA-Z0-9_]{0,18}")

internal fun validMailRecipient(value: String): Boolean = when {
    value.startsWith('@') -> handlePattern.matches(value.drop(1))
    '@' in value -> {
        if (!validMailbox(value)) {
            false
        } else {
            val lower = value.lowercase()
            if (lower.endsWith("@dmsg.net")) {
                val base = lower.removeSuffix("@dmsg.net").substringBefore('+')
                if ('-' !in base && '.' !in base) validAccount(base) || handlePattern.matches(base)
                else true
            } else {
                true
            }
        }
    }
    else -> validAccount(value.lowercase())
}
