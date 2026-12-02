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
)

data class ContactDmsgLink(
    val accountId: String,
    val pinnedHandle: String? = null,
    val knownResetGeneration: ULong? = null,
    val inboxAllow: Boolean = true,
    val verifiedAt: ULong? = null,
)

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
                dmsg?.pinnedHandle?.takeIf { it.isNotBlank() }?.let { "@$it" }
                    ?: externalEmails.firstOrNull()?.address
                    ?: dmsg?.accountId
                    ?: contactId
            }
        }

    val subtitle: String
        get() = buildList {
            dmsg?.pinnedHandle?.takeIf { it.isNotBlank() }?.let { add("@$it") }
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
)

data class ContactProjectionEnvelope(
    val projection: ContactProjection,
    val pendingJobs: Int,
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
    return ContactProjectionEnvelope(projection, pending)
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
    )
}

fun formatAccountChunks(id: String): String = id.chunked(4).joinToString(" ")

/** Encrypted first-class contacts and InboxDO execution projection state (M1a). */
class ContactsCoordinator(private val client: ClientController) {
    val hits = ReadStore<List<ContactSearchHit>> { it.isEmpty() }
    val detail = ReadStore<ContactEntry>()
    val pickerHits = ReadStore<List<ContactSearchHit>> { it.isEmpty() }
    private val groupsValue = MutableStateFlow<List<String>>(emptyList())
    val groups = groupsValue.asStateFlow()
    private val projectionValue = MutableStateFlow<ContactProjection?>(null)
    val projection = projectionValue.asStateFlow()
    private val pendingJobsValue = MutableStateFlow(0)
    val pendingJobs = pendingJobsValue.asStateFlow()
    private val safetyValue = MutableStateFlow<ContactSafetyReport?>(null)
    val safetyReport = safetyValue.asStateFlow()
    private var lastQuery = ""
    private var lastFilter = "all"
    private var lastGroup: String? = null

    fun browse(query: String = lastQuery, filterKind: String = lastFilter, group: String? = lastGroup, syncRemote: Boolean = false) {
        lastQuery = query
        lastFilter = filterKind
        lastGroup = group
        val request = hits.begin()
        client.perform({ core ->
            val env = if (syncRemote) parseContactProjectionEnvelope(core.syncContactProjections().decode())
            else parseContactProjectionEnvelope(core.contactProjectionStatus().decode())
            val effectiveFilter = if (group != null) "group" else filterKind
            val found = parseContactHits(core.contactsSearch(query.trim(), effectiveFilter, group, 200u).decode())
            val groupList = core.contactGroups()
            Triple(env, found, groupList)
        }, key = "contacts:browse", replace = true, quiet = true, onError = { hits.fail(request, it) }) { (env, found, groupList) ->
            projectionValue.value = env.projection
            pendingJobsValue.value = env.pendingJobs
            groupsValue.value = groupList
            hits.accept(request, found)
        }
    }

    fun searchPicker(query: String = "") {
        val request = pickerHits.begin()
        client.perform({ core ->
            parseContactHits(core.contactsSearch(query.trim(), "dmsg", null, 50u).decode())
                .filterNot { it.entry.record.blocked }
        }, key = "contacts:picker", replace = true, quiet = true, onError = { pickerHits.fail(request, it) }) {
            pickerHits.accept(request, it)
        }
    }

    fun loadDetail(id: String) {
        val request = detail.begin(detail.value()?.id == id)
        safetyValue.value = null
        client.perform({ core ->
            val entry = parseContactEntryOrNull(core.contactGet(id).decode())
            val safety = entry?.record?.dmsg?.let { link ->
                parseContactSafetyReport(core.contactCheckSafety(link.accountId, null, null).decode())
            }
            entry to safety
        }, key = "contacts:detail:$id", replace = true, quiet = true, onError = { detail.fail(request, it) }) { (entry, safety) ->
            if (entry != null) {
                detail.accept(request, entry)
                safetyValue.value = safety
            } else {
                detail.fail(request, "NOT_FOUND")
            }
        }
    }

    fun upsert(id: String?, parent: String?, input: ContactInput, onError: (String) -> Unit = {}, onDone: (ContactEntry) -> Unit) {
        client.perform({ core ->
            parseContactEntry(core.contactUpsertJson(id, parent, encodeContactInput(input)).decode())
        }, key = "contacts:upsert", onError = onError) { saved ->
            detail.accept(detail.begin(true), saved)
            browse()
            client.safety.loadBlocks()
            onDone(saved)
        }
    }

    fun delete(id: String, parent: String?, onDone: () -> Unit) {
        client.perform({ core -> core.contactDelete(id, parent) }, key = "contacts:delete:$id") {
            detail.reset()
            browse()
            client.safety.loadBlocks()
            onDone()
        }
    }

    fun setBlocked(id: String, blocked: Boolean) {
        client.perform({ core ->
            parseContactEntry(core.contactSetBlocked(id, blocked).decode())
        }, key = "contacts:block:$id") { saved ->
            detail.accept(detail.begin(true), saved)
            browse()
            client.safety.loadBlocks()
            client.messages.browse()
        }
    }

    fun blockExternal(rule: String, blocked: Boolean, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseContactProjectionEnvelope(core.contactBlockExternal(rule, blocked).decode())
        }, key = "contacts:block-external") { env ->
            projectionValue.value = env.projection
            pendingJobsValue.value = env.pendingJobs
            browse()
            onDone()
        }
    }

    fun markVerified(id: String) {
        client.perform({ core ->
            parseContactEntry(core.contactMarkVerified(id).decode())
        }, key = "contacts:verify:$id") { saved ->
            detail.accept(detail.begin(true), saved)
            browse()
        }
    }

    fun confirmIdentityChange(id: String, newAccountId: String?, newPinnedHandle: String?, newResetGeneration: ULong?, onDone: () -> Unit = {}) {
        client.perform({ core ->
            parseContactEntry(core.contactConfirmIdentityChange(id, newAccountId, newPinnedHandle, newResetGeneration).decode())
        }, key = "contacts:confirm-identity:$id") { saved ->
            safetyValue.value = null
            detail.accept(detail.begin(true), saved)
            browse()
            onDone()
        }
    }

    fun syncProjection() {
        client.perform({ core ->
            parseContactProjectionEnvelope(core.syncContactProjections().decode())
        }, key = "contacts:sync-projection") { env ->
            projectionValue.value = env.projection
            pendingJobsValue.value = env.pendingJobs
            browse()
        }
    }

    fun exportVcard(onError: (String) -> Unit = {}, onDone: (String) -> Unit) {
        client.perform({ core -> core.contactsExportVcard() }, key = "contacts:export-vcard", onError = onError) { vcf ->
            onDone(vcf)
        }
    }

    fun importVcard(vcard: String, onError: (String) -> Unit = {}, onDone: (VcardImportResult) -> Unit) {
        client.perform({ core ->
            parseVcardImportResult(core.contactsImportVcard(vcard).decode())
        }, key = "contacts:import-vcard", onError = onError) { result ->
            browse()
            client.safety.loadBlocks()
            onDone(result)
        }
    }

    fun clear() {
        hits.reset()
        detail.reset()
        pickerHits.reset()
        groupsValue.value = emptyList()
        projectionValue.value = null
        pendingJobsValue.value = 0
        safetyValue.value = null
    }
}
