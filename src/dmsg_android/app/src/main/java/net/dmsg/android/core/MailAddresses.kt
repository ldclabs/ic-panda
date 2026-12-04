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
    val attachments: List<EmailLibraryAttachment> = emptyList(),
    val expiryDays: Int = 7,
    val uncertain: Boolean = false,
    val checkedSent: Boolean = false,
)

private val handlePattern = Regex("[a-zA-Z0-9][a-zA-Z0-9_]{0,18}")

internal fun validMailRecipient(value: String): Boolean = when {
    value.startsWith('@') -> handlePattern.matches(value.drop(1))
    '@' in value -> validMailbox(value)
    else -> validAccount(value.lowercase()) || handlePattern.matches(value)
}
