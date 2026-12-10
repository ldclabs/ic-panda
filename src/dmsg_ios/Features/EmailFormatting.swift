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
    return String.Index(utf16Index, within: text) ?? text.endIndex
}

private func utf16Offset(of index: String.Index, in text: String) -> Int {
    text.utf16.distance(from: text.utf16.startIndex, to: index)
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
        if startOff >= markerUTF16,
           endOff + markerUTF16 <= text.utf16.count {
            let beforeStart = clampUTF16(startOff - markerUTF16, in: text)
            let afterEnd = clampUTF16(endOff + markerUTF16, in: text)
            if text[beforeStart..<start] == marker && text[end..<afterEnd] == marker {
                let updated = String(text[..<beforeStart]) + selected + String(text[afterEnd...])
                return EmailFormattedText(
                    text: updated,
                    startUTF16: startOff - markerUTF16,
                    endUTF16: endOff - markerUTF16
                )
            }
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
    let lineEnd = text[end...].firstIndex(of: "\n") ?? text.endIndex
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
    if start == end && block.isEmpty {
        let caret = lineStartOff + updatedBlock.utf16.count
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

func applyEmailMarkdown(
    _ text: String,
    selection: TextSelection?,
    action: EmailFormatAction
) -> (String, TextSelection) {
    let (startUTF16, endUTF16): (Int, Int) = {
        guard let indices = selection?.indices else {
            let end = text.utf16.count
            return (end, end)
        }
        switch indices {
        case .selection(let range):
            return (utf16Offset(of: range.lowerBound, in: text), utf16Offset(of: range.upperBound, in: text))
        case .multiSelection(let rangeSet):
            if let range = rangeSet.ranges.first {
                return (utf16Offset(of: range.lowerBound, in: text), utf16Offset(of: range.upperBound, in: text))
            }
            let end = text.utf16.count
            return (end, end)
        @unknown default:
            let end = text.utf16.count
            return (end, end)
        }
    }()

    let result = applyEmailMarkdown(text, startUTF16: startUTF16, endUTF16: endUTF16, action: action)
    let startIdx = clampUTF16(result.startUTF16, in: result.text)
    let endIdx = clampUTF16(result.endUTF16, in: result.text)
    let nextSelection = startIdx == endIdx
        ? TextSelection(insertionPoint: startIdx)
        : TextSelection(range: startIdx..<endIdx)
    return (result.text, nextSelection)
}
