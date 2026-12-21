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

/// Links always ask outside the web view, using the destination rather than the sender's label.
struct MailHTMLView: View {
    let html: String
    var allowRemoteImages = false
    var inline = false
    @Environment(\.openURL) private var openURL
    @State private var destination: URL?
    @State private var height: CGFloat = 1

    var body: some View {
        MailWebView(html: html, allowRemoteImages: allowRemoteImages, inline: inline,
                    height: $height, openLink: { destination = $0 })
            .frame(height: inline ? height : nil)
            .alert(Text(verbatim: destination?.host ?? ""), isPresented: Binding(
                get: { destination != nil }, set: { if !$0 { destination = nil } }
            ), presenting: destination) { url in
                Button("Open website") { openURL(url) }
                Button("Cancel", role: .cancel) {}
            } message: { url in
                Text(verbatim: url.absoluteString)
            }
    }
}

/// Only core-sanitized HTML enters this isolated, scriptless document.
private struct MailWebView: UIViewRepresentable {
    let html: String
    let allowRemoteImages: Bool
    let inline: Bool
    @Binding var height: CGFloat
    let openLink: (URL) -> Void
    @Environment(\.colorScheme) private var scheme
    @Environment(\.dynamicTypeSize) private var typeSize

    private static let styles: String = {
        guard let url = Bundle.main.url(forResource: "mail", withExtension: "css"),
              let css = try? String(contentsOf: url, encoding: .utf8) else { return "" }
        return css
    }()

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
        if inline {
            web.scrollView.isScrollEnabled = false
            context.coordinator.fit(web.scrollView, height: $height)
        }
        return web
    }

    static func dismantleUIView(_ web: WKWebView, coordinator: Coordinator) {
        coordinator.observation = nil
        web.navigationDelegate = nil
        web.stopLoading()
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: WKWebView, context: Context) -> CGSize? {
        let width = proposal.width ?? uiView.bounds.width
        let height = proposal.height ?? max(260, uiView.scrollView.contentSize.height)
        return CGSize(width: max(width, 1), height: max(height, 1))
    }

    func updateUIView(_ web: WKWebView, context: Context) {
        let traits = UITraitCollection(userInterfaceStyle: scheme == .dark ? .dark : .light)
        func css(_ color: UIColor) -> String {
            var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
            color.resolvedColor(with: traits).getRed(&r, green: &g, blue: &b, alpha: &a)
            return "rgba(\(Int(r * 255)),\(Int(g * 255)),\(Int(b * 255)),\(a))"
        }
        let images = allowRemoteImages ? "https:" : "'none'"
        let doc = """
        <!doctype html><html><head><meta charset="utf-8">
        <meta name="viewport" content="width=device-width,initial-scale=1">
        <meta name="referrer" content="no-referrer">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src \(images); style-src 'unsafe-inline'; style-src-attr 'none'; form-action 'none'; base-uri 'none'">
        <style>
        :root{color-scheme:\(scheme == .dark ? "dark" : "light");--link:\(css(NativeTheme.forest));--fill:\(css(UIColor(Theme.fill)));
        --line:\(css(.separator));--muted:\(css(.secondaryLabel));--radius:\(NativeTheme.radiusSmall)px}
        body{font:-apple-system-body;color:\(css(.label));padding:\(inline ? "0" : ".85em")}
        \(Self.styles)
        </style></head><body dir="auto">\(html)</body></html>
        """
        let coordinator = context.coordinator
        guard coordinator.document != doc || coordinator.size != typeSize else { return }
        coordinator.document = doc
        coordinator.size = typeSize
        web.loadHTMLString(doc, baseURL: nil)
    }

    @MainActor final class Coordinator: NSObject, WKNavigationDelegate {
        let openLink: (URL) -> Void
        var document = ""
        var size: DynamicTypeSize?
        var observation: NSKeyValueObservation?
        init(openLink: @escaping (URL) -> Void) { self.openLink = openLink }

        // Fit ordinary messages in the parent list without running JavaScript.
        // Bound the surface for very long mail and let WebKit scroll the rest.
        func fit(_ scroll: UIScrollView, height: Binding<CGFloat>) {
            observation = scroll.observe(\.contentSize, options: [.new]) { [weak self] scroll, _ in
                Task { @MainActor [weak self, weak scroll] in
                    guard self?.observation != nil, let scroll else { return }
                    let measured = ceil(scroll.contentSize.height)
                    let limit: CGFloat = 4096
                    scroll.isScrollEnabled = measured > limit
                    height.wrappedValue = min(limit, max(1, measured))
                }
            }
        }

        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            if action.navigationType == .linkActivated, let raw = action.request.url?.absoluteString, let url = emailWebURL(raw) {
                openLink(url)
                return .cancel
            }
            return action.navigationType == .other && action.request.url?.absoluteString == "about:blank" ? .allow : .cancel
        }
    }
}
