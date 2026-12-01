package net.dmsg.android.core

import kotlinx.serialization.json.Json
import org.junit.Assert.*
import org.junit.Test

class AccountModelsTest {
    @Test fun onlyActiveAdministratorsWithRootManageCanChangeSecurity() {
        val device = AccountDevice("d", "Administrator", listOf("RootManage"), 1u, null, null, true)
        assertTrue(device.managesAccount)
        assertFalse(device.copy(revokedAt = 2u).managesAccount)
        assertFalse(device.copy(capabilities = listOf("VaultUnlock")).managesAccount)
        assertFalse(device.copy(role = "Member").managesAccount)
    }

    @Test fun recoveryMustBeEnabledAndRespectBothBoundsAndTheRequestingDevice() {
        val value = RecoveryStatus("account", true, false, true, 86_400_000u, RecoveryPending("id", 10u, 20u, true))
        assertFalse(value.canComplete(9u)); assertTrue(value.canComplete(10u)); assertFalse(value.canComplete(20u))
        assertFalse(value.copy(enabled = false).canComplete(15u))
        assertFalse(value.copy(pending = value.pending!!.copy(current = false)).canComplete(15u))
        assertFalse(value.canRequest(19u)); assertTrue(value.canRequest(20u))
        assertFalse(value.copy(member = true).canRequest(30u))
        assertTrue(value.copy(member = true, pending = null).canComplete(30u))
    }

    @Test fun incompleteSecurityPolicyIsNotTreatedAsDisabledRecovery() {
        assertThrows(IllegalStateException::class.java) { parseSecurity(Json.parseToJsonElement("""{"logins":[],"recovery_delay_ms":259200000,"recovery_updating":false}""")) }
        val parsed = parseSecurity(Json.parseToJsonElement("""{"logins":[],"recovery_delay_ms":18446744073709551615,"recovery_enabled":true,"recovery_updating":true}"""))
        assertEquals(ULong.MAX_VALUE, parsed.recoveryDelayMs)
        assertTrue(parsed.recoveryEnabled); assertTrue(parsed.recoveryUpdating)
    }

    @Test fun parsesPqSecurityHardwareTiersAndRecoveryCapabilities() {
        val sec = parseSecurity(Json.parseToJsonElement("""{"logins":[],"recovery_delay_ms":259200000,"recovery_enabled":true,"recovery_updating":false,"pq":{"pq_lock":true,"pq_root_strict":true,"pq_since_generation":4,"content_recovery":"offline_pq_kit","offline_kit_id":"kit1","offline_rk_pub":"abcd","offline_recovery_ready":true,"root_suite":"dmsg-root-v4","all_vault_devices_pq":true,"devices_without_pq":0}}"""))
        val pq = requireNotNull(sec.pq)
        assertTrue(pq.pqLock)
        assertTrue(pq.pqRootStrict)
        assertEquals(4uL, pq.pqSinceGeneration)
        assertEquals("offline_pq_kit", pq.contentRecovery)
        assertEquals("kit1", pq.offlineKitId)
        assertEquals("abcd", pq.offlineRkPub)
        assertTrue(pq.offlineRecoveryReady)
        assertEquals("dmsg-root-v4", pq.rootSuite)
        assertTrue(pq.allVaultDevicesPq)
        assertEquals(0uL, pq.devicesWithoutPq)

        val hw = parseHardware(Json.parseToJsonElement("""{"available":true,"can_manage_policy":true,"device_bound":true,"bound_key_available":true,"biometry":true,"key":null,"waiting":[],"policy":[],"devices":[],"bound_biometry_only":false,"unprotected":{"background_online":false,"resident_agents":0},"hardware_tier":"strongbox_wrapped","bound_tier":"tee_wrapped","binding_upgrade_available":true}"""))
        assertEquals("strongbox_wrapped", hw.hardwareTier)
        assertEquals("tee_wrapped", hw.boundTier)
        assertTrue(hw.bindingUpgradeAvailable)

        val rec = parseRecovery(Json.parseToJsonElement("""{"account":"acct","enabled":true,"member":true,"ready":false,"recovery_delay_ms":259200000,"pending":null,"content_recovery":"offline_pq_kit","offline_recovery_enabled":true,"pq_lock":true,"can_reset_content_root":true}"""))
        assertEquals("offline_pq_kit", rec.contentRecovery)
        assertTrue(rec.offlineRecoveryEnabled)
        assertTrue(rec.pqLock)
        assertTrue(rec.canResetContentRoot)
    }
}
