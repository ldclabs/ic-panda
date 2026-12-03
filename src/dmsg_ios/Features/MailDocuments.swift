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
    let openLink: (URL) -> Void
    @Environment(\.layoutDirection) private var direction
    @Environment(\.dynamicTypeSize) private var typeSize

    func makeCoordinator() -> Coordinator { Coordinator(openLink: openLink) }
    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.defaultWebpagePreferences.allowsContentJavaScript = false
        let web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = context.coordinator
        web.allowsLinkPreview = false
        return web
    }
    func updateUIView(_ web: WKWebView, context: Context) {
        let doc = """
        <html dir="\(direction == .rightToLeft ? "rtl" : "ltr")"><head>
        <meta name="viewport" content="width=device-width,initial-scale=1">
        <meta name="referrer" content="no-referrer">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src https:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
        <style>:root{color-scheme:light dark}body{font:-apple-system-body;overflow-wrap:anywhere;margin:1em}img{max-width:100%;height:auto}pre{white-space:pre-wrap}</style>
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
