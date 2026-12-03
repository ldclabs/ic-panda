package net.dmsg.android.ui

import android.content.Intent
import android.net.Uri
import android.view.View
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.viewinterop.AndroidView
import java.net.URI
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.IncomingShareStore
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.ListRow

internal class MailPickers(val importCard: () -> Unit, val exportCard: () -> Unit, val saveFile: (EmailAttachment) -> Unit)
internal val LocalMailPickers = staticCompositionLocalOf<MailPickers> { error("Missing mail document picker") }

@Composable internal fun rememberMailPickers(client: ClientController): MailPickers {
    val documents = client.mailDocuments
    val open = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { documents.result(it, importing = true) }
    val vcard = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/vcard")) { documents.result(it, importing = false) }
    val attachment = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { documents.result(it, importing = false) }
    return MailPickers(
        { if (documents.begin()) open.launch(arrayOf("text/vcard", "text/x-vcard", "text/directory", "application/octet-stream")) },
        { if (documents.begin()) vcard.launch("contacts.vcf") },
        { file -> if (documents.begin(file)) attachment.launch(IncomingShareStore.safeName(file.filename)) },
    )
}

@Composable internal fun MailAttachmentRow(file: EmailAttachment) {
    val pickers = LocalMailPickers.current
    val size = formatEmailSizeBytes(file.size)
    if (file.dataB64 == null) {
        ListRow(file.filename, supporting = size + " · " + str(R.string.text_unavailable_4ae32d2), icon = Icons.Outlined.AttachFile)
    } else ListRow(file.filename, supporting = size, icon = Icons.Outlined.SaveAlt) { pickers.saveFile(file) }
}

internal fun mailWebUrl(raw: String): String? = runCatching { URI(raw) }.getOrNull()
    ?.takeIf { it.scheme?.lowercase() in setOf("http", "https") && !it.host.isNullOrBlank() && it.userInfo == null }?.toASCIIString()

@Composable private fun mailBrowser(client: ClientController): (String) -> Unit {
    val context = LocalContext.current
    return { raw -> mailWebUrl(raw)?.let { url ->
        try {
            client.beginExternalInteraction()
            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE))
        } catch (_: android.content.ActivityNotFoundException) { client.showError("UNAVAILABLE") }
    } }
}

@Composable internal fun MailCloudRow(client: ClientController, cloud: EmailCloudAttachment) {
    val open = mailBrowser(client)
    ListRow(cloud.filename, supporting = str(R.string.email_cloud_link_badge) + " · " + formatEmailSizeBytes(cloud.size),
        icon = Icons.AutoMirrored.Outlined.OpenInNew, enabled = mailWebUrl(cloud.shareUrl) != null) { open(cloud.shareUrl) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun MailHtmlReader(title: String, html: String, remote: Boolean, client: ClientController, close: () -> Unit) {
    Dialog(onDismissRequest = close, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        SyncSystemBars()
        Scaffold(containerColor = MaterialTheme.colorScheme.card, topBar = {
            TopAppBar(title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                navigationIcon = { IconButton(onClick = close, modifier = Modifier.testTag("mail-formatted-close")) {
                    Icon(Icons.Outlined.Close, str(R.string.text_close_6cf4a77))
                } }, colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page))
        }) { padding ->
            Box(Modifier.fillMaxSize().padding(padding).padding(pagePadding())) { MailHtml(html, remote, client) }
        }
    }
}

@Composable private fun MailHtml(html: String, remote: Boolean, client: ClientController) {
    val open = mailBrowser(client)
    val text = MaterialTheme.colorScheme.onSurface.toArgb() and 0xFFFFFF
    val link = MaterialTheme.colorScheme.primary.toArgb() and 0xFFFFFF
    val zoom = (LocalDensity.current.fontScale * 100).toInt()
    // Only the core-sanitized document enters the view. Network images require per-message consent.
    val document = remember(html, remote, text, link) {
        val images = if (remote) "https: data:" else "data:"
        """<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1">
            <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src $images; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
            <meta name="referrer" content="no-referrer"><style>
            body {margin:0;font:1rem/1.5 sans-serif;overflow-wrap:anywhere;color:#${"%06x".format(text)}}
            a {color:#${"%06x".format(link)}} img,table {max-width:100%} pre {white-space:pre-wrap}
            </style></head><body dir="auto">$html</body></html>"""
    }
    key(document, zoom) {
        AndroidView(modifier = Modifier.fillMaxSize().testTag("mail-formatted-body"), factory = { context ->
            WebView(context).apply {
                setBackgroundColor(android.graphics.Color.TRANSPARENT)
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
                settings.apply {
                    javaScriptEnabled = false
                    allowFileAccess = false
                    allowContentAccess = false
                    domStorageEnabled = false
                    blockNetworkLoads = !remote
                    cacheMode = WebSettings.LOAD_NO_CACHE
                    textZoom = zoom
                }
                CookieManager.getInstance().setAcceptThirdPartyCookies(this, false)
                webViewClient = object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                        if (request.isForMainFrame && request.hasGesture()) open(request.url.toString())
                        return true
                    }
                }
                loadDataWithBaseURL(null, document, "text/html", "utf-8", null)
            }
        }, onRelease = { it.stopLoading(); it.destroy() })
    }
}
