import CryptoKit
import SwiftUI
import UniformTypeIdentifiers
import WebKit

struct MailDocument: FileDocument {
    static let readableContentTypes: [UTType] = [.data, .vCard]
    let data: Data
    init(data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws {
        guard let bytes = configuration.file.regularFileContents else { throw CocoaError(.fileReadCorruptFile) }
        data = bytes
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper { FileWrapper(regularFileWithContents: data) }
}

extension EmailAttachmentData {
    func verifiedDocument() throws -> MailDocument {
        guard size <= emailNativeAttachmentLimit, var encoded = dataB64, encoded.utf8.count <= 4 * ((size + 2) / 3) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        encoded = encoded.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        encoded += String(repeating: "=", count: (4 - encoded.utf8.count % 4) % 4)
        guard let bytes = Data(base64Encoded: encoded), bytes.count == size,
              SHA256.hash(data: bytes).map({ String(format: "%02x", $0) }).joined() == sha256.lowercased() else {
            throw CocoaError(.fileReadCorruptFile)
        }
        return MailDocument(data: bytes)
    }
}

func emailWebURL(_ raw: String) -> URL? {
    guard let url = URL(string: raw), ["https", "http"].contains(url.scheme?.lowercased() ?? ""),
          url.host?.isEmpty == false, url.user == nil, url.password == nil else { return nil }
    return url
}

/// Displays the core-sanitized message in an isolated, read-only document.
struct MailHTMLView: UIViewRepresentable {
    let html: String
    var allowRemoteImages = false
    let openLink: (URL) -> Void
    @Environment(\.layoutDirection) private var direction
    @Environment(\.dynamicTypeSize) private var typeSize

    func makeCoordinator() -> Coordinator { Coordinator(openLink: openLink) }
    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.defaultWebpagePreferences.allowsContentJavaScript = false
        let web = WKWebView(frame: .zero, configuration: config)
        web.isOpaque = false
        web.backgroundColor = .clear
        web.scrollView.backgroundColor = .clear
        web.navigationDelegate = context.coordinator
        web.allowsLinkPreview = false
        return web
    }
    func sizeThatFits(_ proposal: ProposedViewSize, uiView: WKWebView, context: Context) -> CGSize? {
        let width = proposal.width ?? uiView.bounds.width
        let height = proposal.height ?? max(260, uiView.scrollView.contentSize.height)
        return CGSize(width: max(width, 1), height: max(height, 1))
    }
    func updateUIView(_ web: WKWebView, context: Context) {
        let csp = allowRemoteImages
            ? "default-src 'none'; img-src https:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"
            : "default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"
        let doc = """
        <html dir="\(direction == .rightToLeft ? "rtl" : "ltr")"><head>
        <meta name="viewport" content="width=device-width,initial-scale=1">
        <meta name="referrer" content="no-referrer">
        <meta http-equiv="Content-Security-Policy" content="\(csp)">
        <style>
        :root{color-scheme:light dark}
        body{font:-apple-system-body;line-height:1.55;overflow-wrap:anywhere;margin:0.75em;background:transparent}
        h1,h2,h3,h4,h5,h6{margin:1em 0 0.45em;line-height:1.3;font-weight:600}
        h1{font-size:1.35em}h2{font-size:1.18em}h3{font-size:1.05em}
        p,ul,ol,blockquote,pre,table{margin:0.6em 0}
        body>:first-child{margin-top:0}body>:last-child{margin-bottom:0}
        ul,ol{padding-inline-start:1.45em}
        blockquote{border-inline-start:3px solid color-mix(in srgb,currentColor 22%,transparent);padding-inline-start:0.85em;margin-inline-start:0;opacity:0.78}
        code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:0.88em;background:color-mix(in srgb,currentColor 8%,transparent);padding:0.12em 0.35em;border-radius:4px}
        pre{background:color-mix(in srgb,currentColor 6%,transparent);border:1px solid color-mix(in srgb,currentColor 16%,transparent);border-radius:8px;padding:0.75em 0.9em;overflow-x:auto;white-space:pre-wrap}
        pre code{background:transparent;padding:0;border-radius:0}
        hr{border:0;border-top:1px solid color-mix(in srgb,currentColor 18%,transparent);margin:1em 0}
        table{border-collapse:collapse;width:100%;font-size:0.92em}
        th,td{border:1px solid color-mix(in srgb,currentColor 18%,transparent);padding:0.4em 0.65em;text-align:start;vertical-align:top}
        th{background:color-mix(in srgb,currentColor 6%,transparent);font-weight:600}
        img{max-width:100%;height:auto}
        </style>
        </head><body>\(html)</body></html>
        """
        guard context.coordinator.document != doc || context.coordinator.size != typeSize else { return }
        context.coordinator.document = doc
        context.coordinator.size = typeSize
        web.loadHTMLString(doc, baseURL: nil)
    }
    class Coordinator: NSObject, WKNavigationDelegate {
        let openLink: (URL) -> Void
        var document = ""
        var size: DynamicTypeSize?
        init(openLink: @escaping (URL) -> Void) { self.openLink = openLink }
        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            if action.navigationType == .linkActivated, let raw = action.request.url?.absoluteString, let url = emailWebURL(raw) {
                openLink(url)
                return .cancel
            } else {
                return action.navigationType == .other && action.request.url?.absoluteString == "about:blank" ? .allow : .cancel
            }
        }
    }
}
