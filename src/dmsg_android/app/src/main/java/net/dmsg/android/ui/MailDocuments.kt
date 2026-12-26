package net.dmsg.android.ui

import android.content.Intent
import android.net.Uri
import android.text.style.URLSpan
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import java.io.ByteArrayInputStream
import java.util.concurrent.atomic.AtomicBoolean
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
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.fromHtml
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.text.HtmlCompat
import java.net.URI
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.IncomingShareStore
import net.dmsg.android.platform.safeWebUrl
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.ConfirmDialog
import net.dmsg.android.ui.kit.FullScreenDialog
import net.dmsg.android.ui.kit.ListRow

internal class MailPickers(val importCard: () -> Unit, val exportCard: () -> Unit, val saveFile: (EmailAttachment) -> Unit)
internal val LocalMailPickers = staticCompositionLocalOf<MailPickers> { error("Missing mail document picker") }

@Composable internal fun rememberMailPickers(client: ClientController): MailPickers {
    val documents = client.mailDocuments
    val open = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { documents.result(it, importing = true) }
    val vcard = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/vcard")) { documents.result(it, importing = false) }
    val attachment = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { documents.result(it, importing = false) }
    return remember(client, documents, open, vcard, attachment) {
        MailPickers(
            { if (documents.begin()) client.launchExternal("FILE_UNAVAILABLE", onFailure = documents::clear) { open.launch(arrayOf("text/vcard", "text/x-vcard", "text/directory", "application/octet-stream")) } },
            { if (documents.begin()) client.launchExternal("FILE_UNAVAILABLE", onFailure = documents::clear) { vcard.launch("contacts.vcf") } },
            { file -> if (documents.begin(file)) client.launchExternal("FILE_UNAVAILABLE", onFailure = documents::clear) { attachment.launch(IncomingShareStore.safeName(file.filename)) } },
        )
    }
}

@Composable internal fun MailAttachmentRow(file: EmailAttachment) {
    val pickers = LocalMailPickers.current
    val size = formatEmailSizeBytes(file.size)
    if (!file.available) {
        ListRow(file.filename, supporting = size + " · " + str(R.string.text_unavailable_4ae32d2), icon = Icons.Outlined.AttachFile)
    } else ListRow(file.filename, supporting = size, icon = Icons.Outlined.SaveAlt) { pickers.saveFile(file) }
}

internal fun mailWebUrl(raw: String): String? = safeWebUrl(raw)

@Composable private fun mailBrowser(client: ClientController): (String) -> Unit {
    val context = LocalContext.current
    return { raw -> mailWebUrl(raw)?.let { url ->
        client.launchExternal {
            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE))
        }
    } }
}

/** Both text spans and the isolated WebView must show the actual destination first. */
@Composable private fun mailLinkHandler(client: ClientController, html: String): (String) -> Unit {
    val open = mailBrowser(client)
    var pending by remember(html) { mutableStateOf<String?>(null) }
    pending?.let { url ->
        ConfirmDialog(
            title = URI(url).host,
            text = url,
            confirmLabel = str(R.string.text_open_website_2c9debd),
            onDismiss = { pending = null },
            onConfirm = { pending = null; open(url) },
        )
    }
    return { raw -> pending = mailWebUrl(raw) }
}

@Composable internal fun MailCloudRow(client: ClientController, cloud: EmailCloudAttachment) {
    val open = mailBrowser(client)
    ListRow(cloud.filename, supporting = str(R.string.email_cloud_link_badge) + " · " + formatEmailSizeBytes(cloud.size),
        icon = Icons.AutoMirrored.Outlined.OpenInNew, enabled = mailWebUrl(cloud.shareUrl) != null) { open(cloud.shareUrl) }
}

internal fun mailActionLabel(rawLabel: String, host: String): String {
    val label = rawLabel.replace('\uFFFC', ' ').replace(Regex("\\s+"), " ").trim()
    return if (label.isBlank()) host else "${label.take(80)} · $host"
}

private fun trimHtmlSpaces(raw: String): String {
    var start = 0
    var end = raw.length
    while (start < end) {
        when {
            raw[start].isWhitespace() || raw[start] == '\u200b' || raw[start] == '\ufeff' -> start++
            raw.startsWith("&nbsp;", start) -> start += 6
            else -> break
        }
    }
    while (end > start) {
        when {
            raw[end - 1].isWhitespace() || raw[end - 1] == '\u200b' || raw[end - 1] == '\ufeff' -> end--
            end - start >= 6 && raw.regionMatches(end - 6, "&nbsp;", 0, 6) -> end -= 6
            else -> break
        }
    }
    return raw.substring(start, end)
}

private fun hasVisibleHtmlText(html: String): Boolean =
    html.splitToSequence('>').any { part ->
        part.substringBefore('<').replace("&nbsp;", "").any { !it.isWhitespace() && it != '\u200b' && it != '\ufeff' }
    }

/**
 * Mark standalone text-link cells in core-sanitized HTML so `mail.css` styles
 * call-to-action cells as buttons without affecting inline prose links or linked images.
 */
internal fun markMailActions(html: String): String {
    if ("<td" !in html || "<a href=" !in html) return html
    val out = StringBuilder(html.length + 32)
    var cursor = 0
    while (cursor < html.length) {
        val tdStart = html.indexOf("<td", cursor)
        if (tdStart < 0) break
        val afterTag = tdStart + 3
        if (afterTag >= html.length || (html[afterTag] != '>' && !html[afterTag].isWhitespace())) {
            out.append(html, cursor, afterTag)
            cursor = afterTag
            continue
        }
        val tdOpenEnd = html.indexOf('>', afterTag)
        if (tdOpenEnd < 0) break
        val tdClose = html.indexOf("</td>", tdOpenEnd + 1)
        if (tdClose < 0) break
        val nextTd = html.indexOf("<td", tdOpenEnd + 1)
        if (nextTd in 0 until tdClose) {
            out.append(html, cursor, tdOpenEnd + 1)
            cursor = tdOpenEnd + 1
            continue
        }
        val inner = html.substring(tdOpenEnd + 1, tdClose)
        val trimmed = trimHtmlSpaces(inner)
        val anchorEnd = if (trimmed.startsWith("<a href=") && trimmed.endsWith("</a>")) trimmed.indexOf('>') else -1
        val isStandaloneAction = anchorEnd > 0 && " class=" !in trimmed.substring(0, anchorEnd) && run {
            val anchorBody = trimmed.substring(anchorEnd + 1, trimmed.length - 4)
            "</a>" !in anchorBody && "<a " !in anchorBody && "<img " !in anchorBody && hasVisibleHtmlText(anchorBody)
        }
        if (isStandaloneAction) {
            val anchorPos = html.indexOf("<a href=", tdOpenEnd + 1)
            out.append(html, cursor, anchorPos + 2)
            out.append(" class=\"dmsg-action\"")
            out.append(html, anchorPos + 2, tdClose + 5)
        } else {
            out.append(html, cursor, tdClose + 5)
        }
        cursor = tdClose + 5
    }
    out.append(html, cursor, html.length)
    return out.toString()
}

@Composable internal fun FormattedMailButton(html: String, client: ClientController, onClick: () -> Unit) {
    val open = mailLinkHandler(client, html)
    // Some WebViews do not forward virtual link clicks. Offer the same confirmation
    // from the native button's accessibility actions without adding a visible link list.
    val actions = remember(html) {
        lazy {
            if ("<a href=" !in html) return@lazy emptyList<CustomAccessibilityAction>()
            val body = HtmlCompat.fromHtml(html, HtmlCompat.FROM_HTML_MODE_COMPACT)
            body.getSpans(0, body.length, URLSpan::class.java).asSequence().distinctBy { it.url }.mapNotNull { span ->
                val url = mailWebUrl(span.url) ?: return@mapNotNull null
                val host = URI(url).host
                val label = body.subSequence(body.getSpanStart(span), body.getSpanEnd(span)).toString()
                CustomAccessibilityAction(mailActionLabel(label, host)) {
                    open(url)
                    true
                }
            }.take(16).toList()
        }
    }
    TextButton(onClick = onClick, modifier = Modifier.semantics { customActions = actions.value }) {
        Text(str(R.string.mail_formatted))
    }
}

@Composable internal fun MailHtmlReader(title: String, html: String, remote: Boolean, client: ClientController, close: () -> Unit) {
    FullScreenDialog(
        title = title,
        onDismiss = close,
        closeTag = "mail-formatted-close",
        decorFitsSystemWindows = false,
        containerColor = MaterialTheme.colorScheme.card,
    ) {
        Box(Modifier.weight(1f).fillMaxWidth().padding(pagePadding())) { MailHtml(html, remote, client) }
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
    // Android spans cannot represent tables, preformatted whitespace, list numbers or images.
    if (embeddedWebView && remember(html) { "<table" in html || "<pre" in html || "<ol" in html || "<img " in html }) {
        MailHtml(
            html = html,
            remote = allowRemoteImages,
            client = client,
            modifier = modifier.heightIn(min = 1.dp, max = 4096.dp),
            tag = "mail-inline-formatted-body",
            nestedScroll = true,
        )
        return
    }
    val open = mailLinkHandler(client, html)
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

private val webViewCookiesDisabled = AtomicBoolean(false)

private fun disableCookiesForMailWebView(webView: WebView) {
    val manager = CookieManager.getInstance()
    if (webViewCookiesDisabled.compareAndSet(false, true)) {
        manager.setAcceptCookie(false)
        manager.removeAllCookies(null)
    }
    manager.setAcceptThirdPartyCookies(webView, false)
}

@Composable internal fun MailHtml(
    html: String,
    remote: Boolean,
    client: ClientController,
    modifier: Modifier = Modifier.fillMaxSize(),
    tag: String = "mail-formatted-body",
    nestedScroll: Boolean = false,
) {
    val open = mailLinkHandler(client, html)
    val colors = MaterialTheme.colorScheme
    val text = colors.onSurface.toArgb() and 0xFFFFFF
    val muted = colors.onSurfaceVariant.toArgb() and 0xFFFFFF
    val link = colors.primary.toArgb() and 0xFFFFFF
    val surface2 = colors.surfaceVariant.toArgb() and 0xFFFFFF
    val line = colors.outlineVariant.toArgb() and 0xFFFFFF
    val density = LocalDensity.current
    val radius = MaterialTheme.shapes.extraSmall.topStart.toPx(Size.Zero, density) / density.density
    val zoom = (density.fontScale * 100).toInt()
    val listIndent = remember(zoom) {
        String.format(java.util.Locale.US, "%.2fem", (1.6 + 0.65 * (zoom / 100.0)).coerceIn(1.6, 3.2))
    }
    // Only the core-sanitized document enters the view. The caller resolves image consent.
    val assets = LocalContext.current.assets
    val css = remember(assets) { assets.open("mail.css").bufferedReader().use { it.readText() } }
    val document = remember(html, remote, text, muted, link, surface2, line, listIndent, radius, css) {
        val images = if (remote) "https: data:" else "data:"
        val bodyHtml = markMailActions(html)
        """<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
            <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src $images; style-src 'unsafe-inline'; style-src-attr 'none'; form-action 'none'; base-uri 'none'">
            <meta name="referrer" content="no-referrer"><style>
            :root {--link:#${"%06x".format(link)};--fill:#${"%06x".format(surface2)};--muted:#${"%06x".format(muted)};--line:#${"%06x".format(line)};--list-indent:$listIndent;--radius:${radius}px}
            body {font:1rem sans-serif;color:#${"%06x".format(text)}}
            $css
            </style></head><body dir="auto">$bodyHtml</body></html>"""
    }
    key(document, zoom, tag, nestedScroll) {
        AndroidView(modifier = modifier.testTag(tag), factory = { context ->
            WebView(context).apply {
                setBackgroundColor(android.graphics.Color.TRANSPARENT)
                importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
                if (nestedScroll) {
                    // The enclosing column scrolls the whole message. Only unusually
                    // long documents reach the bounded surface and need a scroll of their own.
                    layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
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
                disableCookiesForMailWebView(this)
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
