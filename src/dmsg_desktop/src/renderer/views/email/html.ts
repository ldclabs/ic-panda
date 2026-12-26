import { emailLayout } from './format'
import { webDestination } from '../../../shared/links'

function hasContent(node: Node) {
  return /[^\s\u200b-\u200d\ufeff]/.test(node.textContent ?? '')
}

/** Preserve data grids, including headerless ones. Mail templates often use a
 * whole table for a spacer, a button or a single column of paragraphs. */
function layoutTable(table: HTMLTableElement) {
  if (table.getAttribute('role') === 'presentation') return true
  const rows = Array.from(table.rows)
  if (table.tHead || rows.some(row => Array.from(row.cells).some(cell => cell.tagName === 'TH'))) return false
  return rows.length < 2 || rows.every(row => row.cells.length <= 1) || !!table.querySelector('table')
}

function formatLayout(table: HTMLTableElement) {
  table.setAttribute('role', 'presentation')
  for (const row of Array.from(table.rows)) {
    for (const cell of Array.from(row.cells)) {
      if (!hasContent(cell) && !cell.querySelector('img,hr')) cell.remove()
    }
    if (!row.cells.length) {
      row.remove()
      continue
    }
    for (const cell of Array.from(row.cells)) {
      if (cell.querySelector('img,hr')) continue
      const anchors = Array.from(cell.querySelectorAll<HTMLAnchorElement>('a[href]'))
        .filter(anchor => anchor.closest('table') === table)
      const anchor = anchors.length === 1 ? anchors[0] : null
      if (anchor && hasContent(anchor) && cell.textContent.trim() === anchor.textContent.trim()) {
        anchor.className = 'mail-action'
        // Show the real host beside standalone actions without repeating it
        // across a row of choices such as Yes / No / Maybe.
        if (row.cells.length === 1 && !anchor.textContent.toLowerCase().includes(anchor.title)) {
          const host = cell.ownerDocument.createElement('span')
          host.className = 'mail-host'
          host.textContent = anchor.title
          anchor.after(' ', host)
        }
      }
    }
  }
}

/** Work in an inert template. Only the opaque, scriptless frame gets markup.
 * Its anchors refer to this document only. A new key on each render means
 * queued clicks can never select a destination in a different message. */
export function emailHtmlContent(sanitized: string) {
  const template = document.createElement('template')
  template.innerHTML = sanitized
  const content = template.content
  const links = new Map<string, { url: string; host: string }>()
  const prefix = 'about:srcdoc#mail-' + crypto.randomUUID() + '-'
  for (const anchor of content.querySelectorAll('a')) {
    const link = webDestination(anchor.getAttribute('href') ?? '')
    anchor.removeAttribute('href')
    anchor.removeAttribute('target')
    if (!link) continue
    const fragment = prefix + links.size
    links.set(fragment, link)
    anchor.setAttribute('href', fragment)
    anchor.title = link.host
    for (const child of anchor.querySelectorAll('[title]')) child.removeAttribute('title')
    if (!hasContent(anchor) && !anchor.querySelector('img')) anchor.textContent = link.host
  }
  for (const table of content.querySelectorAll('table')) {
    if (layoutTable(table)) formatLayout(table)
  }
  if (!hasContent(content) && !content.querySelector('img')) return null

  // Image dimensions aren't known until loading. Bound the extra work for long mail.
  const sizing = sanitized.length <= 128 * 1024 && !content.querySelector('img') ? sizingBody(content) : null
  return { html: template.innerHTML, links, sizing }
}

// An opaque frame cannot report its height. Let the parent lay out just text and
// fixed typographic primitives at the same width. Never adopt sender nodes,
// copy arbitrary attributes or create a resource-loading element in the app.
const textTags = new Set(
  'a abbr b blockquote br code dd del div dl dt em h1 h2 h3 h4 h5 h6 hr i ins li ol p pre q s small span strong sub sup table tbody td tfoot th thead tr u ul'.split(' ')
)

function sizingBody(source: DocumentFragment) {
  const body = document.createElement('body')
  body.dir = 'auto'
  function append(parent: HTMLElement, node: Node) {
    if (node.nodeType === Node.TEXT_NODE) {
      parent.append(node.textContent ?? '')
    } else if (node instanceof HTMLElement && textTags.has(node.localName)) {
      const box = document.createElement(node.localName)
      if (node.className === 'mail-action' || node.className === 'mail-host') box.className = node.className
      if (node.getAttribute('role') === 'presentation') box.role = 'presentation'
      if (box instanceof HTMLTableCellElement && node instanceof HTMLTableCellElement) {
        box.colSpan = node.colSpan
        box.rowSpan = node.rowSpan
      }
      for (const child of node.childNodes) append(box, child)
      parent.append(box)
    }
  }
  for (const child of source.childNodes) append(body, child)
  return body
}

export function sizeEmail(host: HTMLElement, body: HTMLElement | null) {
  const shadow = host.attachShadow({ mode: 'closed' })
  const style = document.createElement('style')
  style.textContent = emailLayout
  function update(next: HTMLElement | null) {
    shadow.replaceChildren(style)
    if (next) shadow.append(next)
    host.style.height = next ? '' : '68vh'
  }
  update(body)
  return { update }
}
