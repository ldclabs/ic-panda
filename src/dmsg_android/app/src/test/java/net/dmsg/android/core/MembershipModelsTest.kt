package net.dmsg.android.core

import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Test

class MembershipModelsTest {
    @Test fun expiredOrUnverifiableLeasesNeverBecomeFreeByDefault() {
        val value = parseMembershipPlan(Json.parseToJsonElement("""{"plan":"Max","source":"Active","eligibility":"Eligible","lease_until_ms":1000,"limits":{"storage_bytes":9007199254740993,"active_channels":200,"monthly_execution_units":200,"active_devices":10},"current":{"contract":"abababababababababababababababababababababababababababababababab","ends_at_ms":5000,"method":"AppStore","store_environment":"Sandbox"}}"""))
        assertEquals(9007199254740993uL, value.limits.storage)
        assertFalse(value.needsRefresh(999u)); assertTrue(value.needsRefresh(1000u))
        assertTrue(value.copy(eligibility = "Unverifiable").needsRefresh(1u))
        assertTrue(value.copy(source = "Unknown").needsRefresh(1u))
        assertTrue(runCatching { parseMembershipPlan(Json.parseToJsonElement("""{"plan":"Free","source":"Free"}""")) }.isFailure)
        val display = ReadStore<MembershipPlan>()
        display.fail(display.begin(), "CACHE_MISSING")
        assertNull(display.state.value.verifiedPlan(1u))
        display.accept(display.begin(), value)
        assertEquals(value, display.state.value.verifiedPlan(999u))
        assertNull(display.state.value.verifiedPlan(1000u))
    }
    @Test fun usageCanFailIndependentlyAndCountsCannotWrapOrRound() {
        val value = parseMembershipUsage(Json.parseToJsonElement("""{"cloud":{"committed":18446744073709551614,"reserved":5,"storage_limit":18446744073709551615,"active_channels":null,"channel_limit":null},"execution":null,"cloud_error":null,"execution_error":"AUTH_REQUIRED"}"""))
        assertEquals(0uL, value.cloud!!.remaining); assertNull(value.execution); assertEquals("AUTH_REQUIRED", value.executionError)
        assertNull(value.cloud.copy(limit = null).remaining)
        assertEquals(10uL, value.cloud.copy(committed = 30u, reserved = 10u, limit = 50u).remaining)
        assertTrue(runCatching { parseMembershipUsage(Json.parseToJsonElement("""{"cloud":null,"execution":null}""")) }.isFailure)
        assertTrue(runCatching { parseMembershipUsage(Json.parseToJsonElement("""{"cloud":null,"cloud_error":"UNAVAILABLE","execution":{"month":202613,"allowed":20,"charged":1,"remaining":19,"valid_until_ms":1000},"execution_error":null}""")) }.isFailure)
    }
    @Test fun catalogIgnoresLegacyWalletFieldsAndDoesNotInventNativePrices() {
        val plans = membershipTiers.map { tier -> Json.parseToJsonElement("""{"plan_id":"$tier","price_cents":987654321,"limits":{"storage_bytes":100,"active_channels":2,"monthly_execution_units":5,"active_devices":2,"backup_max_file_bytes":100,"file_request_links":0,"team_wallets":null}}""") }
        val value = parseMembershipCatalog(buildJsonObject { put("plans", JsonArray(plans.reversed())); put("wallet_quotas_error", "UNAVAILABLE") })
        assertEquals(membershipTiers, value.plans.map { it.tier })
        assertTrue(value.plans.all { it.limits.agentIds == null })
        val seatLimits = listOf(1, 3, 5, 10)
        val current = plans.mapIndexed { index, old ->
            JsonObject(old.jsonObject + ("limits" to JsonObject(old.jsonObject.getValue("limits").jsonObject + ("agent_ids" to JsonPrimitive(seatLimits[index])))))
        }
        assertEquals(seatLimits.map { it.toULong() }, parseMembershipCatalog(buildJsonObject { put("plans", JsonArray(current)) }).plans.map { it.limits.agentIds })
        assertTrue(runCatching { parseMembershipCatalog(buildJsonObject { put("plans", JsonArray(plans.dropLast(1))) }) }.isFailure)
        assertTrue(runCatching { parseMembershipCatalog(buildJsonObject { put("plans", JsonArray(plans.dropLast(1) + plans.first())) }) }.isFailure)
    }
    @Test fun promoPreviewAndRedemptionValidateKnownPlansAndStatuses() {
        val eligible = parsePromoPreview(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":true,"reason":null,"title":"Play Review","plan":"Plus","duration_days":30,"expires_at_ms":999999}"""))
        assertTrue(eligible.eligible); assertEquals("Plus", eligible.plan); assertEquals(30uL, eligible.durationDays); assertNull(eligible.reason)

        val rejected = parsePromoPreview(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":false,"status":"rejected","reason":"PROMO_EXHAUSTED"}"""))
        assertFalse(rejected.eligible); assertEquals("PROMO_EXHAUSTED", rejected.reason); assertNull(rejected.plan)

        val applied = parsePromoRedemption(Json.parseToJsonElement("""{"grant_id":"g1","account":"0123456789abcdefghij","status":"applied","reason":null,"plan":"Plus","expires_at_ms":999999,"synced":true}"""))
        assertEquals("applied", applied.status); assertEquals("Plus", applied.plan); assertTrue(applied.synced)

        val pending = parsePromoRedemption(Json.parseToJsonElement("""{"grant_id":"g2","account":"0123456789abcdefghij","status":"pending","reason":null,"plan":"Plus","expires_at_ms":999999,"synced":false}"""))
        assertEquals("pending", pending.status); assertFalse(pending.synced)

        val refused = parsePromoRedemption(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":false,"status":"rejected","reason":"PROMO_ALREADY_CLAIMED"}"""))
        assertEquals("rejected", refused.status); assertEquals("PROMO_ALREADY_CLAIMED", refused.reason); assertFalse(refused.synced)

        assertTrue(runCatching { parsePromoPreview(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":true,"plan":"Enterprise"}""")) }.isFailure)
        assertTrue(runCatching { parsePromoPreview(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":true}""")) }.isFailure)
        assertTrue(runCatching { parsePromoPreview(Json.parseToJsonElement("""{"account":"0123456789abcdefghij","eligible":true,"plan":"Plus","duration_days":0,"expires_at_ms":100}""")) }.isFailure)
        assertTrue(runCatching { parsePromoRedemption(Json.parseToJsonElement("""{"status":"unknown"}""")) }.isFailure)
    }

    @Test fun previousLimitIsUnavailableWhilePlanIsUnknown() {
        val cloud = Json.parseToJsonElement("""{"status":"unknown","committed":11,"reserved":2,"storage_limit":99}""")
        val usage = parseMembershipUsage(buildJsonObject {
            put("cloud", cloud)
            put("execution_error", "AUTH_REQUIRED")
        }).cloud!!
        assertEquals(13uL, usage.used)
        assertNull(usage.remaining)
        assertNull(parseBackupCapacity(cloud).remaining)
    }

    @Test fun cloudStorageBreakdownParsesCategoriesSortsBySizeAndHandlesPendingCleanup() {
        val sample = parseCloudStorageBreakdown(
            Json.parseToJsonElement(
                """
                {
                  "reserved": 100,
                  "committed": 5000,
                  "storage_limit": 10000,
                  "available": 4900,
                  "status": "within_limit",
                  "backups": { "reserved": 0, "committed": 0, "items": 0 },
                  "links": { "reserved": 100, "committed": 3000, "items": 3 },
                  "vault": { "reserved": 0, "committed": 400, "items": 2 },
                  "email": { "reserved": 0, "committed": 1200, "items": 2 },
                  "channels": { "reserved": 0, "committed": 0, "items": 0 },
                  "file_requests": { "reserved": 0, "committed": 0, "items": 0 },
                  "pending_release": { "reserved": 0, "committed": 400, "items": 1 },
                  "other": { "reserved": 0, "committed": 0, "items": 0 },
                  "cleanup_errors": 1,
                  "reconciled": true
                }
                """.trimIndent()
            )
        )
        assertEquals(5100uL, sample.used)
        assertEquals(4900uL, sample.available)
        assertEquals(1uL, sample.cleanupErrors)
        assertTrue(sample.reconciled)
        val rows = sample.rows()
        assertEquals(
            listOf(
                CloudBreakdownKind.Links to 3100uL,
                CloudBreakdownKind.Email to 1200uL,
                CloudBreakdownKind.Vault to 400uL,
                CloudBreakdownKind.PendingRelease to 400uL,
                CloudBreakdownKind.Backups to 0uL,
                CloudBreakdownKind.Channels to 0uL,
                CloudBreakdownKind.FileRequests to 0uL,
            ),
            rows.map { it.kind to it.bytes }
        )
        assertFalse(rows.any { it.kind == CloudBreakdownKind.Other })
        assertTrue(rows.first().shareFraction > 0.6f)
        val tiny = sample.copy(email = CloudStorageCategory(0uL, 1uL, 1uL))
        assertEquals(1f / 5100f, tiny.rows().first { it.kind == CloudBreakdownKind.Email }.shareFraction, 0.000001f)
        val membership = MembershipCloudUsage(80uL, 10uL, 100uL, 3uL, 5uL).displaying(sample)
        assertEquals(5100uL, membership.used)
        assertEquals(4900uL, membership.remaining)
        assertEquals(3uL, membership.channels)
        val capacity = BackupCapacity(10uL, 100uL, 80uL, 10uL, null).displaying(sample)
        assertEquals(4900uL, capacity.remaining)
        assertEquals(10uL, capacity.fileLimit)
    }
}
