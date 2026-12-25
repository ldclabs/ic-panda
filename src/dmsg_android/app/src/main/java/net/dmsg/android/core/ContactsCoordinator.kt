package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.*

data class ContactBlockSources(
    val legacyPolicy: Boolean = false,
    val unifiedContact: Boolean = false,
    val mobileSafety: Boolean = false,
)

data class ContactExternalEmail(
    val address: String,
    val trustScreener: Boolean = false,
    val autoLoadImages: Boolean = false,
    val pgp: JsonObject? = null,
)

data class ContactDmsgLink(
    val accountId: String,
    val pinnedHandle: String? = null,
    val displayHandle: String? = null,
    val knownResetGeneration: ULong? = null,
    val inboxAllow: Boolean = true,
    val verifiedAt: ULong? = null,
) {
    val visibleHandle: String?
        get() {
            val pinned = pinnedHandle?.trim()?.trim('@')?.takeIf { it.isNotEmpty() } ?: return null
            val display = displayHandle?.trim()?.trim('@')?.takeIf { it.isNotEmpty() }
            return if (display != null && display.equals(pinned, ignoreCase = true)) display else pinned
        }

    val mailRecipient: String
        get() = visibleHandle?.let { "@$it" } ?: accountId
}

internal data class ContactMailTarget(
    val address: String,
    val accountId: String? = null,
) {
    fun composition() = MailComposition(to = address, key = "to:" + (accountId ?: address))
}

data class ContactFieldItem(
    val label: String,
    val kind: String,
    val value: String,
)

data class ContactRecord(
    val format: String,
    val contactId: String,
    val nickname: String,
    val displayName: String?,
    val groups: List<String>,
    val notes: String?,
    val dmsg: ContactDmsgLink?,
    val externalEmails: List<ContactExternalEmail>,
    val fields: List<ContactFieldItem>,
    val blocked: Boolean,
    val updatedAt: ULong,
) {
    val effectiveName: String
        get() = nickname.trim().ifEmpty {
            displayName?.trim().orEmpty().ifEmpty {
                dmsg?.visibleHandle?.let { "@$it" }
                    ?: externalEmails.firstOrNull()?.address
                    ?: dmsg?.accountId
                    ?: contactId
            }
        }

    val subtitle: String
        get() = buildList {
            dmsg?.visibleHandle?.let { add("@$it") }
                ?: dmsg?.accountId?.let { add(it) }
            externalEmails.firstOrNull()?.address?.let { add(it) }
        }.joinToString(" · ")
}

data class ContactEntry(
    val id: String,
    val revision: String,
    val state: String,
    val conflict: Boolean,
    val deleted: Boolean,
    val record: ContactRecord,
)

data class ContactSearchHit(
    val entry: ContactEntry,
    val matchField: String? = null,
    val matchValue: String? = null,
    val score: UInt = 0u,
)

data class ContactProjection(
    val appliedContactUpdatedAt: ULong = 0uL,
    val lastOpId: String? = null,
    val allowAccounts: List<String> = emptyList(),
    val blockedAccounts: Map<String, ContactBlockSources> = emptyMap(),
    val effectiveBlockedAccounts: List<String> = emptyList(),
    val blockedExternal: List<String> = emptyList(),
    val allowedExternal: List<String> = emptyList(),
    val standaloneBlockedExternal: List<String> = emptyList(),
    val standaloneBlockedAccounts: List<String> = emptyList(),
) {
    internal val effectiveBlockedAccountSet: Set<String> by lazy(LazyThreadSafetyMode.PUBLICATION) {
        effectiveBlockedAccounts.toHashSet()
    }
    internal val blockedExternalLower: Set<String> by lazy(LazyThreadSafetyMode.PUBLICATION) {
        buildSet(blockedExternal.size + standaloneBlockedExternal.size) {
            blockedExternal.forEach { add(it.lowercase()) }
            standaloneBlockedExternal.forEach { add(it.lowercase()) }
        }
    }
}

internal fun ContactProjection?.blocksAccount(account: String) = this != null && account in effectiveBlockedAccountSet

internal fun ContactProjection?.blocksAddress(address: String): Boolean {
    if (this == null || blockedExternalLower.isEmpty()) return false
    val lower = address.lowercase()
    return lower in blockedExternalLower || lower.substringAfterLast('@') in blockedExternalLower
}

internal fun ContactRecord.mailTargets(projection: ContactProjection?): List<ContactMailTarget> =
    if (blocked) emptyList() else buildList {
        dmsg?.takeUnless { projection.blocksAccount(it.accountId) }?.let {
            add(ContactMailTarget(it.mailRecipient, it.accountId))
        }
        externalEmails.map { it.address }.filterNot { projection.blocksAddress(it) }
            .forEach { add(ContactMailTarget(it)) }
    }

internal fun ContactRecord.mailRecipients(projection: ContactProjection?): List<String> =
    mailTargets(projection).map { it.address }

data class ContactProjectionEnvelope(
    val projection: ContactProjection,
    val pendingJobs: Int,
    val lastError: String? = null,
)

data class ContactSafetyWarning(
    val kind: String,
    val pinnedHandle: String? = null,
    val expectedAccountId: String? = null,
    val observedAccountId: String? = null,
    val accountId: String? = null,
    val knownResetGeneration: ULong? = null,
    val observedResetGeneration: ULong? = null,
)

data class ContactSafetyReport(
    val contactId: String? = null,
    val blocked: Boolean = false,
    val warnings: List<ContactSafetyWarning> = emptyList(),
    val evidence: String = "[]",
)

data class VcardImportResult(
    val totalCards: Int = 0,
    val imported: Int = 0,
    val updated: Int = 0,
    val skipped: Int = 0,
)

fun parseVcardImportResult(value: JsonElement): VcardImportResult {
    val obj = value.objectValue()
    return VcardImportResult(
        totalCards = obj.unsigned("total_cards")?.toInt() ?: 0,
        imported = obj.unsigned("imported")?.toInt() ?: 0,
        updated = obj.unsigned("updated")?.toInt() ?: 0,
        skipped = obj.unsigned("skipped")?.toInt() ?: 0,
    )
}

internal data class ContactEditorDraft(
    val entry: ContactEntry?,
    val nickname: String = entry?.record?.nickname.orEmpty(),
    val displayName: String = entry?.record?.displayName.orEmpty(),
    val groups: String = entry?.record?.groups?.joinToString(", ").orEmpty(),
    val account: String = entry?.record?.dmsg?.accountId.orEmpty(),
    val handle: String = entry?.record?.dmsg?.visibleHandle.orEmpty(),
    val inboxAllow: Boolean = entry?.record?.dmsg?.inboxAllow ?: true,
    val emails: List<ContactExternalEmail> = entry?.record?.externalEmails.orEmpty(),
    val pendingEmail: String = "",
    val notes: String = entry?.record?.notes.orEmpty(),
)

data class ContactInput(
    val nickname: String = "",
    val displayName: String? = null,
    val groups: List<String> = emptyList(),
    val notes: String? = null,
    val dmsg: ContactDmsgLink? = null,
    val externalEmails: List<ContactExternalEmail> = emptyList(),
    val fields: List<ContactFieldItem> = emptyList(),
    val blocked: Boolean = false,
)

fun encodeContactInput(input: ContactInput): String = buildJsonObject {
    put("nickname", input.nickname)
    input.displayName?.let { put("display_name", it) }
    putJsonArray("groups") { input.groups.forEach { add(it) } }
    input.notes?.let { put("notes", it) }
    input.dmsg?.let { link ->
        putJsonObject("dmsg") {
            put("account_id", link.accountId)
            link.pinnedHandle?.let { put("pinned_handle", it) }
            link.displayHandle?.let { put("display_handle", it) }
            link.knownResetGeneration?.let { put("known_reset_generation", JsonPrimitive(it.toString().toBigInteger())) }
            put("inbox_allow", link.inboxAllow)
            link.verifiedAt?.let { put("verified_at", JsonPrimitive(it.toString().toBigInteger())) }
        }
    }
    putJsonArray("external_emails") {
        input.externalEmails.forEach { email ->
            add(buildJsonObject {
                put("address", email.address)
                put("trust_screener", email.trustScreener)
                put("auto_load_images", email.autoLoadImages)
                email.pgp?.let { put("pgp", it) }
            })
        }
    }
    putJsonArray("fields") {
        input.fields.forEach { f ->
            add(buildJsonObject {
                put("label", f.label)
                put("kind", f.kind)
                put("value", f.value)
            })
        }
    }
    put("blocked", input.blocked)
}.toString()

fun parseContactEntry(value: JsonElement): ContactEntry {
    val row = value.objectValue()
    val rec = row["record"]!!.objectValue()
    val dmsgObj = rec["dmsg"]?.takeUnless { it is JsonNull }?.objectValue()
    val dmsg = dmsgObj?.let {
        ContactDmsgLink(
            accountId = it.required("account_id"),
            pinnedHandle = it.text("pinned_handle"),
            displayHandle = it.text("display_handle"),
            knownResetGeneration = it.unsigned("known_reset_generation"),
            inboxAllow = it.flag("inbox_allow", true),
            verifiedAt = it.unsigned("verified_at"),
        )
    }
    val emails = (rec["external_emails"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        ContactExternalEmail(
            address = obj.required("address"),
            trustScreener = obj.flag("trust_screener"),
            autoLoadImages = obj.flag("auto_load_images"),
            pgp = obj["pgp"] as? JsonObject,
        )
    }
    val fields = (rec["fields"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        ContactFieldItem(
            label = obj.required("label"),
            kind = obj.required("kind"),
            value = obj.required("value"),
        )
    }
    val groups = (rec["groups"] as? JsonArray).orEmpty().map { (it as JsonPrimitive).content }
    return ContactEntry(
        id = row.required("id"),
        revision = row.required("revision"),
        state = row.required("state"),
        conflict = row.flag("conflict"),
        deleted = row.flag("deleted"),
        record = ContactRecord(
            format = rec.required("format"),
            contactId = rec.required("contact_id"),
            nickname = rec.text("nickname").orEmpty(),
            displayName = rec.text("display_name"),
            groups = groups,
            notes = rec.text("notes"),
            dmsg = dmsg,
            externalEmails = emails,
            fields = fields,
            blocked = rec.flag("blocked"),
            updatedAt = rec.requiredUnsigned("updated_at"),
        ),
    )
}

fun parseContactEntryOrNull(value: JsonElement): ContactEntry? =
    if (value is JsonNull) null else parseContactEntry(value)

fun parseContactHits(value: JsonElement): List<ContactSearchHit> =
    value.arrayRows().map { row ->
        ContactSearchHit(
            entry = parseContactEntry(row["entry"]!!),
            matchField = row.text("match_field"),
            matchValue = row.text("match_value"),
            score = row.unsigned("score")?.toUInt() ?: 0u,
        )
    }

fun parseContactProjectionEnvelope(value: JsonElement): ContactProjectionEnvelope {
    val root = value.objectValue()
    val proj = root["projection"]!!.objectValue()
    val blockedMap = (proj["blocked_accounts"] as? JsonObject)?.mapValues { (_, v) ->
        val src = v.objectValue()
        ContactBlockSources(
            legacyPolicy = src.flag("legacy_policy"),
            unifiedContact = src.flag("unified_contact"),
            mobileSafety = src.flag("mobile_safety"),
        )
    }.orEmpty()
    val projection = ContactProjection(
        appliedContactUpdatedAt = proj.unsigned("applied_contact_updated_at") ?: 0uL,
        lastOpId = proj.text("last_op_id"),
        allowAccounts = proj["allow_accounts"]?.let { proj.strings("allow_accounts") }.orEmpty(),
        blockedAccounts = blockedMap,
        effectiveBlockedAccounts = proj["effective_blocked_accounts"]?.let { proj.strings("effective_blocked_accounts") }.orEmpty(),
        blockedExternal = proj["blocked_external"]?.let { proj.strings("blocked_external") }.orEmpty(),
        allowedExternal = proj["allowed_external"]?.let { proj.strings("allowed_external") }.orEmpty(),
        standaloneBlockedExternal = proj["standalone_blocked_external"]?.let { proj.strings("standalone_blocked_external") }.orEmpty(),
        standaloneBlockedAccounts = proj["standalone_blocked_accounts"]?.let { proj.strings("standalone_blocked_accounts") }.orEmpty(),
    )
    val pending = root.unsigned("pending_jobs")?.toInt() ?: 0
    return ContactProjectionEnvelope(projection, pending, root.text("last_error"))
}

fun parseContactSafetyReport(value: JsonElement): ContactSafetyReport {
    val root = value.objectValue()
    val warnings = (root["warnings"] as? JsonArray).orEmpty().map { item ->
        val obj = item.objectValue()
        ContactSafetyWarning(
            kind = obj.required("kind"),
            pinnedHandle = obj.text("pinned_handle"),
            expectedAccountId = obj.text("expected_account_id"),
            observedAccountId = obj.text("observed_account_id"),
            accountId = obj.text("account_id"),
            knownResetGeneration = obj.unsigned("known_reset_generation"),
            observedResetGeneration = obj.unsigned("observed_reset_generation"),
        )
    }
    return ContactSafetyReport(
        contactId = root.text("contact_id"),
        blocked = root.flag("blocked"),
        warnings = warnings,
        evidence = (root["warnings"] as? JsonArray)?.toString() ?: "[]",
    )
}

fun formatAccountChunks(id: String): String = id.chunked(4).joinToString(" ")

/** Encrypted first-class contacts and InboxDO execution projection state (M1a). */
class ContactsCoordinator(private val client: ClientController) {
    internal val editor = MutableStateFlow<ContactEditorDraft?>(null)
    val hits = ReadStore<List<ContactSearchHit>> { it.isEmpty() }
    val detail = ReadStore<ContactEntry>()
    val pickerHits = ReadStore<List<ContactSearchHit>> { it.isEmpty() }
    private val groupsValue = MutableStateFlow<List<String>>(emptyList())
    val groups = groupsValue.asStateFlow()
    private val projectionValue = MutableStateFlow<ContactProjection?>(null)
    val projection = projectionValue.asStateFlow()
    private val pendingJobsValue = MutableStateFlow(0)
    val pendingJobs = pendingJobsValue.asStateFlow()
    private val projectionFailureValue = MutableStateFlow<String?>(null)
    val projectionFailure = projectionFailureValue.asStateFlow()
    internal var lastQuery = ""
        private set
    internal var lastFilter = "all"
        private set
    internal var lastGroup: String? = null
        private set
    private var detailId: String? = null
    private var pickerScope: Pair<String, Boolean>? = null

    fun browse(query: String = lastQuery, filterKind: String = lastFilter, group: String? = lastGroup, syncRemote: Boolean = false) {
        val request = hits.begin(keep = query == lastQuery && filterKind == lastFilter && group == lastGroup)
        lastQuery = query
        lastFilter = filterKind
        lastGroup = group
        client.perform({ core ->
            val env = parseContactProjectionEnvelope(core.contactProjectionStatus().decode())
            val effectiveFilter = if (group != null) "group" else filterKind
            val found = parseContactHits(core.contactsSearch(query.trim(), effectiveFilter, group, 200u).decode())
            val groupList = core.contactGroups()
            Triple(env, found, groupList)
        }, key = "contacts:browse", replace = true, quiet = true, refreshSession = false, onError = { hits.fail(request, it) }) { (env, found, groupList) ->
            if (hits.accept(request, found)) {
                projectionValue.value = env.projection
                pendingJobsValue.value = env.pendingJobs
                projectionFailureValue.value = env.lastError
                groupsValue.value = groupList
            }
        }
        if (syncRemote) syncProjection()
    }

    fun searchPicker(query: String = "", forEmail: Boolean = false) {
        val scope = query.trim() to forEmail
        val request = pickerHits.begin(keep = pickerScope == scope)
        pickerScope = scope
        client.perform({ core ->
            val projection = parseContactProjectionEnvelope(core.contactProjectionStatus().decode()).projection
            val hits = parseContactHits(core.contactsSearch(query.trim(), if (forEmail) "all" else "dmsg", null, 50u).decode())
                .filter { hit ->
                    val rec = hit.entry.record
                    if (forEmail) rec.mailRecipients(projection).isNotEmpty()
                    else !rec.blocked && rec.dmsg?.accountId?.let { !projection.blocksAccount(it) } == true
                }
            hits to projection
        }, key = "contacts:picker", replace = true, quiet = true, refreshSession = false, onError = { pickerHits.fail(request, it) }) { (hits, projection) ->
            if (pickerHits.accept(request, hits)) projectionValue.value = projection
        }
    }

    fun resolveMailHandles(accounts: Set<String>, onDone: (Map<String, String>) -> Unit) {
        val targets = accounts.map { it.trim().lowercase() }.filter { validAccount(it) }.distinct()
        if (targets.isEmpty()) {
            onDone(emptyMap())
            return
        }
        client.perform({ core ->
            if (targets.size == 1) {
                val account = targets.single()
                val found = parseContactHits(core.contactsSearch(account, "dmsg", null, 5u).decode())
                val dmsg = found.firstOrNull { it.entry.record.dmsg?.accountId.equals(account, ignoreCase = true) }
                    ?.entry?.record?.dmsg
                if (dmsg != null && dmsg.mailRecipient != dmsg.accountId) mapOf(account to dmsg.mailRecipient)
                else emptyMap()
            } else {
                val targetSet = targets.toHashSet()
                buildMap {
                    for (row in core.contactsList(false).decode().arrayRows()) {
                        val dmsg = parseContactEntry(row).record.dmsg ?: continue
                        val key = dmsg.accountId.lowercase()
                        if (key in targetSet && key !in this && dmsg.mailRecipient != dmsg.accountId) {
                            put(key, dmsg.mailRecipient)
                        }
                    }
                }
            }
        }, key = "contacts:mail-handles", replace = true, quiet = true, refreshSession = false, onError = { onDone(emptyMap()) }) { onDone(it) }
    }

    fun loadDetail(id: String) {
        detailId = id
        val request = detail.begin(detail.value()?.id == id)
        client.perform({ core ->
            val entry = parseContactEntryOrNull(core.contactGet(id).decode())
            entry to parseContactProjectionEnvelope(core.contactProjectionStatus().decode()).projection
        }, key = "contacts:detail", replace = true, quiet = true, refreshSession = false, onError = { detail.fail(request, it) }) { (entry, projection) ->
            if (entry == null) detail.fail(request, "NOT_FOUND")
            else if (detail.accept(request, entry)) projectionValue.value = projection
        }
    }

    fun upsert(id: String?, parent: String?, input: ContactInput, onError: (String) -> Unit = {}, onDone: (ContactEntry) -> Unit) {
        client.perform({ core ->
            parseContactEntry(core.contactUpsertJson(id, parent, encodeContactInput(input)).decode())
        }, key = "contacts:upsert", onError = onError) { saved ->
            if (detailId == saved.id) detail.accept(detail.begin(true), saved)
            browse()
            client.safety.loadBlocks()
            if (saved.conflict) client.notice("VAULT_CONFLICT_SAVED")
            onDone(saved)
        }
    }

    fun delete(id: String, parent: String?, onDone: () -> Unit) {
        client.perform({ core -> core.contactDelete(id, parent) }, key = "contacts:delete:$id") {
            if (detailId == id) { detailId = null; detail.reset() }
            browse()
            client.safety.loadBlocks()
            onDone()
        }
    }

    fun setBlocked(id: String, blocked: Boolean) {
        client.perform({ core ->
            val entry = parseContactEntry(core.contactGet(id).decode())
            val account = entry.record.dmsg?.accountId
            if (account == null) parseContactEntry(core.contactSetBlocked(id, blocked).decode()) else {
                core.contactBlockAccount(account, blocked)
                parseContactEntry(core.contactGet(id).decode())
            }
        }, key = "contacts:block:$id") { saved ->
            if (detailId == saved.id) detail.accept(detail.begin(true), saved)
            browse()
            client.safety.loadBlocks()
            client.messages.browse()
        }
    }

    fun unblockAccount(account: String) {
        client.perform({ it.contactBlockAccount(account, false) }, key = "contacts:unblock:$account") {
            browse()
            client.safety.loadBlocks()
        }
    }

    fun blockExternal(rule: String, blocked: Boolean, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseContactProjectionEnvelope(core.contactBlockExternal(rule, blocked).decode())
        }, key = "contacts:block-external") { env ->
            projectionValue.value = env.projection
            pendingJobsValue.value = env.pendingJobs
            projectionFailureValue.value = env.lastError
            browse()
            onDone()
        }
    }

    fun reviewIdentity(entry: ContactEntry, onError: (String) -> Unit, onDone: (ContactSafetyReport) -> Unit) {
        client.perform({ parseContactSafetyReport(it.contactReviewIdentity(entry.id, entry.revision).decode()) },
            key = "contacts:review", replace = true, quiet = true, refreshSession = false, onError = onError, apply = onDone)
    }

    fun acceptReview(entry: ContactEntry, report: ContactSafetyReport, onError: (String) -> Unit, onDone: () -> Unit) {
        client.perform({ core -> parseContactEntry(core.contactAcceptReview(entry.id, entry.revision, report.evidence).decode()) },
            key = "contacts:verify", quiet = true, onError = onError) { saved ->
            if (detail.value()?.id == saved.id) detail.accept(detail.begin(), saved)
            browse()
            onDone()
        }
    }

    fun syncProjection() {
        client.perform({ core ->
            parseContactProjectionEnvelope(core.syncContactProjections().decode())
        }, key = "contacts:sync-projection", onError = {
            client.email.readPending()
            client.showError(it)
        }) { env ->
            projectionValue.value = env.projection
            pendingJobsValue.value = env.pendingJobs
            projectionFailureValue.value = env.lastError
            browse()
            client.email.readPending()
        }
    }

    fun clear() {
        lastQuery = ""
        lastFilter = "all"
        lastGroup = null
        pickerScope = null
        detailId = null
        editor.value = null
        hits.reset()
        detail.reset()
        pickerHits.reset()
        groupsValue.value = emptyList()
        projectionValue.value = null
        pendingJobsValue.value = 0
        projectionFailureValue.value = null
    }
}
