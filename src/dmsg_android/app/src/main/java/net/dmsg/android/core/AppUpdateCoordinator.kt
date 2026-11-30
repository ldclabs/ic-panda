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

enum class AppUpdateKind { Idle, Checking, UpToDate, Available, Required, Failed }

data class AppUpdatePrompt(val version: String, val required: Boolean, val storeUrl: String)

data class AppUpdateUiState(
    val kind: AppUpdateKind = AppUpdateKind.Idle,
    val checking: Boolean = false,
    val latestVersion: String? = null,
    val storeUrl: String? = null,
    val prompt: AppUpdatePrompt? = null,
) {
    val hasUpdate: Boolean get() = kind == AppUpdateKind.Available || kind == AppUpdateKind.Required
    val required: Boolean get() = kind == AppUpdateKind.Required
}

data class AppUpdatePreferences(val lastCheckAtMs: Long? = null, val dismissedVersion: String? = null)

/** Checks the configured relay's `/public/client-versions` manifest and manages update prompts. */
class AppUpdateCoordinator internal constructor(
    private val scope: CoroutineScope,
    private val hasGms: Boolean,
    private val automaticEnabled: Boolean,
    private val currentVersion: String,
    private val currentBuild: ULong,
    private val persist: () -> Unit,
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
    ) : this(
        scope = scope,
        hasGms = hasGms,
        automaticEnabled = automaticEnabled,
        currentVersion = currentVersion,
        currentBuild = currentBuild,
        persist = persist,
        fetch = { platform, version, build ->
            engineProvider()?.checkAppUpdate(platform, version, build)
        },
    )

    private val mutable = MutableStateFlow(AppUpdateUiState())
    val state = mutable.asStateFlow()

    private var lastCheckAtMs: Long = 0L
    private var dismissedVersion: String? = null
    private var promptedRequiredInSession = false
    private var activeJob: Job? = null

    private val platform: String get() = if (hasGms) "android_gms" else "android_direct"

    fun restore(lastCheckAtMs: Long?, dismissedVersion: String?) {
        this.lastCheckAtMs = lastCheckAtMs?.takeIf { it > 0L } ?: 0L
        this.dismissedVersion = dismissedVersion?.takeIf { it.isNotBlank() }
    }

    fun snapshotPreferences(): AppUpdatePreferences =
        AppUpdatePreferences(lastCheckAtMs = lastCheckAtMs.takeIf { it > 0L }, dismissedVersion = dismissedVersion)

    /** Clears the active prompt after the person chooses "Update" to visit the store. */
    fun acknowledgeOpenStore() {
        val current = mutable.value.prompt ?: return
        if (current.required) promptedRequiredInSession = true
        mutable.update { it.copy(prompt = null) }
    }

    /** Dismisses the active prompt when the person chooses "Later". */
    fun dismissPrompt() {
        val current = mutable.value.prompt ?: return
        mutable.update { it.copy(prompt = null) }
        if (current.required) {
            promptedRequiredInSession = true
        } else if (dismissedVersion != current.version) {
            dismissedVersion = current.version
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
        val version = currentVersion.trim()
        if (version.isEmpty()) {
            if (manual) mutable.update { it.copy(kind = AppUpdateKind.Failed, checking = false) }
            return
        }
        mutable.update { it.copy(checking = true, kind = if (manual) AppUpdateKind.Checking else it.kind) }
        activeJob?.cancel()
        activeJob = scope.launch {
            try {
                val info = withContext(ioDispatcher) { fetch(platform, version, currentBuild) }
                if (info == null) {
                    mutable.update { it.copy(checking = false, kind = if (manual) AppUpdateKind.Failed else it.kind) }
                    return@launch
                }
                lastCheckAtMs = timestamp
                apply(info, manual)
                persist()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Throwable) {
                mutable.update { it.copy(checking = false, kind = if (manual) AppUpdateKind.Failed else it.kind) }
            }
        }
    }

    internal fun apply(info: AppUpdateInfo, manual: Boolean) {
        val url = validatedStoreUrl(info.storeUrl, hasGms)
        val version = info.latestVersion?.trim()?.takeIf { it.isNotEmpty() }
        when {
            info.status == "required" && version != null -> {
                val showPrompt = !manual && !promptedRequiredInSession
                mutable.value = AppUpdateUiState(
                    kind = AppUpdateKind.Required,
                    checking = false,
                    latestVersion = version,
                    storeUrl = url,
                    prompt = if (showPrompt) AppUpdatePrompt(version, required = true, storeUrl = url) else mutable.value.prompt,
                )
            }
            info.status == "available" && version != null -> {
                val showPrompt = !manual && dismissedVersion != version
                mutable.value = AppUpdateUiState(
                    kind = AppUpdateKind.Available,
                    checking = false,
                    latestVersion = version,
                    storeUrl = url,
                    prompt = if (showPrompt) AppUpdatePrompt(version, required = false, storeUrl = url) else mutable.value.prompt,
                )
            }
            else -> {
                mutable.value = AppUpdateUiState(
                    kind = AppUpdateKind.UpToDate,
                    checking = false,
                    latestVersion = version,
                    storeUrl = null,
                    prompt = null,
                )
            }
        }
    }

    companion object {
        const val AUTOMATIC_CHECK_INTERVAL_MS = 12L * 60L * 60L * 1000L
        const val PLAY_STORE_URL = "https://play.google.com/store/apps/details?id=net.dmsg.android"
        const val PLAY_MARKET_URI = "market://details?id=net.dmsg.android"
        const val DIRECT_RELEASE_URL = "https://github.com/ldclabs/ic-panda/releases"

        fun isPlayListing(url: String): Boolean {
            val uri = runCatching { URI(url) }.getOrNull() ?: return false
            if (uri.scheme != "https" || uri.userInfo != null) return false
            if (uri.host != "play.google.com" || uri.path != "/store/apps/details") return false
            val params = uri.rawQuery.orEmpty().split("&")
            return params.any { it == "id=net.dmsg.android" }
        }

        fun validatedStoreUrl(raw: String?, hasGms: Boolean): String {
            val fallback = if (hasGms) PLAY_STORE_URL else DIRECT_RELEASE_URL
            if (raw.isNullOrBlank()) return fallback
            val uri = runCatching { URI(raw) }.getOrNull() ?: return fallback
            if (uri.scheme != "https" || uri.userInfo != null) return fallback
            val allowed = if (hasGms) {
                isPlayListing(raw)
            } else {
                (uri.host == "github.com" && uri.path.orEmpty().startsWith("/ldclabs/ic-panda/releases")) ||
                    uri.host == "dmsg.net"
            }
            return if (allowed) raw else fallback
        }
    }
}
