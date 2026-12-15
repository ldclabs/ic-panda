package net.dmsg.android.ui

import android.content.Intent
import android.net.Uri
import android.view.MotionEvent
import android.view.View
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import java.io.ByteArrayInputStream
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.unit.dp
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.fromHtml
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextDirection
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
import net.dmsg.android.platform.safeWebUrl
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.ListRow

internal class MailPickers(val importCard: () -> Unit, val exportCard: () -> Unit, val saveFile: (EmailAttachment) -> Unit)
internal val LocalMailPickers = staticCompositionLocalOf<MailPickers> { error("Missing mail document picker") }

@Composable internal fun rememberMailPickers(client: ClientController): MailPickers {
    val documents = client.mailDocuments
    val open = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { documents.result(it, importing = true) }
    val vcard = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/vcard")) { documents.result(it, importing = false) }
    val attachment = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { documents.result(it, importing = false) }
    return remember(documents, open, vcard, attachment) {
        MailPickers(
            { if (documents.begin()) open.launch(arrayOf("text/vcard", "text/x-vcard", "text/directory", "application/octet-stream")) },
            { if (documents.begin()) vcard.launch("contacts.vcf") },
            { file -> if (documents.begin(file)) attachment.launch(IncomingShareStore.safeName(file.filename)) },
        )
    }
}

@Composable internal fun MailAttachmentRow(file: EmailAttachment) {
    val pickers = LocalMailPickers.current
    val size = formatEmailSizeBytes(file.size)
    if (file.dataB64 == null) {
        ListRow(file.filename, supporting = size + " · " + str(R.string.text_unavailable_4ae32d2), icon = Icons.Outlined.AttachFile)
    } else ListRow(file.filename, supporting = size, icon = Icons.Outlined.SaveAlt) { pickers.saveFile(file) }
}

internal fun mailWebUrl(raw: String): String? = safeWebUrl(raw)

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

@Composable internal fun InlineMailHtml(
    html: String,
    fallbackText: String,
    client: ClientController,
    modifier: Modifier = Modifier,
    allowRemoteImages: Boolean = false,
    embeddedWebView: Boolean = true,
) {
    // Android text spans cannot represent table cells, preformatted whitespace or list numbers.
    if (embeddedWebView && remember(html) { "<table" in html || "<pre" in html || "<ol" in html }) {
        MailHtml(
            html = html,
            remote = allowRemoteImages,
            client = client,
            modifier = modifier.height(260.dp),
            tag = "mail-inline-formatted-body",
            nestedScroll = true,
        )
        return
    }
    val open = mailBrowser(client)
    val linkColor = MaterialTheme.colorScheme.primary
    val rendered = remember(html, linkColor) {
        runCatching {
            AnnotatedString.fromHtml(
                htmlString = html,
                linkStyles = TextLinkStyles(
                    style = SpanStyle(color = linkColor, textDecoration = TextDecoration.Underline),
                ),
                linkInteractionListener = { link ->
                    (link as? LinkAnnotation.Url)?.url?.let(open)
                },
            )
        }.getOrNull()
    }
    val style = MaterialTheme.typography.bodyLarge.copy(textDirection = TextDirection.Content)
    SelectionContainer {
        if (rendered != null && rendered.text.isNotBlank()) {
            Text(rendered, modifier = modifier.testTag("mail-inline-html"), style = style)
        } else if (fallbackText.isNotBlank()) {
            Text(fallbackText, modifier = modifier, style = style)
        }
    }
}

@Composable internal fun MailHtml(
    html: String,
    remote: Boolean,
    client: ClientController,
    modifier: Modifier = Modifier.fillMaxSize(),
    tag: String = "mail-formatted-body",
    nestedScroll: Boolean = false,
) {
    val open = mailBrowser(client)
    val colors = MaterialTheme.colorScheme
    val text = colors.onSurface.toArgb() and 0xFFFFFF
    val muted = colors.onSurfaceVariant.toArgb() and 0xFFFFFF
    val link = colors.primary.toArgb() and 0xFFFFFF
    val surface2 = colors.surfaceVariant.toArgb() and 0xFFFFFF
    val line = colors.outlineVariant.toArgb() and 0xFFFFFF
    val zoom = (LocalDensity.current.fontScale * 100).toInt()
    val listIndent = remember(zoom) {
        String.format(java.util.Locale.US, "%.2fem", (1.6 + 0.65 * (zoom / 100.0)).coerceIn(1.6, 3.2))
    }
    // Only the core-sanitized document enters the view. Network images require per-message consent.
    val document = remember(html, remote, text, muted, link, surface2, line, listIndent) {
        val images = if (remote) "https: data:" else "data:"
        """<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1">
            <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src $images; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
            <meta name="referrer" content="no-referrer"><style>
            body {margin:0;font:1rem/1.55 sans-serif;overflow-wrap:anywhere;color:#${"%06x".format(text)}}
            h1,h2,h3,h4,h5,h6 {margin:1em 0 0.45em;line-height:1.3;font-weight:600}
            h1 {font-size:1.35em} h2 {font-size:1.18em} h3 {font-size:1.05em}
            p,ul,ol,blockquote,pre,table {margin:0.6em 0}
            body>:first-child {margin-top:0} body>:last-child {margin-bottom:0}
            a {color:#${"%06x".format(link)}}
            ul,ol {padding-inline-start:$listIndent}
            blockquote {border-inline-start:3px solid #${"%06x".format(line)};padding-inline-start:0.85em;margin-inline-start:0;color:#${"%06x".format(muted)}}
            code {font-family:monospace;font-size:0.88em;background:#${"%06x".format(surface2)};padding:0.12em 0.35em;border-radius:4px}
            pre {background:#${"%06x".format(surface2)};border:1px solid #${"%06x".format(line)};border-radius:8px;padding:0.75em 0.9em;overflow-x:auto;white-space:pre-wrap}
            pre code {background:transparent;padding:0;border-radius:0}
            hr {border:0;border-top:1px solid #${"%06x".format(line)};margin:1em 0}
            table {border-collapse:collapse;width:100%;max-width:100%;font-size:0.92em}
            th,td {border:1px solid #${"%06x".format(line)};padding:0.4em 0.65em;text-align:start;vertical-align:top}
            th {background:#${"%06x".format(surface2)};font-weight:600}
            img {max-width:100%;height:auto}
            </style></head><body dir="auto">$html</body></html>"""
    }
    key(document, zoom, tag, nestedScroll) {
        AndroidView(modifier = modifier.testTag(tag), factory = { context ->
            WebView(context).apply {
                setBackgroundColor(android.graphics.Color.TRANSPARENT)
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
                if (nestedScroll) {
                    setOnTouchListener { view, event ->
                        when (event.actionMasked) {
                            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_MOVE -> {
                                val scrollable = view.canScrollVertically(-1) || view.canScrollVertically(1)
                                view.parent?.requestDisallowInterceptTouchEvent(scrollable)
                            }
                            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                                view.parent?.requestDisallowInterceptTouchEvent(false)
                            }
                        }
                        false
                    }
                }
                settings.apply {
                    javaScriptEnabled = false
                    allowFileAccess = false
                    allowContentAccess = false
                    domStorageEnabled = false
                    blockNetworkLoads = !remote
                    cacheMode = WebSettings.LOAD_NO_CACHE
                    textZoom = zoom
                }
                val web = this
                CookieManager.getInstance().apply {
                    setAcceptCookie(false)
                    setAcceptThirdPartyCookies(web, false)
                }
                webViewClient = object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                        if (request.isForMainFrame && request.hasGesture()) open(request.url.toString())
                        return true
                    }
                    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
                        val uri = request.url ?: return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
                        val scheme = uri.scheme?.lowercase()
                        val allowed = scheme == "about" || scheme == "data" ||
                            (remote && scheme == "https" && !uri.host.isNullOrBlank() && uri.userInfo == null && request.method.equals("GET", ignoreCase = true))
                        return if (allowed) null else WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
                    }
                }
                loadDataWithBaseURL(null, document, "text/html", "utf-8", null)
            }
        }, onRelease = { it.stopLoading(); it.destroy() })
    }
}
