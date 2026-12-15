package net.dmsg.android

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import android.view.View
import android.view.ViewTreeObserver
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.browser.auth.AuthTabIntent
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsIntent
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import net.dmsg.android.core.LoginCallback
import net.dmsg.android.platform.InternalIntents
import net.dmsg.android.platform.RecentsPrivacy
import net.dmsg.android.platform.safeWebUrl
import net.dmsg.android.ui.DMsgApp

class MainActivity : ComponentActivity() {
    override fun attachBaseContext(newBase: Context) = super.attachBaseContext(net.dmsg.android.platform.AppLanguage.wrap(newBase))
    private val client get() = (application as DMsgApplication).client
    private var callback: String? = null
    private val loginLauncher = AuthTabIntent.registerActivityResultLauncher(this) { result ->
        when (result.resultCode) {
            AuthTabIntent.RESULT_OK -> {
                val url = result.resultUri?.toString()
                if (url != null && LoginCallback.valid(url)) {
                    callback = url
                    if (hasWindowFocus()) consumeCallback()
                } else client.browserLoginFailed("INVALID_LINK")
            }
            AuthTabIntent.RESULT_CANCELED -> client.browserLoginFailed("CANCELLED")
            AuthTabIntent.RESULT_VERIFICATION_FAILED -> client.browserLoginFailed("LOGIN_DOMAIN_UNVERIFIED")
            AuthTabIntent.RESULT_VERIFICATION_TIMED_OUT -> client.browserLoginFailed("AUTHENTICATION_TIMEOUT")
            else -> client.browserLoginFailed("UNAVAILABLE")
        }
    }
    private val screenOff = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) { if (intent.action == Intent.ACTION_SCREEN_OFF) client.lock() }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        net.dmsg.android.platform.AppLanguage.applyToWindow(this)
        client.navigation.restore(savedInstanceState?.getString("workspace-navigation"))
        RecentsPrivacy(this).install()
        enableEdgeToEdge()
        if (savedInstanceState == null) receive(intent)
        ContextCompat.registerReceiver(this, screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), ContextCompat.RECEIVER_NOT_EXPORTED)
        setContent {
            DMsgApp(client,
                browser = { url ->
                    val safe = safeWebUrl(url)
                    if (safe == null) client.showError("INVALID_LINK")
                    else runCatching { CustomTabsIntent.Builder().build().launchUrl(this, Uri.parse(safe)) }
                        .onFailure { client.showError("UNAVAILABLE") }
                },
                openLogin = ::openLogin,
                share = { file, mime ->
                    client.beginExternalInteraction()
                    runCatching {
                        val uri = FileProvider.getUriForFile(this, "$packageName.files", file)
                        startActivity(Intent.createChooser(Intent(Intent.ACTION_SEND).apply {
                            type = mime.ifBlank { "application/octet-stream" }
                            putExtra(Intent.EXTRA_STREAM, uri)
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        }, null))
                    }.onFailure { client.showError("UNAVAILABLE") }
                })
        }
        holdSplashWhileStarting()
    }

    /** Keeps the system splash up while the local engine opens, then fades it, so a cold start never shows a spinner frame. */
    private fun holdSplashWhileStarting() {
        val content = findViewById<View>(android.R.id.content)
        val deadline = SystemClock.uptimeMillis() + 2_000
        content.viewTreeObserver.addOnPreDrawListener(object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                if (client.state.value.starting && SystemClock.uptimeMillis() < deadline) return false
                content.viewTreeObserver.removeOnPreDrawListener(this)
                return true
            }
        })
        splashScreen.setOnExitAnimationListener { splash ->
            splash.iconView?.animate()?.scaleX(1.08f)?.scaleY(1.08f)?.setDuration(240)?.start()
            splash.animate().alpha(0f).setDuration(240).withEndAction(splash::remove).start()
        }
    }

    internal fun openLogin(url: String) {
        val safe = safeWebUrl(url)?.takeIf { it.startsWith("https://", ignoreCase = true) }
            ?: throw IllegalStateException("INVALID_LINK")
        val uri = Uri.parse(safe)
        val browser = CustomTabsClient.getPackageName(this, null)
        if (browser != null && CustomTabsClient.isAuthTabSupported(this, browser)) {
            val tab = AuthTabIntent.Builder().build()
            tab.intent.setPackage(browser)
            tab.launch(loginLauncher, uri, LoginCallback.HOST, LoginCallback.PATH)
        } else {
            // Older browsers return through the verified App Link. Closing their tab
            // must not deliver a competing cancellation to the Activity Result launcher.
            val tab = CustomTabsIntent.Builder().build()
            tab.intent.setPackage(browser)
            tab.launchUrl(this, uri)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) { super.onWindowFocusChanged(hasFocus); if (hasFocus) { client.clipboard.clearExpired(); consumeCallback(); client.tryAutomaticUnlock() } }

    override fun onNewIntent(intent: Intent) { super.onNewIntent(intent); receive(intent); if (hasWindowFocus()) consumeCallback() }
    override fun onSaveInstanceState(outState: Bundle) { outState.putString("workspace-navigation", client.navigation.save()); super.onSaveInstanceState(outState) }
    private fun receive(intent: Intent) {
        if (client.incoming.receive(intent)) {
            callback = null
            // The bounded intake copied its inputs. Do not replay parcelled
            // text/URIs on recreation or reinterpret SEND data as navigation.
            setIntent(Intent(this, MainActivity::class.java))
            return
        }
        if (intent.action == net.dmsg.android.platform.SystemNotices.OPEN) {
            if (InternalIntents.verified(this, intent)) {
                val route = runCatching { if (intent.getIntExtra("version", 0) == 1) net.dmsg.android.core.NoticeRoute.parse(intent.getStringExtra("route")) else null }.getOrNull()
                if (route != null) client.requestNotice(route) else client.showError("INVALID_LINK")
            }
            callback = null; setIntent(Intent(this, MainActivity::class.java)); return
        }
        if (intent.action == net.dmsg.android.platform.CipherTransferService.OPEN) {
            if (InternalIntents.verified(this, intent)) {
                client.requestWorkspace(net.dmsg.android.core.WorkspaceLink("transfers"))
            }
            callback = null; setIntent(Intent(this, MainActivity::class.java)); return
        }
        callback = intent.dataString?.takeIf { it.length <= 96 * 1024 }
        intent.data = null
        setIntent(Intent(intent).setData(null))
    }
    private fun consumeCallback() { callback?.let { callback = null; client.acceptCallback(it) } }

    override fun onStart() { super.onStart(); client.prompts.attach(this); client.passkeys.attach(this); (application as DMsgApplication).mainStarted() }
    override fun onResume() { super.onResume(); consumeCallback() }
    override fun onStop() { client.prompts.detach(this); (application as DMsgApplication).mainStopped(); super.onStop() }
    override fun onDestroy() { unregisterReceiver(screenOff); client.prompts.detach(this); client.passkeys.detach(this); super.onDestroy() }
    override fun onUserInteraction() { super.onUserInteraction(); client.activity() }
}
