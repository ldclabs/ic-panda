package net.dmsg.android.core

import kotlinx.serialization.json.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import net.dmsg.core.*

data class AccountDevice(
    val id: String,
    val role: String,
    val capabilities: List<String>,
    val addedAt: ULong,
    val addedBy: String?,
    val revokedAt: ULong?,
    val current: Boolean,
    val label: String? = null,
    val platform: String? = null,
) {
    val managesAccount: Boolean get() = revokedAt == null && role == "Administrator" && "RootManage" in capabilities
    fun displayTitle(currentFallback: String, roleText: String): String =
        label?.takeIf { it.isNotBlank() } ?: if (current) currentFallback else roleText
}

data class ReplaceableDevice(
    val id: String,
    val role: String,
    val capabilities: List<String>,
    val label: String? = null,
    val platform: String? = null,
    val current: Boolean = false,
) {
    /** Only an administrator that manages the content root can hand over to a new device. */
    val canHandOver: Boolean get() = role == "Administrator" && "RootManage" in capabilities

    fun displayLabel(roleText: String): String {
        val base = label?.takeIf { it.isNotBlank() } ?: roleText
        val plat = platform?.takeIf { it.isNotBlank() }?.let { " ($it)" }.orEmpty()
        return "$base$plat · ${id.take(8)}"
    }
}

data class DeviceQuota(
    val plan: String?,
    val deviceCount: Int,
    val deviceLimit: Int,
    val quotaFull: Boolean,
    val replaceableDevices: List<ReplaceableDevice>,
)

fun parseDeviceQuota(row: JsonObject?): DeviceQuota? {
    val quota = row ?: return null
    val limit = quota.int("device_limit", 0)
    if (limit <= 0 && !quota.containsKey("replaceable_devices")) return null
    return DeviceQuota(
        plan = quota.text("plan"),
        deviceCount = quota.int("device_count", 0),
        deviceLimit = limit,
        quotaFull = quota.flag("quota_full"),
        replaceableDevices = quota.optionalRows("replaceable_devices").map {
            ReplaceableDevice(
                id = it.required("device_id"),
                role = it.text("role") ?: "Member",
                capabilities = it.strings("capabilities"),
                label = it.text("label"),
                platform = it.text("platform"),
                current = it.flag("current"),
            )
        },
    )
}

data class AccountDevices(val account: String, val home: String, val version: ULong, val epoch: ULong, val rootState: String, val rootGeneration: ULong, val devices: List<AccountDevice>) {
    val canManage: Boolean get() = devices.any { it.current && it.managesAccount }
}
data class LoginIdentity(val principal: String, val current: Boolean)
data class PqSecurityStatus(
    val pqLock: Boolean,
    val pqRootStrict: Boolean,
    val pqSinceGeneration: ULong?,
    val contentRecovery: String,
    val offlineKitId: String?,
    val offlineRkPub: String?,
    val offlineRecoveryReady: Boolean,
    val rootSuite: String?,
    val allVaultDevicesPq: Boolean,
    val devicesWithoutPq: ULong,
)
data class AccountSecurity(val logins: List<LoginIdentity>, val recoveryDelayMs: ULong, val recoveryEnabled: Boolean, val recoveryUpdating: Boolean, val pq: PqSecurityStatus? = null)
data class HardwareKey(val id: String, val registeredAt: ULong, val registeredBy: String, val here: Boolean, val biometryOnly: Boolean?, val changed: Boolean?)
data class HardwareDevice(val id: String, val current: Boolean, val key: String?)
data class HardwareSecurity(val available: Boolean, val canManage: Boolean, val bound: Boolean, val boundAvailable: Boolean?, val biometry: Boolean, val key: HardwareKey?, val waiting: List<String>, val policy: List<String>, val devices: List<HardwareDevice>, val boundBiometryOnly: Boolean?, val backgroundOnline: Boolean, val residentAgents: ULong, val hardwareTier: String? = null, val boundTier: String? = null, val bindingUpgradeAvailable: Boolean = false, val remoteKnown: Boolean = true, val localKnown: Boolean = true)
data class RecoveryPending(val id: String, val executeAfter: ULong, val expiresAt: ULong, val current: Boolean, val digest: String? = null)
data class RecoveryStatus(
    val account: String,
    val enabled: Boolean,
    val member: Boolean,
    val ready: Boolean,
    val delay: ULong,
    val pending: RecoveryPending?,
    val contentRecovery: String = if (enabled) "vetkd_classic" else "none",
    val offlineRecoveryEnabled: Boolean = false,
    val pqLock: Boolean = false,
    val canResetContentRoot: Boolean = false,
) {
    fun canRequest(now: ULong) = enabled && !member && (pending == null || now >= pending.expiresAt)
    fun canComplete(now: ULong) = enabled && (member || pending?.let { it.current && now >= it.executeAfter && now < it.expiresAt } == true)
}
fun parseDevices(value: JsonElement): AccountDevices {
    val row = value.objectValue()
    return AccountDevices(row.required("account"), row.required("home"), row.requiredUnsigned("account_version"), row.requiredUnsigned("security_epoch"), row.required("vault_write_state"), row.requiredUnsigned("root_generation"), row.rows("devices").map {
        AccountDevice(it.required("device_id"), it.required("role"), it.strings("capabilities"), it.requiredUnsigned("added_at"), it.text("added_by"), it.unsigned("revoked_at"), it.requiredFlag("current"), it.text("label"), it.text("platform"))
    })
}
fun parseSecurity(value: JsonElement): AccountSecurity {
    val row = value.objectValue()
    val recoveryEnabled = row.requiredFlag("recovery_enabled")
    val pq = row.objOrNull("pq")?.let {
        PqSecurityStatus(
            pqLock = it.flag("pq_lock"),
            pqRootStrict = it.flag("pq_root_strict"),
            pqSinceGeneration = it.unsigned("pq_since_generation"),
            contentRecovery = it.text("content_recovery") ?: if (recoveryEnabled) "vetkd_classic" else "none",
            offlineKitId = it.text("offline_kit_id"),
            offlineRkPub = it.text("offline_rk_pub"),
            offlineRecoveryReady = it.flag("offline_recovery_ready"),
            rootSuite = it.text("root_suite"),
            allVaultDevicesPq = it.flag("all_vault_devices_pq"),
            devicesWithoutPq = it.unsigned("devices_without_pq") ?: 0uL,
        )
    }
    return AccountSecurity(row.rows("logins").map { LoginIdentity(it.required("principal"), it.requiredFlag("current")) }, row.requiredUnsigned("recovery_delay_ms"), recoveryEnabled, row.requiredFlag("recovery_updating"), pq)
}
fun parseHardware(value: JsonElement): HardwareSecurity {
    val row = value.objectValue(); val unprotected = row["unprotected"]!!.objectValue()
    val key = row.objOrNull("key")?.let { HardwareKey(it.required("key_id"), it.requiredUnsigned("registered_at"), it.required("registered_by"), it.requiredFlag("here"), it.optionalFlag("biometry_only"), it.optionalFlag("fingerprints_changed")) }
    return HardwareSecurity(row.requiredFlag("available"), row.requiredFlag("can_manage_policy"), row.requiredFlag("device_bound"), row.optionalFlag("bound_key_available"), row.requiredFlag("biometry"), key, row.strings("waiting"), row.strings("policy"), row.rows("devices").map { HardwareDevice(it.required("device_id"), it.requiredFlag("this_device"), it.text("key_id")) }, row.optionalFlag("bound_biometry_only"), unprotected.requiredFlag("background_online"), unprotected.requiredUnsigned("resident_agents"), row.text("hardware_tier"), row.text("bound_tier"), row.flag("binding_upgrade_available"), row.flag("remote_known", true), row.flag("local_known", true))
}
fun parseRecovery(value: JsonElement): RecoveryStatus {
    val row = value.objectValue()
    val enabled = row.requiredFlag("enabled")
    return RecoveryStatus(
        account = row.required("account"),
        enabled = enabled,
        member = row.requiredFlag("member"),
        ready = row.requiredFlag("ready"),
        delay = row.requiredUnsigned("recovery_delay_ms"),
        pending = row.objOrNull("pending")?.let { RecoveryPending(it.required("op_id"), it.requiredUnsigned("execute_after"), it.requiredUnsigned("expires_at"), it.requiredFlag("this_device"), it.required("digest").also { digest -> check(digest.matches(Regex("[a-f0-9]{64}"))) { "INTEGRITY_FAILED" } }) },
        contentRecovery = row.text("content_recovery") ?: if (enabled) "vetkd_classic" else "none",
        offlineRecoveryEnabled = row.flag("offline_recovery_enabled"),
        pqLock = row.flag("pq_lock"),
        canResetContentRoot = row.flag("can_reset_content_root"),
    )
}

data class HardwareDraft(val policy: Set<String> = emptySet(), val biometryOnly: Boolean = false)
data class RecoveryDraft(
    val enabled: Boolean = false,
    val days: Int = 3,
    val contentRecovery: String = "none",
    val pqLock: Boolean = false,
    val generatedKitId: String? = null,
    val generatedRkPub: String? = null,
    val generatedCardText: String? = null,
    val verifyInput: String = "",
    val kitVerified: Boolean = false,
)

class AccountCoordinator(private val client: ClientController) {
    val devices = ReadStore<AccountDevices>()
    val security = ReadStore<AccountSecurity>()
    val hardware = ReadStore<HardwareSecurity>()
    val recovery = ReadStore<RecoveryStatus>()
    private val mutableHardware = MutableStateFlow(HardwareDraft())
    val hardwareDraft = mutableHardware.asStateFlow()
    private val mutableRecovery = MutableStateFlow(RecoveryDraft())
    val recoveryDraft = mutableRecovery.asStateFlow()
    private var hardwareDirty = false
    private var recoveryDirty = false
    fun editHardware(value: HardwareDraft) { mutableHardware.value = value; hardwareDirty = true }
    fun editRecovery(value: RecoveryDraft) { mutableRecovery.value = value; recoveryDirty = true }
    fun devices() = client.display("account-summary", devices, ::parseDevices, key = "account:devices")
    fun renameDevice(deviceId: String, label: String?, onDone: () -> Unit = {}) {
        val cleaned = label?.trim()?.takeIf { it.isNotEmpty() }
        client.perform({ core ->
            core.setDeviceLabel(deviceId, cleaned)
            runCatching { core.retrySyncEarly(false); core.requestContentSync() }
        }, key = "account:device-label:$deviceId") {
            devices()
            onDone()
        }
    }
    fun security() {
        client.display("account", security, ::parseSecurity) {
            if (!recoveryDirty) {
                mutableRecovery.value = RecoveryDraft(
                    enabled = it.recoveryEnabled,
                    days = (it.recoveryDelayMs / 86_400_000uL).toInt().coerceIn(1, 7),
                    contentRecovery = it.pq?.contentRecovery ?: if (it.recoveryEnabled) "vetkd_classic" else "none",
                    pqLock = it.pq?.pqLock ?: false,
                )
            }
        }
        devices()
    }
    fun hardware() = client.display("hardware-security", hardware, ::parseHardware) {
        if (!hardwareDirty) mutableHardware.value = HardwareDraft(it.policy.toSet())
    }
    fun recovery() = client.display("recovery", recovery, ::parseRecovery)
    fun clear(retainForms: Boolean = false) {
        devices.reset(); security.reset(); hardware.reset(); recovery.reset()
        if (!retainForms) { mutableHardware.value = HardwareDraft(); mutableRecovery.value = RecoveryDraft(); hardwareDirty = false; recoveryDirty = false }
    }
}
