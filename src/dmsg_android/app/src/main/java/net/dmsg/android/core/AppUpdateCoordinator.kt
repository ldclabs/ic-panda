package net.dmsg.android.core

import java.net.URI
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import net.dmsg.core.AppUpdateInfo
import net.dmsg.core.MobileEngine
import org.json.JSONObject

data class AppUpdate(val version: String, val versionCode: ULong, val required: Boolean, val storeUrl: String)

data class AppUpdateUiState(
    val update: AppUpdate? = null,
    val upToDate: Boolean = false,
    val checking: Boolean = false,
    val checkFailed: Boolean = false,
    val prompt: AppUpdate? = null,
)

/** Checks the configured relay's `/public/client-versions` manifest and manages update prompts. */
class AppUpdateCoordinator internal constructor(
    private val scope: CoroutineScope,
    private val hasGms: Boolean,
    private val automaticEnabled: Boolean,
    private val currentVersion: String,
    private val currentBuild: ULong,
    private val persist: () -> Unit,
    private val fdroidManaged: Boolean = false,
    private val nowMs: () -> Long = System::currentTimeMillis,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    private val fetch: suspend (platform: String, version: String, build: ULong) -> AppUpdateInfo?,
) {
    constructor(
        scope: CoroutineScope,
        hasGms: Boolean,
        automaticEnabled: Boolean,
        currentVersion: String,
        currentBuild: ULong,
        engineProvider: () -> MobileEngine?,
        persist: () -> Unit,
        fdroidManaged: Boolean = false,
    ) : this(
        scope = scope,
        hasGms = hasGms,
        automaticEnabled = automaticEnabled,
        currentVersion = currentVersion,
        currentBuild = currentBuild,
        persist = persist,
        fdroidManaged = fdroidManaged,
        fetch = { platform, version, build ->
            engineProvider()?.checkAppUpdate(platform, version, build)
        },
    )

    private val mutable = MutableStateFlow(AppUpdateUiState())
    val state = mutable.asStateFlow()

    private var lastCheckAtMs: Long = 0L
    private var dismissedVersionCode: ULong? = null
    private var handledRequiredVersionCode: ULong? = null
    private var activeJob: Job? = null

    private val platform: String get() = if (hasGms) "android_gms" else "android_direct"

    fun restore(saved: JSONObject?) {
        dismissedVersionCode = saved?.optString("dismissed_version_code")?.toULongOrNull()
        if (saved == null || saved.optString("checked_build").toULongOrNull() != currentBuild) return
        lastCheckAtMs = saved.optLong("checked_at_ms")
        val version = (saved.opt("latest_version") as? String)?.takeIf { it.isNotBlank() }
        val versionCode = saved.optString("latest_version_code").toULongOrNull()
        val update = if (version != null && versionCode != null) {
            AppUpdate(version, versionCode, saved.optBoolean("required"), validatedStoreUrl(saved.opt("store_url") as? String, hasGms, fdroidManaged))
        } else null
        mutable.value = AppUpdateUiState(update = update, upToDate = saved.optBoolean("up_to_date"))
    }

    fun snapshotPreferences(): JSONObject {
        val result = mutable.value
        return JSONObject()
            .put("checked_build", currentBuild.toString())
            .put("checked_at_ms", lastCheckAtMs)
            .put("dismissed_version_code", dismissedVersionCode?.toString())
            .put("up_to_date", result.upToDate)
            .put("latest_version", result.update?.version)
            .put("latest_version_code", result.update?.versionCode?.toString())
            .put("required", result.update?.required)
            .put("store_url", result.update?.storeUrl)
    }

    /** Clears the active prompt after the person chooses "Update" to visit the store. */
    fun acknowledgeOpenStore() {
        val current = mutable.value.prompt ?: return
        if (current.required) handledRequiredVersionCode = current.versionCode
        mutable.update { it.copy(prompt = null) }
    }

    /** Dismisses the active prompt when the person chooses "Later". */
    fun dismissPrompt() {
        val current = mutable.value.prompt ?: return
        mutable.update { it.copy(prompt = null) }
        if (current.required) {
            handledRequiredVersionCode = current.versionCode
        } else {
            dismissedVersionCode = current.versionCode
            persist()
        }
    }

    /** Silently checks for updates when the throttle window has elapsed. */
    fun checkAutomaticallyIfDue() {
        if (!automaticEnabled || mutable.value.checking) return
        val now = nowMs()
        if (lastCheckAtMs > 0L && now >= lastCheckAtMs && now - lastCheckAtMs < AUTOMATIC_CHECK_INTERVAL_MS) return
        runCheck(manual = false, timestamp = now)
    }

    /** Explicit check requested from About dMsg; reports up-to-date, available, or failure. */
    fun checkManually() {
        if (mutable.value.checking) return
        runCheck(manual = true, timestamp = nowMs())
    }

    fun stop() {
        activeJob?.cancel()
        activeJob = null
        mutable.update { it.copy(checking = false) }
    }

    private fun runCheck(manual: Boolean, timestamp: Long) {
        mutable.update { it.copy(checking = true, checkFailed = false) }
        activeJob = scope.launch {
            val info = try {
                withContext(ioDispatcher) { fetch(platform, currentVersion, currentBuild) }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                null
            }
            if (info == null) {
                mutable.update { it.copy(checking = false, checkFailed = manual) }
                return@launch
            }
            lastCheckAtMs = timestamp
            apply(info, manual)
            persist()
        }
    }

    private fun apply(info: AppUpdateInfo, manual: Boolean) {
        val version = info.latestVersion
        val versionCode = info.latestVersionCode
        val update = if (version != null && versionCode != null && info.status in setOf("required", "available")) {
            AppUpdate(version, versionCode, info.status == "required", validatedStoreUrl(info.storeUrl, hasGms, fdroidManaged))
        } else null
        val upToDate = info.status == "up_to_date" && version != null
        val prompt = update?.takeIf {
            val handled = if (it.required) handledRequiredVersionCode else dismissedVersionCode
            it == mutable.value.prompt || (!manual && it.versionCode != handled)
        }
        mutable.value = AppUpdateUiState(update = update, upToDate = upToDate, checkFailed = manual && update == null && !upToDate, prompt = prompt)
    }

    companion object {
        const val AUTOMATIC_CHECK_INTERVAL_MS = 12L * 60L * 60L * 1000L
        const val PLAY_STORE_URL = "https://play.google.com/store/apps/details?id=net.dmsg.android"
        const val DIRECT_RELEASE_URL = "https://github.com/ldclabs/ic-panda/releases"
        const val FDROID_STORE_URL = "https://f-droid.org/packages/net.dmsg.android/"
        private val FDROID_INSTALLERS = setOf(
            "org.fdroid.fdroid",
            "org.fdroid.basic",
            "org.fdroid.fdroid.privileged",
            "com.machiav3lli.fdroid",
            "com.looker.droidify",
            "in.sunilpaulmathew.izzyondroid",
            "eu.bubu1.fdroidclassic",
        )

        fun isFdroidInstaller(installerPackage: String?): Boolean = installerPackage in FDROID_INSTALLERS

        fun validatedStoreUrl(raw: String?, hasGms: Boolean, fdroidManaged: Boolean = false): String {
            val fallback = when {
                hasGms -> PLAY_STORE_URL
                fdroidManaged -> FDROID_STORE_URL
                else -> DIRECT_RELEASE_URL
            }
            if (raw.isNullOrBlank()) return fallback
            val uri = runCatching { URI(raw) }.getOrNull() ?: return fallback
            if (uri.scheme != "https" || uri.userInfo != null) return fallback
            if (uri.port != -1 && uri.port != 443) return fallback
            val allowed = when {
                hasGms -> {
                    val ids = uri.rawQuery.orEmpty().split('&').filter { it.substringBefore('=') == "id" }
                    uri.host == "play.google.com" && uri.rawPath == "/store/apps/details" &&
                        ids.singleOrNull() == "id=net.dmsg.android"
                }
                fdroidManaged -> {
                    val path = uri.rawPath.orEmpty()
                    uri.host == "f-droid.org" &&
                        (path == "/packages/net.dmsg.android" || path == "/packages/net.dmsg.android/")
                }
                else -> {
                    val path = uri.rawPath.orEmpty()
                    uri.host == "dmsg.net" ||
                        (uri.host == "f-droid.org" &&
                            (path == "/packages/net.dmsg.android" || path == "/packages/net.dmsg.android/")) ||
                        (uri.host == "github.com" &&
                            (path == "/ldclabs/ic-panda/releases" || path.startsWith("/ldclabs/ic-panda/releases/")))
                }
            }
            return if (allowed) raw else fallback
        }
    }
}
