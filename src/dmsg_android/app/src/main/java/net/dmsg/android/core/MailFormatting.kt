package net.dmsg.android.core

internal enum class MailFormatAction {
    BOLD,
    ITALIC,
    STRIKE,
    HEADING,
    BULLET_LIST,
    NUMBERED_LIST,
    QUOTE,
    CODE,
    LINK,
}

internal data class FormattedMailText(
    val value: String,
    val selectionStart: Int,
    val selectionEnd: Int,
)

internal fun normalizeMailBodyFormat(raw: String?): String =
    if (raw == "markdown") "markdown" else "plain"

private val headingPrefix = Regex("""^#{1,6}\s+""")
private val bulletPrefix = Regex("""^[-*+]\s+""")
private val orderedPrefix = Regex("""^\d+\.\s+""")
private val quotePrefix = Regex("""^>\s?""")
private val bareHttpUrl = Regex("""^https?://\S+$""", RegexOption.IGNORE_CASE)

private fun countTrailing(text: String, endExclusive: Int, ch: Char): Int {
    var i = endExclusive - 1
    var count = 0
    while (i >= 0 && text[i] == ch) {
        count++
        i--
    }
    return count
}

private fun countLeading(text: String, startIndex: Int, ch: Char): Int {
    var i = startIndex
    var count = 0
    while (i < text.length && text[i] == ch) {
        count++
        i++
    }
    return count
}

private fun wrapInline(text: String, start: Int, end: Int, marker: String): FormattedMailText {
    val m = marker.length
    val selected = text.substring(start, end)
    if (selected.isNotEmpty()) {
        val canUnwrap = if (marker == "*") {
            countTrailing(text, start, '*') % 2 == 1 && countLeading(text, end, '*') % 2 == 1
        } else {
            text.startsWith(marker, start - m) && text.startsWith(marker, end)
        }
        if (canUnwrap) {
            return FormattedMailText(
                value = text.substring(0, start - m) + selected + text.substring(end + m),
                selectionStart = start - m,
                selectionEnd = end - m,
            )
        }
        return FormattedMailText(
            value = text.substring(0, start) + marker + selected + marker + text.substring(end),
            selectionStart = start + m,
            selectionEnd = end + m,
        )
    }
    return FormattedMailText(
        value = text.substring(0, start) + marker + marker + text.substring(end),
        selectionStart = start + m,
        selectionEnd = start + m,
    )
}

private fun toggleLinePrefix(
    text: String,
    start: Int,
    end: Int,
    pattern: Regex,
    prefixFor: (Int) -> String,
): FormattedMailText {
    val lineStart = if (start == 0) 0 else text.lastIndexOf('\n', start - 1) + 1
    val nextBreak = text.indexOf('\n', if (end > start) end - 1 else end)
    val lineEnd = if (nextBreak == -1) text.length else nextBreak
    val block = text.substring(lineStart, lineEnd)
    val lines = block.split('\n')
    val nonEmpty = lines.filter { it.isNotEmpty() }
    val allPrefixed = nonEmpty.isNotEmpty() && nonEmpty.all { pattern.containsMatchIn(it) }

    var numbered = 0
    val updated = lines.joinToString("\n") { line ->
        when {
            allPrefixed -> line.replaceFirst(pattern, "")
            line.isEmpty() && lines.size > 1 -> line
            else -> prefixFor(numbered++) + line
        }
    }

    val value = text.substring(0, lineStart) + updated + text.substring(lineEnd)
    if (start == end) {
        val caret = (start + updated.length - block.length).coerceAtLeast(lineStart)
        return FormattedMailText(value, caret, caret)
    }
    return FormattedMailText(value, lineStart, lineStart + updated.length)
}

internal fun applyMailMarkdown(
    text: String,
    rawStart: Int,
    rawEnd: Int,
    action: MailFormatAction,
): FormattedMailText {
    val a = rawStart.coerceIn(0, text.length)
    val b = rawEnd.coerceIn(0, text.length)
    val start = minOf(a, b)
    val end = maxOf(a, b)

    return when (action) {
        MailFormatAction.BOLD -> wrapInline(text, start, end, "**")
        MailFormatAction.ITALIC -> wrapInline(text, start, end, "*")
        MailFormatAction.STRIKE -> wrapInline(text, start, end, "~~")
        MailFormatAction.HEADING -> toggleLinePrefix(text, start, end, headingPrefix) { "## " }
        MailFormatAction.BULLET_LIST -> toggleLinePrefix(text, start, end, bulletPrefix) { "- " }
        MailFormatAction.NUMBERED_LIST -> toggleLinePrefix(text, start, end, orderedPrefix) { "${it + 1}. " }
        MailFormatAction.QUOTE -> toggleLinePrefix(text, start, end, quotePrefix) { "> " }
        MailFormatAction.CODE -> {
            val selected = text.substring(start, end)
            if ('\n' in selected) {
                val leading = if (start > 0 && text[start - 1] != '\n') "\n" else ""
                val trailing = if (end < text.length && text[end] != '\n') "\n" else ""
                val open = "$leading```\n"
                val close = "\n```$trailing"
                FormattedMailText(
                    value = text.substring(0, start) + open + selected + close + text.substring(end),
                    selectionStart = start + open.length,
                    selectionEnd = start + open.length + selected.length,
                )
            } else {
                wrapInline(text, start, end, "`")
            }
        }
        MailFormatAction.LINK -> {
            val selected = text.substring(start, end)
            val trimmed = selected.trim()
            when {
                bareHttpUrl.matches(trimmed) -> {
                    val inserted = "[]($trimmed)"
                    FormattedMailText(
                        value = text.substring(0, start) + inserted + text.substring(end),
                        selectionStart = start + 1,
                        selectionEnd = start + 1,
                    )
                }
                selected.isNotEmpty() -> {
                    val prefix = "[$selected]("
                    val url = "https://"
                    FormattedMailText(
                        value = text.substring(0, start) + prefix + url + ")" + text.substring(end),
                        selectionStart = start + prefix.length,
                        selectionEnd = start + prefix.length + url.length,
                    )
                }
                else -> {
                    val inserted = "[](https://)"
                    FormattedMailText(
                        value = text.substring(0, start) + inserted + text.substring(end),
                        selectionStart = start + 1,
                        selectionEnd = start + 1,
                    )
                }
            }
        }
    }
}
