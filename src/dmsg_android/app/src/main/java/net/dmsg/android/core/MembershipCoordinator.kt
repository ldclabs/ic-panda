package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.serialization.json.*

val membershipTiers = listOf("Free", "Plus", "Pro", "Max")
data class PlanLimits(val storage: ULong, val channels: ULong, val executions: ULong, val devices: ULong, val agentIds: ULong? = null)
data class MembershipTerm(val endsAt: ULong, val method: String, val environment: String?, val contract: String? = null)
data class MembershipPlan(val tier: String, val source: String, val eligibility: String?, val lease: ULong?, val limits: PlanLimits, val term: MembershipTerm?) {
    fun needsRefresh(now: ULong) = source !in setOf("Active", "Free", "Expired") || eligibility == "Unverifiable" || lease?.let { it <= now } == true
}

internal fun ReadState<MembershipPlan>.verifiedPlan(now: ULong): MembershipPlan? =
    (this as? ReadState.Ready)?.value?.takeUnless { it.needsRefresh(now) }

data class PlanBenefit(val tier: String, val limits: PlanLimits, val backupFile: ULong, val requests: ULong)
data class MembershipCatalog(val plans: List<PlanBenefit>)
internal fun JsonObject.currentStorageLimit(): ULong? = if (text("status") == "unknown") null else unsigned("storage_limit")

data class MembershipCloudUsage(val committed: ULong, val reserved: ULong, val limit: ULong?, val channels: ULong?, val channelLimit: ULong?) {
    val used: ULong get() = if (ULong.MAX_VALUE - committed < reserved) ULong.MAX_VALUE else committed + reserved
    val remaining: ULong? get() = limit?.let { if (committed >= it || reserved >= it - committed) 0uL else it - committed - reserved }
    fun displaying(report: CloudStorageBreakdown?) = if (report == null) this else
        copy(committed = report.committed, reserved = report.reserved, limit = report.storageLimit)
}
data class MembershipExecutionUsage(val month: UInt, val allowed: ULong, val charged: ULong, val remaining: ULong, val validUntil: ULong)
data class MembershipUsage(val cloud: MembershipCloudUsage?, val execution: MembershipExecutionUsage?, val cloudError: String?, val executionError: String?)
data class CloudStorageCategory(val reserved: ULong, val committed: ULong, val items: ULong) {
    val total: ULong get() = if (ULong.MAX_VALUE - reserved < committed) ULong.MAX_VALUE else reserved + committed
}
enum class CloudBreakdownKind { Backups, Links, Email, Channels, Vault, FileRequests, PendingRelease, Other }
data class CloudBreakdownRow(val kind: CloudBreakdownKind, val bytes: ULong, val shareFraction: Float)
data class CloudStorageBreakdown(
    val reserved: ULong,
    val committed: ULong,
    val storageLimit: ULong?,
    val available: ULong?,
    val status: String,
    val backups: CloudStorageCategory,
    val links: CloudStorageCategory,
    val vault: CloudStorageCategory,
    val email: CloudStorageCategory,
    val channels: CloudStorageCategory,
    val fileRequests: CloudStorageCategory,
    val pendingRelease: CloudStorageCategory,
    val other: CloudStorageCategory,
    val cleanupErrors: ULong,
    val reconciled: Boolean,
) {
    val used: ULong get() = if (ULong.MAX_VALUE - reserved < committed) ULong.MAX_VALUE else reserved + committed
    fun rows(): List<CloudBreakdownRow> {
        val entries = mutableListOf(
            CloudBreakdownKind.Backups to backups.total,
            CloudBreakdownKind.Links to links.total,
            CloudBreakdownKind.Email to email.total,
            CloudBreakdownKind.Channels to channels.total,
            CloudBreakdownKind.Vault to vault.total,
            CloudBreakdownKind.FileRequests to fileRequests.total,
        )
        if (pendingRelease.total > 0uL || pendingRelease.items > 0uL) {
            entries += CloudBreakdownKind.PendingRelease to pendingRelease.total
        }
        if (other.total > 0uL || other.items > 0uL) {
            entries += CloudBreakdownKind.Other to other.total
        }
        val summed = entries.fold(0uL) { acc, (_, bytes) -> if (ULong.MAX_VALUE - acc < bytes) ULong.MAX_VALUE else acc + bytes }
        val denominator = maxOf(used, summed).toDouble()
        return entries
            .mapIndexed { index, (kind, bytes) -> Triple(index, kind, bytes) }
            .sortedWith(compareByDescending<Triple<Int, CloudBreakdownKind, ULong>> { it.third }.thenBy { it.first })
            .map { (_, kind, bytes) ->
                val share = if (denominator > 0.0) (bytes.toDouble() / denominator).toFloat() else 0f
                CloudBreakdownRow(kind, bytes, share)
            }
    }
}
private fun JsonObject.planLimits() = PlanLimits(requiredUnsigned("storage_bytes"), requiredUnsigned("active_channels"), requiredUnsigned("monthly_execution_units"), requiredUnsigned("active_devices"), unsigned("agent_ids"))
fun parseMembershipPlan(value: JsonElement): MembershipPlan = value.objectValue().let { row ->
    val tier = row.required("plan"); check(tier in membershipTiers) { "INTEGRITY_FAILED" }
    MembershipPlan(tier, row.required("source"), row.text("eligibility"), row.unsigned("lease_until_ms"), row["limits"]!!.objectValue().planLimits(), row["current"]?.takeIf { it != JsonNull }?.objectValue()?.let { MembershipTerm(it.requiredUnsigned("ends_at_ms"), it.required("method"), it.text("store_environment"), it.required("contract").also { contract -> check(contract.matches(Regex("[a-f0-9]{64}"))) { "INTEGRITY_FAILED" } }) })
}
fun parseMembershipCatalog(value: JsonElement): MembershipCatalog {
    val row = value.objectValue()
    val plans = row.rows("plans").map { plan ->
        val limits = plan["limits"]!!.objectValue()
        PlanBenefit(plan.required("plan_id"), limits.planLimits(), limits.requiredUnsigned("backup_max_file_bytes"), limits.requiredUnsigned("file_request_links"))
    }
    check(plans.size == membershipTiers.size && plans.map { it.tier }.toSet() == membershipTiers.toSet()) { "INTEGRITY_FAILED" }
    // Cash price_cents is deliberately not decoded as a native store price.
    return MembershipCatalog(plans.sortedBy { membershipTiers.indexOf(it.tier) })
}
fun parseMembershipUsage(value: JsonElement): MembershipUsage {
    val row = value.objectValue()
    val cloud = row["cloud"]?.takeIf { it != JsonNull }?.objectValue()?.let { MembershipCloudUsage(it.requiredUnsigned("committed"), it.requiredUnsigned("reserved"), it.currentStorageLimit(), it.unsigned("active_channels"), it.unsigned("channel_limit")) }
    val execution = row["execution"]?.takeIf { it != JsonNull }?.objectValue()?.let {
        val month = it.requiredUnsigned("month"); check(month <= UInt.MAX_VALUE.toULong() && month % 100u in 1uL..12uL) { "INTEGRITY_FAILED" }
        val allowed = it.requiredUnsigned("allowed"); val charged = it.requiredUnsigned("charged"); val remaining = it.requiredUnsigned("remaining")
        check(remaining == if (allowed > charged) allowed - charged else 0uL) { "INTEGRITY_FAILED" }
        MembershipExecutionUsage(month.toUInt(), allowed, charged, remaining, it.requiredUnsigned("valid_until_ms"))
    }
    val cloudError = row.text("cloud_error"); val executionError = row.text("execution_error")
    check((cloud != null) != (cloudError != null) && (execution != null) != (executionError != null)) { "INTEGRITY_FAILED" }
    return MembershipUsage(cloud, execution, cloudError, executionError)
}
private fun JsonObject.storageCategory(key: String): CloudStorageCategory =
    this[key]?.takeIf { it != JsonNull }?.objectValue()?.let {
        CloudStorageCategory(it.requiredUnsigned("reserved"), it.requiredUnsigned("committed"), it.requiredUnsigned("items"))
    } ?: CloudStorageCategory(0uL, 0uL, 0uL)
fun parseCloudStorageBreakdown(value: JsonElement): CloudStorageBreakdown {
    val row = value.objectValue()
    return CloudStorageBreakdown(
        reserved = row.requiredUnsigned("reserved"),
        committed = row.requiredUnsigned("committed"),
        storageLimit = row.currentStorageLimit(),
        available = row.unsigned("available"),
        status = row.text("status") ?: "unknown",
        backups = row.storageCategory("backups"),
        links = row.storageCategory("links"),
        vault = row.storageCategory("vault"),
        email = row.storageCategory("email"),
        channels = row.storageCategory("channels"),
        fileRequests = row.storageCategory("file_requests"),
        pendingRelease = row.storageCategory("pending_release"),
        other = row.storageCategory("other"),
        cleanupErrors = row.unsigned("cleanup_errors") ?: 0uL,
        reconciled = row.flag("reconciled"),
    )
}

data class PromoPreview(
    val account: String,
    val eligible: Boolean,
    val reason: String?,
    val title: String?,
    val plan: String?,
    val durationDays: ULong?,
    val expiresAt: ULong?,
)
data class PromoRedemption(
    val status: String,
    val reason: String?,
    val plan: String?,
    val expiresAt: ULong?,
    val synced: Boolean,
)
data class PromoDraft(
    val code: String = "",
    val preview: PromoPreview? = null,
    val result: PromoRedemption? = null,
    val retrySubmission: Boolean = false,
    val error: String? = null,
)
fun parsePromoPreview(value: JsonElement): PromoPreview {
    val row = value.objectValue()
    val plan = row.text("plan")
    if (plan != null) check(plan in membershipTiers) { "INTEGRITY_FAILED" }
    val eligible = row.requiredFlag("eligible")
    val duration = row.unsigned("duration_days")
    val expiry = row.unsigned("expires_at_ms")
    if (eligible) check(plan in membershipTiers.drop(1) && duration != null && duration > 0u && expiry != null && expiry > 0u) { "INTEGRITY_FAILED" }
    return PromoPreview(
        account = row.required("account"),
        eligible = eligible,
        reason = row.text("reason"),
        title = row.text("title"),
        plan = plan,
        durationDays = duration,
        expiresAt = expiry,
    )
}
fun parsePromoRedemption(value: JsonElement): PromoRedemption {
    val row = value.objectValue()
    val status = row.required("status")
    check(status in setOf("applied", "pending", "rejected", "failed", "revoked")) { "INTEGRITY_FAILED" }
    val plan = row.text("plan")
    if (plan != null) check(plan in membershipTiers) { "INTEGRITY_FAILED" }
    return PromoRedemption(
        status = status,
        reason = row.text("reason"),
        plan = plan,
        expiresAt = row.unsigned("expires_at_ms"),
        synced = row.flag("synced"),
    )
}

internal fun ClientController.loadStorageBreakdown(store: ReadStore<CloudStorageBreakdown>, key: String) {
    val request = store.begin()
    perform({ core -> parseCloudStorageBreakdown(operation { core.cloudStorageBreakdown(it) }.decode()) },
        key = key, replace = true, quiet = true, refreshSession = false,
        onError = { store.fail(request, it) }) { store.accept(request, it) }
}

/** The entitlement, catalogue and usage have independent failures and request ownership. */
class MembershipCoordinator(private val client: ClientController) {
    val plan = ReadStore<MembershipPlan>()
    val catalog = ReadStore<MembershipCatalog>()
    val usage = ReadStore<MembershipUsage>()
    val breakdown = ReadStore<CloudStorageBreakdown>()
    private val promoValue = MutableStateFlow(PromoDraft())
    val promo = promoValue.asStateFlow()
    fun loadPlan(force: Boolean = false) = client.display("plan", plan, ::parseMembershipPlan, force, key = "membership:plan")
    fun loadCatalog() = client.display("catalog", catalog, ::parseMembershipCatalog)
    fun loadUsage() {
        breakdown.reset()
        val request = usage.begin()
        fun refresh(cached: MembershipUsage?) {
            client.perform({ parseMembershipUsage(it.accountUsage().decode()) }, key = "membership:usage", replace = true, quiet = true,
                onError = { usage.fail(request, it) }) { next ->
                val failure = next.cloudError ?: next.executionError
                val merged = next.copy(cloud = next.cloud ?: cached?.cloud, execution = next.execution ?: cached?.execution)
                if (failure != null && merged.cloud == null && merged.execution == null) usage.fail(request, failure)
                else if (usage.accept(request, merged) && failure != null) usage.fail(request, failure)
            }
        }
        client.perform({ parseMembershipUsage(it.cachedAccountUsage().decode()) }, key = "membership:usage", replace = true,
            quiet = true, onError = { refresh(null) }) { cached ->
            if (cached.cloud != null || cached.execution != null) usage.refreshing(request, cached)
            refresh(cached)
        }
    }
    fun editPromoCode(code: String) {
        client.activity()
        promoValue.value = PromoDraft(code = code, retrySubmission = promoValue.value.retrySubmission)
    }
    fun previewPromo() {
        val draft = promoValue.value
        val code = draft.code.trim()
        val account = client.state.value.session?.account ?: return
        if (code.isEmpty() || draft.retrySubmission) return
        val checking = draft.copy(preview = null, result = null, error = null)
        promoValue.value = checking
        client.perform({ engine ->
            parsePromoPreview(engine.promoPreview(code).decode()).also {
                check(it.account == account) { "INTEGRITY_FAILED" }
            }
        }, key = "membership:promo", quiet = true, onError = { error ->
            promoValue.compareAndSet(checking, checking.copy(error = error))
        }) { preview -> promoValue.compareAndSet(checking, checking.copy(preview = preview)) }
    }
    fun redeemPromo() {
        val draft = promoValue.value
        val preview = draft.preview ?: return
        if (!preview.eligible || draft.retrySubmission || preview.account != client.state.value.session?.account) return
        client.perform({ parsePromoRedemption(it.promoRedeem(draft.code.trim(), requestId()).decode()) },
            key = "membership:promo", quiet = true, onError = ::promoInterrupted, apply = ::acceptPromo)
    }
    fun resumePromo() {
        if (client.state.value.session?.accountKind == "local") return
        client.perform({ engine ->
            engine.resumePromo().decode().takeUnless { it == JsonNull }?.let(::parsePromoRedemption)
        }, key = "membership:promo", quiet = true, onError = ::promoInterrupted) { result ->
            if (result != null) acceptPromo(result)
            else if (promoValue.value.retrySubmission) promoValue.update { it.copy(retrySubmission = false, error = null) }
        }
    }
    private fun promoInterrupted(error: String) {
        promoValue.update { it.copy(error = error, retrySubmission = true) }
    }
    private fun acceptPromo(result: PromoRedemption) {
        if (result.status == "applied") {
            promoValue.value = PromoDraft(result = result)
            loadPlan(true)
            loadUsage()
        } else {
            promoValue.update { it.copy(preview = null, result = result, error = null, retrySubmission = result.status == "pending") }
        }
    }
    fun load(force: Boolean = false) { loadPlan(force); loadCatalog(); loadUsage() }
    fun clear() {
        plan.reset(); catalog.reset(); usage.reset(); breakdown.reset()
        promoValue.value = PromoDraft()
    }
}
