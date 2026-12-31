package net.dmsg.android.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.*
import net.dmsg.core.mailRetryDelay

data class EmailSpoofWarningDetail(
    val kind: String,
    val domain: String? = null,
    val sender: String? = null,
    val outerFrom: String? = null,
    val signedFrom: String? = null,
    val recipient: String? = null,
)

data class EmailMailGuardReason(
    val code: String,
    val params: List<String> = emptyList(),
)

enum class EmailCategory(val key: String) {
    PRIMARY("primary"),
    UPDATES("updates"),
    PURCHASES("purchases"),
    PROMOTIONS("promotions"),
    SOCIAL("social"),
    FORUMS("forums");

    companion object {
        val OPTIONAL: List<EmailCategory> = listOf(UPDATES, PURCHASES, PROMOTIONS, SOCIAL, FORUMS)
        fun fromKey(raw: String?): EmailCategory? = entries.firstOrNull { it.key == raw }
    }
}

data class EmailCategoryCount(
    val total: Int = 0,
    val unread: Int = 0,
)

data class EmailCategoryRule(
    val sender: String,
    val category: EmailCategory,
    val updatedAt: ULong = 0uL,
)

data class EmailCategoryConfig(
    val enabled: Boolean = true,
    val enabledCategories: List<EmailCategory> = EmailCategory.entries,
    val rules: List<EmailCategoryRule> = emptyList(),
)

data class EmailGuardConfig(
    val foldSuspectedSpam: Boolean = true,
    val learnedSpam: Int = 0,
    val learnedHam: Int = 0,
    val learnedFeatures: Int = 0,
    val resetEpoch: Int = 0,
)

data class EmailMailGuard(
    val phishingLevel: String = "none",
    val phishingScore: Int = 0,
    val reasons: List<EmailMailGuardReason> = emptyList(),
    val spamFlagged: Boolean = false,
    val spamProbabilityBps: Int = 0,
    val protectedKnownOrTransactional: Boolean = false,
    val category: String? = null,
    val categoryConfidenceBps: Int? = null,
    val userVerdict: String? = null,
) {
    val hasPhishingWarning: Boolean
        get() = userVerdict != "not_spam" && (phishingLevel == "high" || phishingLevel == "medium")

    val isSuspectedSpam: Boolean
        get() = userVerdict != "not_spam" && (userVerdict == "spam" || spamFlagged)
}

data class PartitionedEmails(
    val primary: List<EmailSummary>,
    val folded: List<EmailSummary>,
    val expandSpam: Boolean,
    val displayed: List<EmailSummary>,
)

/**
 * Rows in the order shown: ordinary mail first, then suspected spam in a group of its own. While that
 * group is collapsed, its open and chosen rows stay in view among the others. Once it is open every row
 * keeps its place, so choosing one does not move it away from the finger.
 */
fun partitionSuspectedSpam(
    items: List<EmailSummary>,
    foldActive: Boolean,
    showSuspectedSpam: Boolean,
    selectedId: String?,
    selection: Set<String>,
): PartitionedEmails {
    if (!foldActive) {
        return PartitionedEmails(primary = items, folded = emptyList(), expandSpam = false, displayed = items)
    }
    val expandSpam = showSuspectedSpam || items.all { it.isSuspectedSpam }
    val (folded, primary) = items.partition {
        it.isSuspectedSpam && (expandSpam || (it.emailId != selectedId && it.emailId !in selection))
    }
    val displayed = if (expandSpam) primary + folded else primary
    return PartitionedEmails(primary = primary, folded = folded, expandSpam = expandSpam, displayed = displayed)
}

data class EmailAiAttribution(
    val subjectKind: String,
    val delegationRefHex: String? = null,
)

data class EmailStructuredPart(
    val schemaUri: String,
    val contentType: String,
    val originClass: String,
    val intentHint: String? = null,
    val dataB64: String? = null,
    val size: ULong = 0uL,
)

data class EmailSummary(
    val emailId: String,
    val threadId: String? = null,
    val folder: String = "inbox",
    val from: String = "",
    val mailFrom: String? = null,
    val senderAccount: String? = null,
    val to: List<String> = emptyList(),
    val cc: List<String> = emptyList(),
    val rcptTo: String? = null,
    val subject: String = "",
    val snippet: String = "",
    val dateMs: ULong = 0uL,
    val read: Boolean = true,
    val starred: Boolean = false,
    val hasAttachments: Boolean = false,
    val securityTier: String = "external_tls",
    val signatureVerified: Boolean = false,
    val postQuantumSigned: Boolean = false,
    val dmarcPass: Boolean? = null,
    val spoofWarnings: List<String> = emptyList(),
    val spoofWarningDetails: List<EmailSpoofWarningDetail> = emptyList(),
    val legacyBodyUnrecoverable: Boolean = false,
    val sizeBytes: ULong = 0uL,
    val source: String = "",
    val wireFormat: String? = null,
    val isBccCopy: Boolean = false,
    /** External recipients whose mail service returned this sent message. */
    val bounced: List<String> = emptyList(),
    val mailGuard: EmailMailGuard? = null,
    val effectiveCategory: String? = null,
    val rawCategory: String? = null,
    val categorySource: String? = null,
) {
    val outgoing: Boolean get() = source == "sent" || folder == "sent"
    val hasPhishingWarning: Boolean get() = mailGuard?.hasPhishingWarning == true
    val isSuspectedSpam: Boolean get() = mailGuard?.isSuspectedSpam == true
    val hasSecurityWarning: Boolean get() = spoofWarnings.isNotEmpty() || spoofWarningDetails.isNotEmpty() || hasPhishingWarning
    val legacyReceived: Boolean get() = emailId.startsWith("legacy:")
    val legacySent: Boolean get() = emailId.startsWith("legacy-sent:")
    val legacy: Boolean get() = securityTier == "legacy_letter" || legacyReceived || legacySent
    val canGuardFeedback: Boolean get() = !outgoing && !legacy
    val canCategorize: Boolean get() = !outgoing && !legacy && folder != "screener"
    val resolvedCategory: EmailCategory
        get() = EmailCategory.fromKey(effectiveCategory)
            ?: EmailCategory.fromKey(rawCategory)
            ?: EmailCategory.fromKey(mailGuard?.category)
            ?: EmailCategory.PRIMARY
    val categorySenderKey: String?
        get() {
            if (!canCategorize || hasSecurityWarning) return null
            if (source == "dmsg_internal") {
                return senderAccount?.trim()?.lowercase()?.takeIf(String::isNotBlank)
            }
            return (authorMailbox ?: mailFrom)?.trim()?.lowercase()?.takeIf(String::isNotBlank)
        }
    val canMarkRead: Boolean get() = folder != "screener" && !legacySent
    val canArchive: Boolean get() = folder != "screener" && !legacySent
    val canTrash: Boolean get() = folder != "screener" && !legacyReceived && !legacySent && folder != "trash"
    val canStar: Boolean get() = folder != "screener" && !legacyReceived && !legacySent
    val selectable: Boolean get() = folder == "screener" || canMarkRead || canArchive || canTrash
    val authorMailbox: String? get() = from.trim().let { raw ->
        val address = if (raw.endsWith('>')) raw.removeSuffix(">").substringAfterLast('<').trim() else raw
        address.takeIf(::validMailbox)
    }
    val authorName: String? get() = if (authorMailbox != null && '<' in from)
        from.substringBeforeLast('<').trim().trim('"').takeIf(String::isNotBlank) else null
    val replyFrom: String get() = replyIdentity(if (outgoing) from else rcptTo)

    fun displaySender(noRecipientLabel: String, unknownSenderLabel: String): String {
        if (outgoing) {
            val first = to.firstOrNull().orEmpty().trim()
            return first.ifEmpty { noRecipientLabel }
        }
        return from.trim().ifEmpty {
            mailFrom?.trim().orEmpty().ifEmpty {
                senderAccount?.trim().orEmpty().ifEmpty { unknownSenderLabel }
            }
        }
    }

    fun displaySubject(legacyLabel: String, noSubjectLabel: String): String {
        val s = subject.trim()
        if (s.isNotEmpty()) return s
        return if (securityTier == "legacy_letter") legacyLabel else noSubjectLabel
    }
}

data class EmailCounts(
    val automation: MailAutomation? = null,
    val pendingMarks: Int = 0,
    val conflictingMarks: Int = 0,
    val inbox: Int = 0,
    val inboxUnread: Int = 0,
    val screener: Int = 0,
    val sent: Int = 0,
    val archive: Int = 0,
    val trash: Int = 0,
    val categoriesEnabled: Boolean? = null,
    val enabledCategories: List<EmailCategory>? = null,
    val categoryRulesCount: Int = 0,
    val inboxCategories: Map<String, EmailCategoryCount> = emptyMap(),
) {
    val isCategoriesEnabled: Boolean get() = categoriesEnabled != false
    val activeCategories: List<EmailCategory>
        get() {
            val list = enabledCategories
            if (list.isNullOrEmpty()) return EmailCategory.entries
            val set = list.toSet()
            return EmailCategory.entries.filter { it == EmailCategory.PRIMARY || it in set }
        }
    val shouldShowCategoryBar: Boolean
        get() = isCategoriesEnabled && (
            categoryRulesCount > 0 ||
                EmailCategory.OPTIONAL.any { (inboxCategories[it.key]?.total ?: 0) > 0 }
        )

    fun unreadCount(category: EmailCategory): Int = inboxCategories[category.key]?.unread ?: 0
}

data class EmailBatchSkip(
    val emailId: String,
    val reason: String,
)

data class EmailBatchFailure(
    val emailId: String,
    val code: String,
    val message: String,
)

data class EmailBatchReport(
    val requested: Int = 0,
    val succeeded: List<String> = emptyList(),
    val skipped: List<EmailBatchSkip> = emptyList(),
    val failed: List<EmailBatchFailure> = emptyList(),
)

fun parseEmailBatchReport(value: JsonElement): EmailBatchReport {
    val row = value.objectValue()
    return EmailBatchReport(
        requested = row.int("requested"),
        succeeded = row.optionalStrings("succeeded"),
        skipped = row.optionalRows("skipped").mapNotNull { obj ->
            obj.text("email_id")?.let { EmailBatchSkip(it, obj.text("reason") ?: "unsupported_action") }
        },
        failed = row.optionalRows("failed").mapNotNull { obj ->
            obj.text("email_id")?.let { EmailBatchFailure(it, obj.text("code") ?: "ERROR", obj.text("message").orEmpty()) }
        },
    )
}

data class EmailAttachment(
    val filename: String,
    val contentType: String,
    val size: ULong,
    val sha256: String,
    val emailId: String,
    val index: Int,
    val available: Boolean,
)

data class EmailCloudAttachment(
    val filename: String,
    val size: ULong,
    val shareUrl: String,
)

data class EmailDetail(
    val summary: EmailSummary,
    val cc: List<String> = emptyList(),
    val bcc: List<String> = emptyList(),
    val messageId: String? = null,
    val inReplyTo: String? = null,
    val text: String = "",
    val sanitizedHtml: String? = null,
    val blockedRemoteImages: Int = 0,
    val contactImagesAllowed: Boolean = false,
    val attachments: List<EmailAttachment> = emptyList(),
    val cloudAttachments: List<EmailCloudAttachment> = emptyList(),
    val emailKeyGen: UInt? = null,
    val authentication: Map<String, String> = emptyMap(),
    val aiAttribution: EmailAiAttribution? = null,
    val structuredParts: List<EmailStructuredPart> = emptyList(),
    val pqmailSenderPinned: Boolean = false,
    /** Whom the core names for a reply: a Reply-To header, else the author. */
    val replyTo: List<String> = emptyList(),
)

data class EmailSendPlan(
    val deliveryPlanId: String,
    val plaintextRecipients: List<String> = emptyList(),
    val expiredPqmailRecipients: List<String> = emptyList(),
    val conflictedPqmailRecipients: List<String> = emptyList(),
)

data class ScreenerStatus(
    val usedBytes: ULong = 0uL,
    val maxBytes: ULong = 0uL,
    val usedCount: Int = 0,
    val maxCount: Int = 0,
    val ttlDays: Int = 14,
)

data class EmailAliasItem(
    val aliasNorm: String,
    val status: String,
    val outboundEnabled: Boolean,
)

data class EmailDomainMember(
    val localPart: String,
    val memberAccount: String,
    val status: String,
)

data class EmailDomainBindingPrefix(
    val localPart: String,
    val status: String,
)

data class EmailDomainBinding(
    val domainNorm: String,
    val ownerAccount: String,
    val domainStatus: String,
    val reputationSuspended: Boolean = false,
    val outboundEnabled: Boolean = false,
    val prefixes: List<EmailDomainBindingPrefix> = emptyList(),
)

data class EmailDomainItem(
    val domainNorm: String,
    val status: String,
    val catchAll: Boolean,
    val senders: List<String>,
    val outboundEnabled: Boolean,
    val dkimVerifiedAt: ULong? = null,
    val instructions: ClaimedDomainResponse? = null,
    val reputationSuspended: Boolean = false,
    val members: List<EmailDomainMember> = emptyList(),
    val manifestVersion: Int = 0,
) {
    fun canVerifyDns(outboundAllowed: Boolean): Boolean =
        status == "pending_verify" ||
            status == "suspended_dns" ||
            (status == "active_inbound_only" && outboundAllowed && dkimVerifiedAt == null)
}

data class EmailSettings(
    val externalPolicy: String = "external_screener",
    val outboundAllowed: Boolean = false,
    val aliasLimit: Int = 1,
    val aliasAnnualCap: Int = 2,
    val aliasAnnualUsed: Int = 0,
    val domainLimit: Int = 1,
    val domainMemberLimit: Int = 1,
    val domainPrefixLimit: Int = 10,
    val excessAliases: Int = 0,
    val excessDomains: Int = 0,
    val aliases: List<EmailAliasItem> = emptyList(),
    val domains: List<EmailDomainItem> = emptyList(),
    val domainBindings: List<EmailDomainBinding> = emptyList(),
    val inboundTls: String? = null,
)

data class DomainVerifyRecord(
    val host: String,
    val value: String,
)

data class ClaimedDomainResponse(
    val domainNorm: String,
    val verifyTxt: DomainVerifyRecord? = null,
    val mx: List<Pair<Int, String>> = emptyList(),
    val dkim: List<DomainVerifyRecord> = emptyList(),
    val status: String? = null,
    val dkimVerifiedAt: ULong? = null,
)

val EMAIL_NATIVE_ATTACHMENT_LIMIT: ULong = 25uL * 1024uL * 1024uL
val EMAIL_CLOUD_ATTACHMENT_MAX_BYTES: ULong = 100uL * 1024uL * 1024uL
val EMAIL_EXTERNAL_MIME_LIMIT: ULong = 128uL * 1024uL

enum class EmailAttachmentMode { NATIVE, CLOUD }

data class EmailLibraryAttachment(
    val file: String,
    val version: String,
    val name: String,
    val size: ULong,
)

data class EmailAttachmentPlan(
    val modes: List<EmailAttachmentMode>,
    val oversized: List<EmailLibraryAttachment>,
    val cloudCount: Int,
)

fun classifyEmailAttachments(
    items: List<EmailLibraryAttachment>,
    basePayloadBytes: Int,
    hasExternal: Boolean,
): EmailAttachmentPlan {
    val payloadBudget = EMAIL_NATIVE_ATTACHMENT_LIMIT - 16uL * 1024uL
    val modes = ArrayList<EmailAttachmentMode>(items.size)
    val oversized = ArrayList<EmailLibraryAttachment>()
    var nativeRaw = 0uL
    var estimatedPayload = basePayloadBytes.coerceAtLeast(0).toULong()
    fun mimeBytes(n: ULong): ULong {
        val encoded = ((n + 2uL) / 3uL) * 4uL
        return encoded + 2uL * ((encoded + 75uL) / 76uL)
    }
    var externalBytes = 4096uL + mimeBytes(estimatedPayload)
    var cloudCount = 0

    for (item in items) {
        if (item.size > EMAIL_CLOUD_ATTACHMENT_MAX_BYTES) {
            oversized.add(item)
            modes.add(EmailAttachmentMode.CLOUD)
            continue
        }
        if (item.size > EMAIL_NATIVE_ATTACHMENT_LIMIT) {
            modes.add(EmailAttachmentMode.CLOUD)
            cloudCount += 1
            continue
        }
        val encodedCost = ((item.size * 4uL) + 2uL) / 3uL + 512uL
        val fitsNative =
            nativeRaw + item.size <= EMAIL_NATIVE_ATTACHMENT_LIMIT &&
                estimatedPayload + encodedCost <= payloadBudget &&
                (!hasExternal || externalBytes + mimeBytes(item.size) + 512uL <= EMAIL_EXTERNAL_MIME_LIMIT)
        if (fitsNative) {
            externalBytes += mimeBytes(item.size) + 512uL
            nativeRaw += item.size
            estimatedPayload += encodedCost
            modes.add(EmailAttachmentMode.NATIVE)
        } else {
            modes.add(EmailAttachmentMode.CLOUD)
            cloudCount += 1
        }
    }
    return EmailAttachmentPlan(modes = modes, oversized = oversized, cloudCount = cloudCount)
}

data class EmailComposeInput(
    val fromAddress: String? = null,
    val to: List<String>,
    val cc: List<String> = emptyList(),
    val bcc: List<String> = emptyList(),
    val subject: String = "",
    val text: String = "",
    val bodyFormat: String? = null,
    val libraryAttachments: List<EmailLibraryAttachment> = emptyList(),
    val cloudAttachmentExpiresInMs: ULong? = null,
    val inReplyTo: String? = null,
    val threadId: String? = null,
    val confirmSafetyWarnings: Boolean = false,
    val confirmPlaintextRecipients: Boolean = false,
    val resetExpiredPqmailPins: Boolean = false,
    val deliveryPlanId: String? = null,
)

fun encodeEmailComposeInput(input: EmailComposeInput): String = buildJsonObject {
    input.fromAddress?.takeIf { it.isNotBlank() }?.let { put("from_address", it) }
    putJsonArray("to") { input.to.forEach { add(it) } }
    putJsonArray("cc") { input.cc.forEach { add(it) } }
    putJsonArray("bcc") { input.bcc.forEach { add(it) } }
    put("subject", input.subject)
    put("text", input.text)
    input.bodyFormat?.takeIf { it.isNotBlank() }?.let { put("body_format", it) }
    if (input.libraryAttachments.isNotEmpty()) {
        putJsonArray("library_attachments") {
            input.libraryAttachments.forEach { att ->
                add(buildJsonObject {
                    put("file", att.file)
                    att.version.takeIf { it.isNotBlank() }?.let { put("version", it) }
                })
            }
        }
    }
    input.cloudAttachmentExpiresInMs?.let { put("cloud_attachment_expires_in_ms", it.toLong()) }
    input.inReplyTo?.let { put("in_reply_to", it) }
    input.threadId?.let { put("thread_id", it) }
    put("confirm_safety_warnings", input.confirmSafetyWarnings)
    if (input.confirmPlaintextRecipients) put("confirm_plaintext_recipients", true)
    input.deliveryPlanId?.let { put("delivery_plan_id", it) }
    if (input.resetExpiredPqmailPins) put("reset_expired_pqmail_pins", true)
}.toString()

fun formatEmailSizeBytes(bytes: ULong): String {
    val value = bytes.toDouble()
    return when {
        bytes >= 1024uL * 1024uL -> String.format(java.util.Locale.US, "%.1f MiB", value / (1024.0 * 1024.0))
        bytes >= 1024uL -> "${((bytes + 512uL) / 1024uL).coerceAtLeast(1uL)} KiB"
        else -> "$bytes B"
    }
}

fun parseEmailSummary(value: JsonElement): EmailSummary {
    val row = value.objectValue()
    return EmailSummary(
        emailId = row.required("email_id"),
        source = row.text("source").orEmpty(),
        threadId = row.text("thread_id"),
        folder = row.text("folder") ?: "inbox",
        from = row.text("from").orEmpty(),
        mailFrom = row.text("mail_from"),
        senderAccount = row.text("sender_account"),
        to = (row["to"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
        cc = (row["cc"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
        rcptTo = row.text("rcpt_to"),
        subject = row.text("subject").orEmpty(),
        snippet = row.text("snippet").orEmpty(),
        dateMs = row.unsigned("date_ms") ?: 0uL,
        read = row.flag("read", true),
        starred = row.flag("starred", false),
        hasAttachments = row.flag("has_attachments", false),
        securityTier = row.text("security_tier") ?: "external_tls",
        signatureVerified = row.flag("signature_verified", false),
        postQuantumSigned = row.flag("post_quantum_signed", false),
        dmarcPass = (row["dmarc_pass"] as? JsonPrimitive)?.booleanOrNull,
        spoofWarnings = (row["spoof_warnings"] as? JsonArray)?.mapNotNull { item ->
            when (item) {
                is JsonPrimitive -> item.contentOrNull
                is JsonObject -> {
                    val kind = item.text("kind") ?: return@mapNotNull null
                    val detail = item.text("domain") ?: item.text("sender") ?: item.text("actual_address")
                        ?: item.text("outer_from") ?: item.text("recipient")
                    if (detail.isNullOrBlank()) kind else "$kind:$detail"
                }
                else -> null
            }
        }.orEmpty(),
        spoofWarningDetails = (row["spoof_warnings"] as? JsonArray)?.mapNotNull { item ->
            when (item) {
                is JsonPrimitive -> item.contentOrNull?.let { EmailSpoofWarningDetail(kind = it) }
                is JsonObject -> item.text("kind")?.let { kind ->
                    EmailSpoofWarningDetail(
                        kind = kind,
                        domain = item.text("domain"),
                        sender = item.text("sender"),
                        outerFrom = item.text("outer_from"),
                        signedFrom = item.text("signed_from"),
                        recipient = item.text("recipient"),
                    )
                }
                else -> null
            }
        }.orEmpty(),
        legacyBodyUnrecoverable = row.flag("legacy_body_unrecoverable", false),
        sizeBytes = row.unsigned("bytes") ?: row.unsigned("size_bytes") ?: 0uL,
        wireFormat = row.text("wire_format"),
        isBccCopy = row.flag("is_bcc_copy", false),
        bounced = (row["bounced"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.orEmpty(),
        mailGuard = (row["mail_guard"] as? JsonObject)?.let(::parseEmailMailGuard),
        effectiveCategory = row.text("effective_category"),
        rawCategory = row.text("raw_category"),
        categorySource = row.text("category_source"),
    )
}

fun parseEmailMailGuard(obj: JsonObject): EmailMailGuard {
    val phishing = obj["phishing"] as? JsonObject
    val spam = obj["spam"] as? JsonObject
    val categoryObj = obj["category"] as? JsonObject
    val reasons = (phishing?.get("reasons") as? JsonArray).orEmpty().mapNotNull { item ->
        val r = item as? JsonObject ?: return@mapNotNull null
        r.text("code")?.let { code ->
            val params = (r["params"] as? JsonArray)
                ?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }
                .orEmpty()
            EmailMailGuardReason(code = code, params = params)
        }
    }
    return EmailMailGuard(
        phishingLevel = phishing?.text("level") ?: "none",
        phishingScore = phishing?.int("score") ?: 0,
        reasons = reasons,
        spamFlagged = spam?.flag("flagged", false) ?: false,
        spamProbabilityBps = spam?.int("probability_bps") ?: 0,
        protectedKnownOrTransactional = spam?.flag("protected_known_or_transactional", false) ?: false,
        category = categoryObj?.text("category"),
        categoryConfidenceBps = categoryObj?.get("confidence_bps")?.let { (it as? JsonPrimitive)?.intOrNull },
        userVerdict = obj.text("user_verdict"),
    )
}

fun parseEmailSummaries(value: JsonElement): List<EmailSummary> =
    value.arrayRows().map(::parseEmailSummary)

fun parseEmailSearchSummaries(value: JsonElement): List<EmailSummary> =
    value.arrayRows().map { row -> parseEmailSummary(row["summary"] ?: row) }

data class EmailSendResult(
    /** The dMsg recipients who refused the message, named as the sender knows them. */
    val undelivered: List<String> = emptyList(),
    /** No answer yet; the outbox settles it. */
    val pending: Boolean = false,
)

fun parseEmailSendResult(value: JsonElement): EmailSendResult {
    val row = value as? JsonObject ?: return EmailSendResult()
    return EmailSendResult(
        undelivered = (row["undelivered"] as? JsonArray)?.mapNotNull { item ->
            (item as? JsonObject)?.let { it.text("name") ?: it.text("recipient") }
        }.orEmpty(),
        pending = row.flag("pending", false),
    )
}

fun parseEmailCounts(value: JsonElement): EmailCounts = value.objectValue().let { row ->
    val enabledCats = (row["enabled_categories"] as? JsonArray)
        ?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.let(EmailCategory::fromKey) }
        ?.takeIf { it.isNotEmpty() }
        ?.let { parsed ->
            val set = parsed.toSet()
            EmailCategory.entries.filter { it == EmailCategory.PRIMARY || it in set }
        }
    val byCat = (row["inbox_categories"] as? JsonObject)?.mapNotNull { (k, v) ->
        val obj = v as? JsonObject ?: return@mapNotNull null
        k to EmailCategoryCount(total = obj.int("total"), unread = obj.int("unread"))
    }?.toMap().orEmpty()
    EmailCounts(
        automation = row.objOrNull("automation")?.let(::parseMailAutomation),
        pendingMarks = row.int("pending_marks"),
        conflictingMarks = row.int("conflicting_marks"),
        inbox = row.int("inbox"),
        inboxUnread = row.int("inbox_unread"),
        screener = row.int("screener"),
        sent = row.int("sent"),
        archive = row.int("archive"),
        trash = row.int("trash"),
        categoriesEnabled = (row["categories_enabled"] as? JsonPrimitive)?.booleanOrNull,
        enabledCategories = enabledCats,
        categoryRulesCount = row.int("category_rules_count"),
        inboxCategories = byCat,
    )
}

fun parseEmailCategoryConfig(value: JsonElement): EmailCategoryConfig = value.objectValue().let { row ->
    val enabledCats = (row["enabled_categories"] as? JsonArray)
        ?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull?.let(EmailCategory::fromKey) }
        ?.takeIf { it.isNotEmpty() }
        ?.let { parsed ->
            val set = parsed.toSet()
            EmailCategory.entries.filter { it == EmailCategory.PRIMARY || it in set }
        } ?: EmailCategory.entries
    val rules = row.optionalRows("rules").mapNotNull { obj ->
        val sender = obj.text("sender")?.takeIf(String::isNotBlank) ?: return@mapNotNull null
        val cat = EmailCategory.fromKey(obj.text("category")) ?: EmailCategory.PRIMARY
        EmailCategoryRule(sender = sender, category = cat, updatedAt = obj.unsigned("updated_at") ?: 0uL)
    }
    EmailCategoryConfig(
        enabled = row.flag("enabled", true),
        enabledCategories = enabledCats,
        rules = rules,
    )
}

fun parseEmailGuardConfig(value: JsonElement): EmailGuardConfig = value.objectValue().let { row ->
    EmailGuardConfig(
        foldSuspectedSpam = row.flag("fold_suspected_spam", true),
        learnedSpam = row.int("learned_spam"),
        learnedHam = row.int("learned_ham"),
        learnedFeatures = row.int("learned_features"),
        resetEpoch = row.int("reset_epoch"),
    )
}

fun parseEmailDetail(value: JsonElement): EmailDetail {
    val row = value.objectValue()
    val summary = parseEmailSummary(row["summary"] ?: error("INTEGRITY_FAILED"))
    val availableFlags = (row["attachment_available"] as? JsonArray)?.map {
        (it as? JsonPrimitive)?.booleanOrNull == true
    }
    val attachments = (row["attachments"] as? JsonArray).orEmpty().mapIndexed { index, item ->
        val obj = item.objectValue()
        EmailAttachment(
            filename = obj.text("filename").orEmpty(),
            contentType = obj.text("content_type").orEmpty(),
            size = obj.unsigned("size") ?: 0uL,
            sha256 = obj.text("sha256").orEmpty(),
            emailId = summary.emailId,
            index = index,
            available = availableFlags?.getOrNull(index) == true,
        )
    }
    val cloudAttachments = (row["cloud_attachments"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        EmailCloudAttachment(
            filename = obj.text("filename").orEmpty(),
            size = obj.unsigned("size") ?: 0uL,
            shareUrl = obj.text("share_url").orEmpty(),
        )
    }
    val aiAttribution = (row["ai_attribution"] as? JsonObject)?.let { obj ->
        obj.text("subject_kind")?.let { kind ->
            EmailAiAttribution(
                subjectKind = kind,
                delegationRefHex = obj.text("delegation_ref_hex"),
            )
        }
    }
    val structuredParts = (row["structured_parts"] as? JsonArray).orEmpty().mapNotNull { item ->
        val obj = item as? JsonObject ?: return@mapNotNull null
        EmailStructuredPart(
            schemaUri = obj.text("schema_uri").orEmpty(),
            contentType = obj.text("content_type").orEmpty(),
            originClass = obj.text("origin_class").orEmpty(),
            intentHint = obj.text("intent_hint"),
            dataB64 = obj.text("data_b64"),
            size = obj.unsigned("size") ?: 0uL,
        )
    }
    return EmailDetail(
        summary = summary,
        cc = (row["cc"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
        bcc = (row["bcc"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
        messageId = row.text("message_id"),
        inReplyTo = row.text("in_reply_to"),
        text = row.text("text").orEmpty(),
        // Core escapes tag attributes. Empty tables and blocked image spacers
        // should leave the plain-text alternative visible.
        sanitizedHtml = row.text("sanitized_html")?.takeIf { html ->
            "<img " in html || html.splitToSequence('>').any { part ->
                part.substringBefore('<').replace("&nbsp;", "").any { !it.isWhitespace() && it != '\u200b' && it != '\ufeff' }
            }
        },
        contactImagesAllowed = row.flag("contact_images_allowed"),
        blockedRemoteImages = (row.unsigned("blocked_remote_images") ?: 0uL).toInt(),
        attachments = attachments,
        cloudAttachments = cloudAttachments,
        authentication = (row["auth_results"] as? JsonObject)?.let { results ->
            listOf("spf", "dkim", "dmarc").mapNotNull { key -> results.text(key)?.let { key.uppercase() to it } }.toMap()
        }.orEmpty(),
        emailKeyGen = row.unsigned("email_key_gen")?.toUInt(),
        aiAttribution = aiAttribution,
        structuredParts = structuredParts,
        pqmailSenderPinned = row.flag("pqmail_sender_pinned", false),
        replyTo = (row["reply_to"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.orEmpty(),
    )
}

fun parseScreenerStatus(value: JsonElement): ScreenerStatus {
    val row = value.objectValue()
    val ttlDays = row.unsigned("ttl_ms")?.let { ms ->
        ((ms / 86_400_000uL).toInt()).coerceAtLeast(1)
    } ?: (row.unsigned("ttl_days") ?: 14uL).toInt()
    return ScreenerStatus(
        usedBytes = row.unsigned("used_bytes") ?: 0uL,
        maxBytes = row.unsigned("max_bytes") ?: 0uL,
        usedCount = (row.unsigned("used_count") ?: 0uL).toInt(),
        maxCount = (row.unsigned("max_count") ?: 0uL).toInt(),
        ttlDays = ttlDays,
    )
}

fun parseEmailSettings(value: JsonElement): EmailSettings {
    val row = value.objectValue()
    val aliases = (row["aliases"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        EmailAliasItem(
            aliasNorm = obj.required("alias_norm"),
            status = obj.text("status") ?: "active",
            outboundEnabled = obj.flag("outbound_enabled", false),
        )
    }
    val domains = (row["domains"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        val members = (obj["members"] as? JsonArray).orEmpty().mapNotNull { entry ->
            val m = entry as? JsonObject ?: return@mapNotNull null
            val local = m.text("local_part") ?: return@mapNotNull null
            val member = m.text("member_account") ?: return@mapNotNull null
            EmailDomainMember(
                localPart = local,
                memberAccount = member,
                status = m.text("status") ?: "active",
            )
        }
        EmailDomainItem(
            domainNorm = obj.required("domain_norm"),
            instructions = if (obj["dns_records"] is JsonObject) parseClaimedDomain(obj) else null,
            status = obj.text("status") ?: "pending_verify",
            catchAll = obj.flag("catch_all", false),
            senders = (obj["senders"] as? JsonArray)?.mapNotNull { (it as? JsonPrimitive)?.content }.orEmpty(),
            outboundEnabled = obj.flag("outbound_enabled", false),
            dkimVerifiedAt = obj.unsigned("dkim_verified_at"),
            reputationSuspended = obj.flag("reputation_suspended", false),
            members = members,
            manifestVersion = (obj.unsigned("manifest_version") ?: 0uL).toInt(),
        )
    }
    val domainBindings = (row["domain_bindings"] as? JsonArray).orEmpty().mapNotNull { item ->
        val obj = item as? JsonObject ?: return@mapNotNull null
        val domainNorm = obj.text("domain_norm") ?: return@mapNotNull null
        val ownerAccount = obj.text("owner_account") ?: return@mapNotNull null
        val prefixes = (obj["prefixes"] as? JsonArray).orEmpty().mapNotNull { pItem ->
            val p = pItem as? JsonObject ?: return@mapNotNull null
            val local = p.text("local_part") ?: return@mapNotNull null
            EmailDomainBindingPrefix(
                localPart = local,
                status = p.text("status") ?: "pending_accept",
            )
        }
        EmailDomainBinding(
            domainNorm = domainNorm,
            ownerAccount = ownerAccount,
            domainStatus = obj.text("domain_status") ?: "active_inbound_only",
            reputationSuspended = obj.flag("reputation_suspended", false),
            outboundEnabled = obj.flag("outbound_enabled", false),
            prefixes = prefixes,
        )
    }
    return EmailSettings(
        inboundTls = row.text("inbound_tls"),
        externalPolicy = row.text("external_policy") ?: "external_screener",
        outboundAllowed = row.flag("outbound_allowed", false),
        aliasLimit = (row.unsigned("alias_limit") ?: 1uL).toInt(),
        aliasAnnualCap = (row.unsigned("alias_annual_cap") ?: 2uL).toInt(),
        aliasAnnualUsed = (row.unsigned("alias_annual_used") ?: 0uL).toInt(),
        domainLimit = (row.unsigned("domain_limit") ?: 1uL).toInt(),
        domainMemberLimit = (row.unsigned("domain_member_limit") ?: 1uL).toInt(),
        domainPrefixLimit = (row.unsigned("domain_prefix_limit") ?: 10uL).toInt(),
        excessAliases = (row.unsigned("excess_aliases") ?: 0uL).toInt(),
        excessDomains = (row.unsigned("excess_domains") ?: 0uL).toInt(),
        aliases = aliases,
        domains = domains,
        domainBindings = domainBindings,
    )
}

fun parseClaimedDomain(value: JsonElement): ClaimedDomainResponse {
    val row = value.objectValue()
    val records = row["dns_records"] as? JsonObject
    val verify = (records?.get("verify_txt") as? JsonObject)?.let {
        DomainVerifyRecord(
            host = it.text("host").orEmpty(),
            value = it.text("value").orEmpty(),
        )
    }
    return ClaimedDomainResponse(
        domainNorm = row.required("domain_norm"),
        verifyTxt = verify,
        mx = (records?.get("mx") as? JsonArray).orEmpty().map { it.objectValue() }.mapNotNull { mx ->
            val host = mx.text("host") ?: return@mapNotNull null
            mx.unsigned("priority")?.toInt()?.let { it to host }
        },
        dkim = (records?.get("dkim") as? JsonArray).orEmpty().map { it.objectValue() }.mapNotNull { rec ->
            val host = rec.text("host")?.takeIf { it.isNotEmpty() } ?: return@mapNotNull null
            val target = rec.text("value")?.takeIf { it.isNotEmpty() } ?: return@mapNotNull null
            DomainVerifyRecord(host = host, value = target)
        },
        status = row.text("status"),
        dkimVerifiedAt = row.unsigned("dkim_verified_at"),
    )
}

data class EmailKeyPublication(val status: String, val generation: ULong?, val canPublish: Boolean)

fun canQueueEmail(input: EmailComposeInput): Boolean =
    input.fromAddress.isNullOrBlank() && input.to.size == 1 && input.cc.isEmpty() && input.bcc.isEmpty() &&
        input.to.single().lowercase().matches(Regex("[0-9a-v]{19}[0g](@dmsg[.]net)?")) &&
        input.cloudAttachmentExpiresInMs == null && !input.resetExpiredPqmailPins && !input.confirmSafetyWarnings &&
        !input.confirmPlaintextRecipients && input.libraryAttachments.all { it.version.isNotBlank() }

private const val PAGE = 100u

/** Receive every page. Returns whether the mailbox has something new to show. */
internal suspend fun receiveMail(core: net.dmsg.core.MobileEngine): Boolean {
    var changed = false
    do {
        val report = core.emailsSync().decode().objectValue()
        changed = changed || report.flag("changed")
    } while (report.flag("more"))
    return changed
}

/** The category a list is limited to. Only the Inbox has one, and not while searching. */
internal fun shownEmailCategory(folder: String, query: String, category: String?): String? =
    category.takeIf { folder == "inbox" && query.isBlank() }

class EmailCoordinator(private val client: ClientController, scope: CoroutineScope) {
    private val markTurn = kotlinx.coroutines.sync.Mutex()
    private val pending = MutableStateFlow<List<PendingWork>>(emptyList())

    /** Mail, marks, channel messages and contact rules that have not left this device or wait for the person. */
    val pendingWork = pending.asStateFlow()

    fun readPending() {
        client.perform({ parsePendingWork(it.pendingWork().decode()) }, key = "email:pending", replace = true, quiet = true, refreshSession = false) { pending.value = it }
    }

    /** Records the decision; the mailbox's own pass carries it out. */
    fun jobAction(id: String, action: String) {
        if (action == "edit") {
            editors.returnToDraft(id) { browse() }
            return
        }
        client.perform({ if (action == "cancel") it.emailCancelQueued(id) else it.emailJobAction(id, action) }, key = "email:job:$id") {
            browse()
            runMail()
        }
    }

    internal fun checkQueue(input: EmailComposeInput, onError: (String) -> Unit, proceed: (Boolean) -> Unit) {
        if (counts.value.automation?.send != true || !canQueueEmail(input)) return proceed(false)
        client.perform({ it.emailCanQueue(encodeEmailComposeInput(input)) },
            key = "email:preflight", quiet = true, onError = onError, apply = proceed)
    }

    internal fun queue(key: String, draft: MailDraft, input: EmailComposeInput, onError: (String) -> Unit, onDone: () -> Unit) {
        val revision = editors.prepareSubmission(key, draft) ?: return onError("VERSION_CONFLICT")
        val checkpoint = editors.pending()
        val writes = editors.writer
        client.perform({ core ->
            if (checkpoint != null) writes.save(core, checkpoint)
            core.emailQueue(encodeEmailComposeInput(input), key, revision)
        }, key = "email:send", quiet = true, onError = onError) {
            editors.consumed(key, revision)
            browse()
            runMail()
            onDone()
        }
    }

    val emails = ReadStore<List<EmailSummary>>()
    val detail = ReadStore<EmailDetail>()
    val thread = ReadStore<List<EmailSummary>>()
    val settings = ReadStore<EmailSettings>()
    val keyPublication = ReadStore<EmailKeyPublication>()
    val categoryConfig = ReadStore<EmailCategoryConfig>()
    val guardConfig = ReadStore<EmailGuardConfig>()

    private val countsValue = MutableStateFlow(EmailCounts())
    val counts = countsValue.asStateFlow()

    private val pool = ReadStore<ScreenerStatus>()
    private val screenerValue = MutableStateFlow<ScreenerStatus?>(null)
    val screenerStatus = screenerValue.asStateFlow()

    internal var lastFolder = "inbox"
        private set
    internal var lastCategory: String? = null
        private set
    internal var lastQuery = ""
        private set
    private var syncAgain = false
    private var everythingAgain = false
    private var failures = 0
    private val receiveRetry = ReceiveRetry(scope)
    private val runDue = DueTimer(scope)
    private var pageSize = PAGE
    private val moreValue = MutableStateFlow(false)
    val hasMore = moreValue.asStateFlow()
    internal val editors = MailEditorStore(client)
    internal val claimedDomains = mutableMapOf<String, ClaimedDomainResponse>()

    /** [requested]: the person asked, so nothing waits for its next automatic time. */
    fun browse(
        folder: String = lastFolder,
        query: String = lastQuery,
        category: String? = lastCategory,
        syncRemote: Boolean = false,
        requested: Boolean = false,
    ) {
        readPending()
        val effectiveCategory = shownEmailCategory(folder, query, category)
        val same = folder == lastFolder && query == lastQuery &&
            effectiveCategory == shownEmailCategory(lastFolder, lastQuery, lastCategory)
        if (!same) pageSize = PAGE
        val limit = pageSize
        val request = emails.begin(keep = same)
        lastFolder = folder
        if (folder == "inbox" && query.isBlank()) lastCategory = category
        lastQuery = query
        client.perform({ core ->
            val list = if (query.isBlank()) {
                parseEmailSummaries(core.emailsListFiltered(folder, effectiveCategory, limit + 1u).decode())
            } else {
                parseEmailSearchSummaries(core.emailsSearch(query.trim(), folder, limit + 1u).decode())
            }
            list to parseEmailCounts(core.emailCounts().decode())
        }, key = "email:browse", replace = true, quiet = true, refreshSession = false, onError = { emails.fail(request, it) }) { (list, counts) ->
            if (emails.accept(request, list.take(limit.toInt()))) {
                countsValue.value = counts
                moreValue.value = list.size > limit.toInt()
            }
        }
        if (syncRemote) syncRemote(early = requested, everything = requested)
        if (folder == "screener") client.display("email-screener", pool, ::parseScreenerStatus) { screenerValue.value = it }
    }

    fun more() {
        if (!moreValue.value || client.isWorking("email:browse")) return
        pageSize += PAGE
        browse()
    }

    /**
     * Receives every page without flashing the current view; coalesces concurrent triggers. What was
     * received shows also when a later page failed, and then the mailbox's own work runs.
     */
    fun syncRemote(early: Boolean = false, everything: Boolean = false) {
        // A failed read tries again by itself. A cooldown the relay asked for stays.
        if (receiveRetry.waits(early) { syncRemote() }) {
            if (everything) runMail(everything = true)
            return
        }
        if (client.isWorking("email:sync")) {
            syncAgain = true
            everythingAgain = everythingAgain || everything
            return
        }
        client.perform({ receiveMail(it) }, key = "email:sync", quiet = true, onError = { code ->
            syncError.value = code
            failures++
            settled(changed = true, everything = everything)
            mailRetryDelay(code, failures.toUInt())?.let { wait ->
                receiveRetry.failed(wait, cooldown = code == "SYNC_BUSY") { syncRemote() }
            }
        }) { changed ->
            syncError.value = null
            failures = 0
            settled(changed, everything)
        }
    }

    private fun settled(changed: Boolean, everything: Boolean) {
        if (changed) {
            browse()
            client.notices.refresh()
        }
        val again = syncAgain
        val all = everything || everythingAgain
        syncAgain = false
        everythingAgain = false
        runMail(all)
        if (again && syncError.value == null) syncRemote()
    }

    /**
     * Sends marks, queued mail and Sent copies and fetches recent bodies. While automatic sync is off or
     * paused, only what the person asked for goes, unless the person asked for [everything]. Calls may
     * overlap: a lane already running takes the new request itself.
     */
    fun runMail(everything: Boolean = false) {
        val automatic = client.synchronization.running
        client.perform({ it.emailsRun(automatic || everything) }, quiet = true, refreshSession = false) { pass ->
            if (pass.changed) {
                browse()
                client.notices.refresh()
            }
            if (automatic) runDue.wait(pass.due) { runMail() }
        }
    }

    internal val syncError = MutableStateFlow<String?>(null)

    fun loadThread(emailId: String) = client.read(
        thread, "email:thread", keep = thread.value()?.any { it.emailId == emailId } == true,
        work = { core -> parseEmailSummaries(core.emailThread(emailId).decode()) },
    )

    fun loadDetail(emailId: String, allowRemoteImages: Boolean = false, markRead: Boolean = false) = client.read(
        detail, "email:detail", keep = detail.value()?.summary?.emailId == emailId,
        work = { core -> parseEmailDetail(core.emailReaderView(emailId, allowRemoteImages).decode()) },
    ) { loaded ->
        if (markRead && !loaded.summary.read && loaded.summary.canMarkRead && loaded.summary.folder == "inbox") {
            mark(emailId, read = true)
        }
    }

    /** Plans delivery security groups, surfacing expired or conflicted PQMail pins before send. */
    fun planSend(input: EmailComposeInput, onError: (String) -> Unit, onDone: (EmailSendPlan) -> Unit) {
        client.perform({ core ->
            val plan = core.emailPlanSendJson(encodeEmailComposeInput(input)).decode().objectValue()
            EmailSendPlan(
                deliveryPlanId = plan.required("delivery_plan_id"),
                plaintextRecipients = if (plan.requiredFlag("requires_plaintext_confirmation")) {
                    plan.strings("plaintext_smtp")
                } else {
                    emptyList()
                },
                expiredPqmailRecipients = (plan["expired_pqmail"] as? JsonArray)
                    ?.mapNotNull { (it as? JsonPrimitive)?.content }
                    .orEmpty(),
                conflictedPqmailRecipients = (plan["conflicted_pqmail"] as? JsonArray)
                    ?.mapNotNull { (it as? JsonPrimitive)?.content }
                    .orEmpty(),
            )
        }, key = "email:plan-send", quiet = true, refreshSession = false, onError = onError) { onDone(it) }
    }

    fun forgetPqmailPin(address: String, onDone: () -> Unit = {}) {
        client.perform({ core ->
            core.emailPqmailForgetPin(address)
        }, key = "email:pqmail-forget-pin") {
            detail.value()?.summary?.emailId?.let { id -> loadDetail(id) }
            onDone()
        }
    }

    fun guardFeedback(emailId: String, verdict: String, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseEmailMailGuard(core.emailGuardFeedback(emailId, verdict).decode().objectValue())
        }, key = "email:guard:$emailId") { updated ->
            browse(lastFolder, lastQuery, syncRemote = false)
            detail.value()?.takeIf { it.summary.emailId == emailId }?.let { current ->
                detail.accept(detail.begin(), current.copy(summary = current.summary.copy(mailGuard = updated)))
            }
            onDone()
        }
    }

    fun setCategory(emailId: String, category: String?, onDone: (EmailSummary) -> Unit = {}) {
        client.perform({ core ->
            parseEmailSummary(core.emailCategorySet(emailId, category).decode())
        }, key = "email:category:$emailId") { updated ->
            browse(lastFolder, lastQuery, syncRemote = false)
            detail.value()?.takeIf { it.summary.emailId == emailId }?.let { current ->
                detail.accept(detail.begin(), current.copy(summary = updated))
            }
            onDone(updated)
        }
    }

    fun setCategoryBatch(
        emailIds: List<String>,
        category: String?,
        onDone: (EmailBatchReport) -> Unit = {},
    ) {
        if (emailIds.isEmpty()) return
        client.perform({ core ->
            parseEmailBatchReport(core.emailCategorySetBatch(emailIds, category).decode())
        }, key = "email:batch") { report ->
            browse(lastFolder, lastQuery, syncRemote = false)
            onDone(report)
        }
    }

    fun loadCategoryConfig() = client.read(
        categoryConfig, "email:category-config", keep = categoryConfig.value() != null,
        work = { core -> parseEmailCategoryConfig(core.emailCategoryConfig().decode()) },
    )

    fun updateCategoryConfig(
        enabled: Boolean? = null,
        enabledCategories: List<String>? = null,
        onDone: () -> Unit = {},
    ) {
        client.perform({ core ->
            parseEmailCategoryConfig(core.updateEmailCategoryConfig(enabled, enabledCategories).decode())
        }, key = "email:category-config") { updated ->
            categoryConfig.accept(categoryConfig.begin(keep = true), updated)
            browse(lastFolder, lastQuery, syncRemote = false)
            onDone()
        }
    }

    fun setCategoryRule(sender: String, category: String, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseEmailCategoryConfig(core.emailCategoryRuleSet(sender, category).decode())
        }, key = "email:category-rules") { updated ->
            categoryConfig.accept(categoryConfig.begin(keep = true), updated)
            browse(lastFolder, lastQuery, syncRemote = false)
            onDone()
        }
    }

    fun removeCategoryRule(sender: String, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseEmailCategoryConfig(core.emailCategoryRuleRemove(sender).decode())
        }, key = "email:category-rules") { updated ->
            categoryConfig.accept(categoryConfig.begin(keep = true), updated)
            browse(lastFolder, lastQuery, syncRemote = false)
            onDone()
        }
    }

    fun loadGuardConfig() = client.read(
        guardConfig, "email:guard-config", keep = guardConfig.value() != null,
        work = { core -> parseEmailGuardConfig(core.emailGuardConfig().decode()) },
    )

    fun updateGuardConfig(
        foldSuspectedSpam: Boolean? = null,
        resetLearned: Boolean = false,
        onDone: () -> Unit = {},
    ) {
        client.perform({ core ->
            parseEmailGuardConfig(core.updateEmailGuardConfig(foldSuspectedSpam, resetLearned).decode())
        }, key = "email:guard-config") { updated ->
            guardConfig.accept(guardConfig.begin(keep = true), updated)
            browse(lastFolder, lastQuery, syncRemote = false)
            onDone()
        }
    }

    fun forgetPqmailPins(
        addresses: List<String>,
        onError: (String) -> Unit = {},
        onDone: () -> Unit = {},
    ) {
        if (addresses.isEmpty()) {
            onDone()
            return
        }
        client.perform({ core ->
            addresses.forEach { core.emailPqmailForgetPin(it) }
        }, key = "email:pqmail-forget-pin", quiet = true, onError = onError) {
            detail.value()?.summary?.emailId?.let { id -> loadDetail(id) }
            onDone()
        }
    }

    fun send(input: EmailComposeInput, onError: (String) -> Unit = {}, onDone: (EmailSendResult) -> Unit) {
        val checkpoint = editors.pending()
        val writes = editors.writer
        client.perform({ core ->
            if (checkpoint != null) writes.save(core, checkpoint)
            parseEmailSendResult(core.emailSendJson(encodeEmailComposeInput(input)).decode())
        }, key = "email:send", quiet = true, onError = { code ->
            if (code == "EXECUTION_UNKNOWN") runMail()
            onError(code)
        }) { result ->
            browse()
            // The Sent copy follows by itself.
            runMail()
            onDone(result)
        }
    }

    fun mark(emailId: String, folder: String? = null, read: Boolean? = null, starred: Boolean? = null, onDone: () -> Unit = {}) {
        if (client.state.value.session != null) {
            emails.value()?.let { current ->
                val idx = current.indexOfFirst { it.emailId == emailId }
                if (idx >= 0) {
                    val item = current[idx]
                    val target = if (folder == "inbox" && item.outgoing) "sent" else folder
                    val updated = if (target != null && lastFolder != "all" && target != lastFolder) {
                        current.filterNot { it.emailId == emailId }
                    } else {
                        current.toMutableList().apply {
                            set(idx, item.copy(
                                folder = target ?: item.folder,
                                read = read ?: item.read,
                                starred = starred ?: item.starred,
                            ))
                        }
                    }
                    emails.accept(emails.begin(keep = true), updated)
                }
            }
        }
        client.perform({ core ->
            core.emailMark(emailId, folder, read, starred)
        }, serial = markTurn, onError = {
            browse(lastFolder, lastQuery, syncRemote = false)
        }) {
            browse(lastFolder, lastQuery, syncRemote = false)
            runMail()
            client.notices.refresh()
            detail.value()?.takeIf { it.summary.emailId == emailId }?.let { current ->
                val summary = current.summary
                val target = if (folder == "inbox" && summary.outgoing) "sent" else folder
                detail.accept(detail.begin(), current.copy(summary = summary.copy(
                    folder = target ?: summary.folder, read = read ?: summary.read, starred = starred ?: summary.starred)))
            }
            onDone()
        }
    }

    fun markBatch(
        emailIds: List<String>,
        folder: String? = null,
        read: Boolean? = null,
        starred: Boolean? = null,
        onDone: (EmailBatchReport) -> Unit = {},
    ) {
        if (emailIds.isEmpty()) return
        client.perform({ core ->
            parseEmailBatchReport(core.emailMarkBatch(emailIds, folder, read, starred).decode())
        }, key = "email:batch") { report ->
            val succeeded = report.succeeded.toSet()
            detail.value()?.takeIf { it.summary.emailId in succeeded }?.let { current ->
                if (folder != null) {
                    detail.reset()
                } else {
                    val summary = current.summary
                    detail.accept(detail.begin(), current.copy(summary = summary.copy(
                        read = read ?: summary.read,
                        starred = starred ?: summary.starred,
                    )))
                }
            }
            browse(lastFolder, lastQuery, syncRemote = false)
            runMail()
            client.notices.refresh()
            onDone(report)
        }
    }

    fun decideScreener(emailId: String, decision: String, allowSender: Boolean = false, onDone: () -> Unit = {}) {
        client.perform({ core ->
            core.emailScreenerDecide(emailId, decision, allowSender)
        }, key = "email:screener:$emailId") {
            if (detail.value()?.summary?.emailId == emailId) detail.reset()
            if (allowSender || decision == "block") client.contacts.browse()
            browse(lastFolder, lastQuery, syncRemote = true)
            client.notices.refresh()
            onDone()
        }
    }

    fun decideScreenerBatch(
        emailIds: List<String>,
        decision: String,
        allowSender: Boolean = false,
        onDone: (EmailBatchReport) -> Unit = {},
    ) {
        if (emailIds.isEmpty()) return
        client.perform({ core ->
            parseEmailBatchReport(core.emailScreenerDecideBatch(emailIds, decision, allowSender).decode())
        }, key = "email:batch") { report ->
            val succeeded = report.succeeded.toSet()
            if (detail.value()?.summary?.emailId in succeeded) detail.reset()
            if (allowSender) client.contacts.browse()
            browse(lastFolder, lastQuery, syncRemote = true)
            client.notices.refresh()
            onDone(report)
        }
    }

    fun emptyTrash(onDone: () -> Unit = {}) {
        client.perform({ core ->
            core.emailEmptyTrash(null)
        }, key = "email:empty-trash") {
            detail.reset()
            browse(lastFolder, lastQuery, syncRemote = false)
            client.notices.refresh()
            onDone()
        }
    }

    fun loadSettings() = client.display("email-settings", settings, ::parseEmailSettings)

    fun updateSettings(
        externalPolicy: String? = null,
        outboundAliases: List<String>? = null,
        outboundDomains: List<String>? = null,
        onDone: () -> Unit = {},
    ) {
        client.perform({ core ->
            core.emailSettingsUpdate(externalPolicy, outboundAliases, outboundDomains)
        }, key = "email:settings-update") {
            loadSettings()
            onDone()
        }
    }

    fun updateInboundTls(value: String) {
        client.perform({ it.emailInboundTlsUpdate(value) }, key = "email:settings-update") { loadSettings() }
    }

    fun manageAlias(action: String, alias: String, onError: (String) -> Unit = {}, onDone: () -> Unit = {}) {
        client.perform({ core ->
            core.emailAliasManage(action, alias)
        }, key = "email:alias:$action:$alias", onError = onError) {
            loadSettings()
            onDone()
        }
    }

    fun manageDomain(
        action: String,
        domain: String,
        catchAll: Boolean? = null,
        senders: List<String>? = null,
        onError: (String) -> Unit = {},
        onDone: (ClaimedDomainResponse?) -> Unit = {},
    ) {
        client.perform({ core ->
            val snap = core.emailDomainManage(action, domain, catchAll, senders)
            if (action in setOf("claim", "verify")) parseClaimedDomain(snap.decode()) else null
        }, key = "email:domain:$action:$domain", onError = onError) { claimed ->
            loadSettings()
            if (action == "claim" && claimed != null) claimedDomains[claimed.domainNorm] = claimed
            if (action == "verify" && claimed != null) {
                if (claimed.status == "active_full") claimedDomains.remove(claimed.domainNorm)
                else if (claimed.verifyTxt != null || claimed.mx.isNotEmpty() || claimed.dkim.isNotEmpty()) {
                    claimedDomains[claimed.domainNorm] = claimed
                }
            }
            if (action == "unbind") claimedDomains.remove(domain)
            onDone(claimed)
        }
    }

    fun unbindDomain(
        domain: String,
        force: Boolean = false,
        onError: (String) -> Unit = {},
        onDone: () -> Unit = {},
    ) {
        client.perform({ core ->
            core.emailDomainUnbind(domain, force)
        }, key = "email:domain:unbind:$domain", onError = onError) {
            claimedDomains.remove(domain)
            loadSettings()
            onDone()
        }
    }

    fun manageDomainMember(
        action: String,
        domain: String,
        memberAccount: String? = null,
        prefixes: List<String>? = null,
        catchAll: Boolean? = null,
        catchAllTarget: String? = null,
        onError: (String) -> Unit = {},
        onDone: () -> Unit = {},
    ) {
        client.perform({ core ->
            core.emailDomainMemberManage(
                action,
                domain,
                memberAccount,
                prefixes,
                catchAll,
                catchAllTarget,
            )
        }, key = "email:domain-member:$action:$domain", onError = onError) {
            loadSettings()
            onDone()
        }
    }

    fun readKeyPublication() = client.display("email-publication", keyPublication, { value ->
        val row = value.objectValue()
        val status = row.required("status")
        check(status in setOf("published", "missing", "needs_update"))
        EmailKeyPublication(status, row.unsigned("generation"), row.requiredFlag("can_publish"))
    })

    fun publishKey(rotate: Boolean, onDone: () -> Unit = {}) {
        client.perform({ core ->
            core.emailPublishKey(rotate)
        }, key = "email:publish-key", onError = { readKeyPublication() }) {
            readKeyPublication()
            onDone()
        }
    }

    internal fun cancelTimers() {
        receiveRetry.stop()
        runDue.cancel()
    }

    fun clear(retainDrafts: Boolean = false) {
        receiveRetry.clear()
        runDue.cancel()
        failures = 0
        if (retainDrafts) editors.suspendReads() else editors.clear()
        claimedDomains.clear()
        syncError.value = null
        syncAgain = false
        everythingAgain = false
        pageSize = PAGE
        moreValue.value = false
        lastFolder = "inbox"
        lastCategory = null
        lastQuery = ""
        pending.value = emptyList()
        emails.reset()
        detail.reset()
        thread.reset()
        settings.reset()
        categoryConfig.reset()
        guardConfig.reset()
        pool.reset()
        keyPublication.reset()
        countsValue.value = EmailCounts()
        screenerValue.value = null
    }
}
