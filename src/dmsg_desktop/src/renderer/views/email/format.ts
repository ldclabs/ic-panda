/** Semantic Markdown authoring helpers and sandboxed email HTML document template. */

export type FormatAction =
  | 'bold'
  | 'italic'
  | 'strike'
  | 'heading'
  | 'ul'
  | 'ol'
  | 'quote'
  | 'code'
  | 'link'

export interface FormatResult {
  value: string
  selectionStart: number
  selectionEnd: number
}

function clamp(n: number, max: number): number {
  return Math.max(0, Math.min(max, Number.isFinite(n) ? n : 0))
}

function countTrailing(text: string, ch: string): number {
  let count = 0
  for (let i = text.length - 1; i >= 0 && text[i] === ch; i--) count++
  return count
}

function countLeading(text: string, ch: string): number {
  let count = 0
  for (let i = 0; i < text.length && text[i] === ch; i++) count++
  return count
}

function wrapInline(text: string, start: number, end: number, marker: string): FormatResult {
  const m = marker.length
  const selected = text.slice(start, end)
  if (selected.length > 0) {
    const before = text.slice(0, start)
    const after = text.slice(end)
    const canUnwrap =
      marker === '*'
        ? countTrailing(before, '*') % 2 === 1 && countLeading(after, '*') % 2 === 1
        : before.endsWith(marker) && after.startsWith(marker)
    if (canUnwrap) {
      return {
        value: text.slice(0, start - m) + selected + text.slice(end + m),
        selectionStart: start - m,
        selectionEnd: end - m
      }
    }
    return {
      value: text.slice(0, start) + marker + selected + marker + text.slice(end),
      selectionStart: start + m,
      selectionEnd: end + m
    }
  }
  return {
    value: text.slice(0, start) + marker + marker + text.slice(end),
    selectionStart: start + m,
    selectionEnd: start + m
  }
}

function toggleLinePrefix(
  text: string,
  start: number,
  end: number,
  match: RegExp,
  prefixFor: (index: number) => string
): FormatResult {
  const lineStart = start === 0 ? 0 : text.lastIndexOf('\n', start - 1) + 1
  const nextBreak = text.indexOf('\n', end > start ? end - 1 : end)
  const lineEnd = nextBreak === -1 ? text.length : nextBreak
  const block = text.slice(lineStart, lineEnd)
  const lines = block.split('\n')
  const nonEmpty = lines.filter((line) => line.length > 0)
  const allPrefixed = nonEmpty.length > 0 && nonEmpty.every((line) => match.test(line))

  let numbered = 0
  const updated = lines
    .map((line) => {
      if (allPrefixed) return line.replace(match, '')
      if (line.length === 0 && lines.length > 1) return line
      return prefixFor(numbered++) + line
    })
    .join('\n')

  const value = text.slice(0, lineStart) + updated + text.slice(lineEnd)
  if (start === end) {
    const caret = Math.max(lineStart, start + updated.length - block.length)
    return { value, selectionStart: caret, selectionEnd: caret }
  }
  return {
    value,
    selectionStart: lineStart,
    selectionEnd: lineStart + updated.length
  }
}

export function applyMarkdownFormat(
  text: string,
  rawStart: number,
  rawEnd: number,
  action: FormatAction
): FormatResult {
  const a = clamp(rawStart, text.length)
  const b = clamp(rawEnd, text.length)
  const start = Math.min(a, b)
  const end = Math.max(a, b)

  switch (action) {
    case 'bold':
      return wrapInline(text, start, end, '**')
    case 'italic':
      return wrapInline(text, start, end, '*')
    case 'strike':
      return wrapInline(text, start, end, '~~')
    case 'heading':
      return toggleLinePrefix(text, start, end, /^#{1,6}\s+/, () => '## ')
    case 'ul':
      return toggleLinePrefix(text, start, end, /^[-*+]\s+/, () => '- ')
    case 'ol':
      return toggleLinePrefix(text, start, end, /^\d+\.\s+/, (i) => `${i + 1}. `)
    case 'quote':
      return toggleLinePrefix(text, start, end, /^>\s?/, () => '> ')
    case 'code': {
      const selected = text.slice(start, end)
      if (selected.includes('\n')) {
        const leading = start > 0 && text[start - 1] !== '\n' ? '\n' : ''
        const trailing = end < text.length && text[end] !== '\n' ? '\n' : ''
        const fenceOpen = `${leading}\`\`\`\n`
        const fenceClose = `\n\`\`\`${trailing}`
        return {
          value: text.slice(0, start) + fenceOpen + selected + fenceClose + text.slice(end),
          selectionStart: start + fenceOpen.length,
          selectionEnd: start + fenceOpen.length + selected.length
        }
      }
      return wrapInline(text, start, end, '`')
    }
    case 'link': {
      const selected = text.slice(start, end)
      if (/^https?:\/\/\S+$/i.test(selected.trim())) {
        const url = selected.trim()
        const inserted = `[](${url})`
        return {
          value: text.slice(0, start) + inserted + text.slice(end),
          selectionStart: start + 1,
          selectionEnd: start + 1
        }
      }
      if (selected.length > 0) {
        const prefix = `[${selected}](`
        const url = 'https://'
        return {
          value: text.slice(0, start) + prefix + url + ')' + text.slice(end),
          selectionStart: start + prefix.length,
          selectionEnd: start + prefix.length + url.length
        }
      }
      const inserted = '[](https://)'
      return {
        value: text.slice(0, start) + inserted + text.slice(end),
        selectionStart: start + 1,
        selectionEnd: start + 1
      }
    }
  }
}

export interface EmailHtmlDocOptions {
  allowRemoteImages: boolean
  dir: string
  ink: string
  muted: string
  paper: string
  surface2: string
  line: string
  forest: string
}

function cssToken(value: string, fallback: string): string {
  const clean = value.trim().replace(/[<>;"'{}]/g, '')
  return clean || fallback
}

export function emailHtmlDocument(sanitizedHtml: string, opts: EmailHtmlDocOptions): string {
  const csp = opts.allowRemoteImages
    ? "default-src 'none'; img-src https: http:; style-src 'unsafe-inline';"
    : "default-src 'none'; style-src 'unsafe-inline';"
  const dir = opts.dir === 'rtl' ? 'rtl' : 'ltr'
  const ink = cssToken(opts.ink, '#18241e')
  const muted = cssToken(opts.muted, '#53685d')
  const paper = cssToken(opts.paper, '#ffffff')
  const surface2 = cssToken(opts.surface2, '#f3f6f1')
  const line = cssToken(opts.line, '#dae3d9')
  const forest = cssToken(opts.forest, '#156046')

  const css = [
    `body{margin:0;font:0.9375rem/1.6 system-ui,-apple-system,sans-serif;overflow-wrap:anywhere;color:${ink};background:${paper}}`,
    'h1,h2,h3,h4,h5,h6{margin:1em 0 0.45em;line-height:1.3;font-weight:600}',
    'h1{font-size:1.35em}h2{font-size:1.18em}h3{font-size:1.05em}',
    'p,ul,ol,blockquote,pre,table{margin:0.6em 0}',
    'body>:first-child{margin-top:0}body>:last-child{margin-bottom:0}',
    `a{color:${forest};text-underline-offset:2px}`,
    'ul,ol{padding-inline-start:1.45em}',
    'li{margin:0.2em 0}',
    `blockquote{border-inline-start:3px solid ${line};padding-inline-start:0.85em;margin-inline-start:0;color:${muted}}`,
    `code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:0.88em;background:${surface2};padding:0.12em 0.35em;border-radius:4px}`,
    `pre{background:${surface2};border:1px solid ${line};border-radius:8px;padding:0.75em 0.9em;overflow-x:auto}`,
    'pre code{background:transparent;padding:0;border-radius:0;font-size:0.86em}',
    `hr{border:0;border-top:1px solid ${line};margin:1em 0}`,
    'table{border-collapse:collapse;width:100%;font-size:0.92em}',
    `th,td{border:1px solid ${line};padding:0.4em 0.65em;text-align:start;vertical-align:top}`,
    `th{background:${surface2};font-weight:600}`,
    'img{max-width:100%;height:auto}'
  ].join('')

  return `<!doctype html><html dir="${dir}"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}"><style>${css}</style></head><body>${sanitizedHtml}</body></html>`
}
