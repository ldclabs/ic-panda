import SwiftUI

enum EmailFormatAction: CaseIterable, Identifiable {
    case bold
    case italic
    case strike
    case heading
    case bulletList
    case numberedList
    case quote
    case code
    case link

    var id: String { accessibilityId }

    var systemImage: String {
        switch self {
        case .bold: "bold"
        case .italic: "italic"
        case .strike: "strikethrough"
        case .heading: "textformat.size"
        case .bulletList: "list.bullet"
        case .numberedList: "list.number"
        case .quote: "text.quote"
        case .code: "chevron.left.forwardslash.chevron.right"
        case .link: "link"
        }
    }

    var labelKey: LocalizedStringKey {
        switch self {
        case .bold: "Bold"
        case .italic: "Italic"
        case .strike: "Strikethrough"
        case .heading: "Heading"
        case .bulletList: "Bulleted list"
        case .numberedList: "Numbered list"
        case .quote: "Quote"
        case .code: "Code"
        case .link: "Link"
        }
    }

    var accessibilityId: String {
        switch self {
        case .bold: "email.compose.format.bold"
        case .italic: "email.compose.format.italic"
        case .strike: "email.compose.format.strike"
        case .heading: "email.compose.format.heading"
        case .bulletList: "email.compose.format.ul"
        case .numberedList: "email.compose.format.ol"
        case .quote: "email.compose.format.quote"
        case .code: "email.compose.format.code"
        case .link: "email.compose.format.link"
        }
    }
}

func normalizeEmailBodyFormat(_ raw: String?) -> String {
    raw == "markdown" ? "markdown" : "plain"
}

struct EmailFormattedText: Equatable {
    let text: String
    let startUTF16: Int
    let endUTF16: Int
}

private func clampUTF16(_ offset: Int, in text: String) -> String.Index {
    let clamped = max(0, min(offset, text.utf16.count))
    let utf16Index = text.utf16.index(text.utf16.startIndex, offsetBy: clamped)
    if let index = String.Index(utf16Index, within: text) { return index }
    let range = (text as NSString).rangeOfComposedCharacterSequence(at: clamped)
    return String.Index(utf16Offset: range.location, in: text)
}

private func utf16Offset(of index: String.Index, in text: String) -> Int {
    text.utf16.distance(from: text.utf16.startIndex, to: index)
}

private func countTrailing(_ text: Substring, matching ch: Character) -> Int {
    var count = 0
    for c in text.reversed() where c == ch { count += 1 }
    return count
}

private func countLeading(_ text: Substring, matching ch: Character) -> Int {
    var count = 0
    for c in text where c == ch { count += 1 }
    return count
}

private func wrapInline(
    _ text: String,
    start: String.Index,
    end: String.Index,
    marker: String
) -> EmailFormattedText {
    let selected = String(text[start..<end])
    let startOff = utf16Offset(of: start, in: text)
    let endOff = utf16Offset(of: end, in: text)
    let markerUTF16 = marker.utf16.count

    if !selected.isEmpty {
        let before = text[..<start]
        let after = text[end...]
        let canUnwrap: Bool = if marker == "*" {
            countTrailing(before, matching: "*") % 2 == 1 && countLeading(after, matching: "*") % 2 == 1
        } else {
            before.hasSuffix(marker) && after.hasPrefix(marker)
        }
        if canUnwrap {
            let updated = String(before.dropLast(marker.count)) + selected + String(after.dropFirst(marker.count))
            return EmailFormattedText(
                text: updated,
                startUTF16: startOff - markerUTF16,
                endUTF16: endOff - markerUTF16
            )
        }
        let updated = String(text[..<start]) + marker + selected + marker + String(text[end...])
        return EmailFormattedText(
            text: updated,
            startUTF16: startOff + markerUTF16,
            endUTF16: endOff + markerUTF16
        )
    }

    let updated = String(text[..<start]) + marker + marker + String(text[end...])
    return EmailFormattedText(
        text: updated,
        startUTF16: startOff + markerUTF16,
        endUTF16: startOff + markerUTF16
    )
}

private func toggleLinePrefix(
    _ text: String,
    start: String.Index,
    end: String.Index,
    strip: (String) -> String?,
    prefix: (Int) -> String
) -> EmailFormattedText {
    let lineStart = text[..<start].lastIndex(of: "\n").map { text.index(after: $0) } ?? text.startIndex
    let lastSelected = start < end ? text.index(before: end) : end
    let lineEnd = text[lastSelected...].firstIndex(of: "\n") ?? text.endIndex
    let block = String(text[lineStart..<lineEnd])
    let lines = block.components(separatedBy: "\n")
    let nonEmpty = lines.filter { !$0.isEmpty }
    let allPrefixed = !nonEmpty.isEmpty && nonEmpty.allSatisfy { strip($0) != nil }

    var numbered = 0
    let updatedBlock = lines.map { line -> String in
        if allPrefixed { return strip(line) ?? line }
        if line.isEmpty && lines.count > 1 { return line }
        defer { numbered += 1 }
        return prefix(numbered) + line
    }.joined(separator: "\n")

    let lineStartOff = utf16Offset(of: lineStart, in: text)
    let updated = String(text[..<lineStart]) + updatedBlock + String(text[lineEnd...])
    if start == end {
        let relative = utf16Offset(of: start, in: text) - lineStartOff
        let caret = lineStartOff + max(0, relative + updatedBlock.utf16.count - block.utf16.count)
        return EmailFormattedText(text: updated, startUTF16: caret, endUTF16: caret)
    }
    return EmailFormattedText(
        text: updated,
        startUTF16: lineStartOff,
        endUTF16: lineStartOff + updatedBlock.utf16.count
    )
}

private func stripHeading(_ line: String) -> String? {
    var idx = line.startIndex
    var hashes = 0
    while idx < line.endIndex && line[idx] == "#" && hashes < 6 {
        hashes += 1
        idx = line.index(after: idx)
    }
    guard hashes > 0, idx < line.endIndex, line[idx] == " " else { return nil }
    while idx < line.endIndex && line[idx] == " " { idx = line.index(after: idx) }
    return String(line[idx...])
}

private func stripBullet(_ line: String) -> String? {
    guard let first = line.first, first == "-" || first == "*" || first == "+" else { return nil }
    let rest = line.dropFirst()
    guard rest.first == " " else { return nil }
    return String(rest.drop { $0 == " " })
}

private func stripOrdered(_ line: String) -> String? {
    var idx = line.startIndex
    var digits = 0
    while idx < line.endIndex && line[idx].isASCII && line[idx].isNumber {
        digits += 1
        idx = line.index(after: idx)
    }
    guard digits > 0, idx < line.endIndex, line[idx] == "." else { return nil }
    idx = line.index(after: idx)
    guard idx < line.endIndex, line[idx] == " " else { return nil }
    while idx < line.endIndex && line[idx] == " " { idx = line.index(after: idx) }
    return String(line[idx...])
}

private func stripQuote(_ line: String) -> String? {
    guard line.first == ">" else { return nil }
    let rest = line.dropFirst()
    return rest.first == " " ? String(rest.dropFirst()) : String(rest)
}

func applyEmailMarkdown(
    _ text: String,
    startUTF16 rawStart: Int,
    endUTF16 rawEnd: Int,
    action: EmailFormatAction
) -> EmailFormattedText {
    let low = min(rawStart, rawEnd)
    let high = max(rawStart, rawEnd)
    let start = clampUTF16(low, in: text)
    let end = clampUTF16(high, in: text)

    switch action {
    case .bold:
        return wrapInline(text, start: start, end: end, marker: "**")
    case .italic:
        return wrapInline(text, start: start, end: end, marker: "*")
    case .strike:
        return wrapInline(text, start: start, end: end, marker: "~~")
    case .heading:
        return toggleLinePrefix(text, start: start, end: end, strip: stripHeading, prefix: { _ in "## " })
    case .bulletList:
        return toggleLinePrefix(text, start: start, end: end, strip: stripBullet, prefix: { _ in "- " })
    case .numberedList:
        return toggleLinePrefix(text, start: start, end: end, strip: stripOrdered, prefix: { "\($0 + 1). " })
    case .quote:
        return toggleLinePrefix(text, start: start, end: end, strip: stripQuote, prefix: { _ in "> " })
    case .code:
        let selected = String(text[start..<end])
        if selected.contains("\n") {
            let leading = start > text.startIndex && text[text.index(before: start)] != "\n" ? "\n" : ""
            let trailing = end < text.endIndex && text[end] != "\n" ? "\n" : ""
            let open = "\(leading)```\n"
            let close = "\n```\(trailing)"
            let startOff = utf16Offset(of: start, in: text)
            let updated = String(text[..<start]) + open + selected + close + String(text[end...])
            return EmailFormattedText(
                text: updated,
                startUTF16: startOff + open.utf16.count,
                endUTF16: startOff + open.utf16.count + selected.utf16.count
            )
        }
        return wrapInline(text, start: start, end: end, marker: "`")
    case .link:
        let selected = String(text[start..<end])
        let trimmed = selected.trimmingCharacters(in: .whitespacesAndNewlines)
        let startOff = utf16Offset(of: start, in: text)
        if !trimmed.contains(where: \.isWhitespace),
           trimmed.lowercased().hasPrefix("https://") || trimmed.lowercased().hasPrefix("http://") {
            let inserted = "[](\(trimmed))"
            let updated = String(text[..<start]) + inserted + String(text[end...])
            return EmailFormattedText(text: updated, startUTF16: startOff + 1, endUTF16: startOff + 1)
        }
        if !selected.isEmpty {
            let prefix = "[\(selected)]("
            let url = "https://"
            let updated = String(text[..<start]) + prefix + url + ")" + String(text[end...])
            return EmailFormattedText(
                text: updated,
                startUTF16: startOff + prefix.utf16.count,
                endUTF16: startOff + prefix.utf16.count + url.utf16.count
            )
        }
        let inserted = "[](https://)"
        let updated = String(text[..<start]) + inserted + String(text[end...])
        return EmailFormattedText(text: updated, startUTF16: startOff + 1, endUTF16: startOff + 1)
    }
}

/// Keep the selection in the native editor's UTF-16 coordinate space as the draft changes.
struct EmailBodyEditor: UIViewRepresentable {
    @Binding var text: String
    @Binding var selection: NSRange?

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.textColor = .label
        view.backgroundColor = .clear
        view.isScrollEnabled = false
        view.textContainerInset = UIEdgeInsets(top: 8, left: 0, bottom: 8, right: 0)
        view.textContainer.lineFragmentPadding = 0
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        view.accessibilityLabel = String(localized: "Message")
        view.accessibilityIdentifier = "email.compose.body"
        view.delegate = context.coordinator
        return view
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context: Context) -> CGSize? {
        let width = proposal.width ?? uiView.bounds.width
        guard width > 0 else { return CGSize(width: 1, height: 220) }
        let measured = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude))
        return CGSize(width: width, height: max(220, ceil(measured.height)))
    }

    func updateUIView(_ view: UITextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.editor = self
        let enabled = context.environment.isEnabled
        if view.isEditable != enabled {
            coordinator.updating = true
            view.isEditable = enabled
            coordinator.updating = false
        }
        guard view.markedTextRange == nil, view.text != text else { return }
        coordinator.updating = true
        defer { coordinator.updating = false }
        let length = text.utf16.count
        let start = min(selection?.location ?? length, length)
        let range = NSRange(location: start, length: min(selection?.length ?? 0, length - start))
        view.text = text
        view.selectedRange = range
        view.invalidateIntrinsicContentSize()
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var editor: EmailBodyEditor
        var updating = false

        init(_ editor: EmailBodyEditor) { self.editor = editor }

        func textViewDidChange(_ view: UITextView) {
            guard !updating, view.markedTextRange == nil else { return }
            editor.text = view.text
            editor.selection = view.selectedRange
            view.invalidateIntrinsicContentSize()
        }

        func textViewDidChangeSelection(_ view: UITextView) {
            guard !updating, view.markedTextRange == nil else { return }
            let next = view.selectedRange
            if editor.selection != next { editor.selection = next }
        }
    }
}
