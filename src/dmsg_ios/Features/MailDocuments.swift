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
        guard let bytes = Data(base64Encoded: encoded) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        return try verifiedDocument(bytes: bytes)
    }

    func verifiedDocument(bytes: Data) throws -> MailDocument {
        guard size <= emailNativeAttachmentLimit, bytes.count == size,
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

private func trimMailHTMLSpaces(_ raw: Substring) -> Substring {
    var slice = raw
    while let first = slice.first {
        if first.isWhitespace || first == "\u{200b}" || first == "\u{feff}" {
            slice = slice.dropFirst()
        } else if slice.hasPrefix("&nbsp;") {
            slice = slice.dropFirst(6)
        } else { break }
    }
    while let last = slice.last {
        if last.isWhitespace || last == "\u{200b}" || last == "\u{feff}" {
            slice = slice.dropLast()
        } else if slice.hasSuffix("&nbsp;") {
            slice = slice.dropLast(6)
        } else { break }
    }
    return slice
}

private func hasVisibleMailText(_ html: Substring) -> Bool {
    var rest = html
    while let first = rest.first {
        if first == "<", let end = rest.firstIndex(of: ">") {
            rest = rest[rest.index(after: end)...]
        } else if rest.hasPrefix("&nbsp;") {
            rest = rest.dropFirst(6)
        } else if first.isWhitespace || first == "\u{200b}" || first == "\u{feff}" {
            rest = rest.dropFirst()
        } else { return true }
    }
    return false
}

/// Mark standalone text-link cells in core-sanitized HTML so `mail.css` styles
/// call-to-action cells as buttons without affecting inline prose links or linked images.
func markMailActions(_ html: String) -> String {
    guard html.contains("<td"), html.contains("<a href=") else { return html }
    var out = ""
    out.reserveCapacity(html.count + 32)
    var cursor = html.startIndex
    while cursor < html.endIndex {
        guard let tdRange = html[cursor...].range(of: "<td") else { break }
        let afterTag = tdRange.upperBound
        if afterTag >= html.endIndex || (html[afterTag] != ">" && !html[afterTag].isWhitespace) {
            out.append(contentsOf: html[cursor..<afterTag])
            cursor = afterTag
            continue
        }
        guard let tdOpenEnd = html[afterTag...].firstIndex(of: ">"),
              let tdClose = html[html.index(after: tdOpenEnd)...].range(of: "</td>") else { break }
        let contentStart = html.index(after: tdOpenEnd)
        if html[contentStart..<tdClose.lowerBound].range(of: "<td") != nil {
            out.append(contentsOf: html[cursor..<contentStart])
            cursor = contentStart
            continue
        }
        let trimmed = trimMailHTMLSpaces(html[contentStart..<tdClose.lowerBound])
        var isStandaloneAction = false
        if trimmed.hasPrefix("<a href="), trimmed.hasSuffix("</a>"),
           let anchorEnd = trimmed.firstIndex(of: ">") {
            let bodyStart = trimmed.index(after: anchorEnd)
            let bodyEnd = trimmed.index(trimmed.endIndex, offsetBy: -4)
            if bodyStart < bodyEnd {
                let anchorBody = trimmed[bodyStart..<bodyEnd]
                isStandaloneAction = !anchorBody.contains("</a>")
                    && !anchorBody.contains("<a ")
                    && !anchorBody.contains("<img ")
                    && hasVisibleMailText(anchorBody)
            }
        }
        if isStandaloneAction, let anchorRange = html[contentStart..<tdClose.lowerBound].range(of: "<a href=") {
            let insertAt = html.index(anchorRange.lowerBound, offsetBy: 2)
            out.append(contentsOf: html[cursor..<insertAt])
            out.append(" class=\"dmsg-action\"")
            out.append(contentsOf: html[insertAt..<tdClose.upperBound])
        } else {
            out.append(contentsOf: html[cursor..<tdClose.upperBound])
        }
        cursor = tdClose.upperBound
    }
    out.append(contentsOf: html[cursor...])
    return out
}

/// Links always ask outside the web view, using the destination rather than the sender's label.
struct MailHTMLView: View {
    let html: String
    var allowRemoteImages = false
    var inline = false
    @Environment(\.openURL) private var openURL
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var destination: URL?
    @State private var height: CGFloat = 1

    var body: some View {
        MailWebView(html: html, allowRemoteImages: allowRemoteImages, inline: inline,
                    height: $height, openLink: { destination = $0 })
            .frame(height: inline ? height : nil)
            .onChange(of: html) { _, _ in
                destination = nil
                if inline { height = 1 }
            }
            .onChange(of: typeSize) { _, _ in
                if inline { height = 1 }
            }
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
            context.coordinator.fit(web, height: $height)
        }
        return web
    }

    static func dismantleUIView(_ web: WKWebView, coordinator: Coordinator) {
        coordinator.resizeTask?.cancel()
        coordinator.resizeTask = nil
        coordinator.observation = nil
        coordinator.boundsObservation = nil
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
        let images = allowRemoteImages ? "https: data:" : "data:"
        let bodyHtml = markMailActions(html)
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
        </style></head><body dir="auto">\(bodyHtml)</body></html>
        """
        let coordinator = context.coordinator
        guard coordinator.document != doc || coordinator.size != typeSize else { return }
        coordinator.document = doc
        coordinator.size = typeSize
        if inline { web.scrollView.isScrollEnabled = false }
        web.loadHTMLString(doc, baseURL: nil)
    }

    @MainActor final class Coordinator: NSObject, WKNavigationDelegate {
        let openLink: (URL) -> Void
        var document = ""
        var size: DynamicTypeSize?
        var observation: NSKeyValueObservation?
        var boundsObservation: NSKeyValueObservation?
        var resizeTask: Task<Void, Never>?
        private var lastWidth: CGFloat = 0
        init(openLink: @escaping (URL) -> Void) { self.openLink = openLink }

        // Fit ordinary messages in the parent list without running JavaScript.
        // Bound the surface for very long mail and let WebKit scroll the rest.
        func fit(_ web: WKWebView, height: Binding<CGFloat>) {
            let scroll = web.scrollView
            observation = scroll.observe(\.contentSize, options: [.new]) { [weak self] scroll, _ in
                Task { @MainActor [weak self, weak scroll] in
                    guard self?.observation != nil, let scroll else { return }
                    let measured = ceil(scroll.contentSize.height)
                    let limit: CGFloat = 4096
                    scroll.isScrollEnabled = measured > limit
                    if height.wrappedValue != min(limit, max(1, measured)) {
                        height.wrappedValue = min(limit, max(1, measured))
                    }
                }
            }
            boundsObservation = scroll.observe(\.bounds, options: [.new]) { [weak self, weak web] scroll, _ in
                Task { @MainActor [weak self, weak web, weak scroll] in
                    guard let self, self.boundsObservation != nil, let web, let scroll else { return }
                    let width = scroll.bounds.width
                    guard width > 0 else { return }
                    if self.lastWidth == 0 {
                        self.lastWidth = width
                    } else if abs(width - self.lastWidth) > 1 {
                        self.lastWidth = width
                        self.resizeTask?.cancel()
                        self.resizeTask = Task { @MainActor [weak self, weak web, weak scroll] in
                            try? await Task.sleep(for: .milliseconds(100))
                            guard let self, !Task.isCancelled, let web, let scroll else { return }
                            scroll.isScrollEnabled = false
                            // Collapse viewport height once width settles so WebKit reports
                            // the reflowed body height without reloading the HTML document.
                            height.wrappedValue = 1
                            web.setNeedsLayout()
                        }
                    }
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
