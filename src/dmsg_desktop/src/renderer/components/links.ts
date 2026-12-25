import { webDestination } from '../../shared/links.ts'

/** Web and dMsg addresses in plain text, for messages and letters. Nothing is fetched or previewed. */
export type LinkPart = { text: string; url?: undefined } | { text: string; url: string; host: string }

const ADDRESS = /(?:https?|dmsg):\/\/[^\s<>"'`，。！？；：（）【】《》「」『』、]+/gi

/** Trailing punctuation belongs to the sentence, a closing bracket only when the address did not open it. */
function trimmed(address: string): string {
  let parens = 0
  let brackets = 0
  for (let i = 0; i < address.length; i++) {
    const ch = address[i]
    if (ch === '(') parens++
    else if (ch === ')') parens--
    else if (ch === '[') brackets++
    else if (ch === ']') brackets--
  }
  let end = address.length
  while (end > 0) {
    const last = address[end - 1]
    if ('.,;:!?*_~'.includes(last)) end--
    else if (last === ')' && parens < 0) {
      parens++
      end--
    } else if (last === ']' && brackets < 0) {
      brackets++
      end--
    } else break
  }
  return end === address.length ? address : address.slice(0, end)
}

/** The text split around its addresses; only safe web destinations and uncredentialed dmsg:// links become clickable. */
export function linkParts(text: string): LinkPart[] {
  const parts: LinkPart[] = []
  let at = 0
  for (const match of text.matchAll(ADDRESS)) {
    const address = trimmed(match[0])
    let host: string | null = null
    if (/^dmsg:/i.test(address)) {
      try {
        const url = new URL(address)
        if (!url.username && !url.password && (url.host || url.pathname)) host = url.host || url.protocol
      } catch {
        host = null
      }
    } else {
      host = webDestination(address)?.host ?? null
    }
    if (!host) continue
    if (match.index > at) parts.push({ text: text.slice(at, match.index) })
    parts.push({ text: address, url: address, host })
    at = match.index + address.length
  }
  if (at < text.length) parts.push({ text: text.slice(at) })
  return parts
}
