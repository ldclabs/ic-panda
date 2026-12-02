/** Only web destinations go through the reader's external-link confirmation. */
export function webDestination(value: string) {
  try {
    const url = new URL(value)
    if (!['http:', 'https:'].includes(url.protocol) || !url.hostname) return null
    return { url: url.href, host: url.host }
  } catch {
    return null
  }
}

/** Keep mail HTML in its scriptless sandbox. An inert template collects links for
 * the app's confirmation dialog without fetching images or mounting sender markup. */
export function emailHtmlContent(sanitized: string) {
  const template = document.createElement('template')
  template.innerHTML = sanitized
  const links = new Map<string, {url: string; host: string; label: string}>()
  for (const anchor of template.content.querySelectorAll('a[href]')) {
    const link = webDestination(anchor.getAttribute('href') ?? '')
    if (link && !links.has(link.url)) links.set(link.url, { ...link, label: anchor.textContent?.trim() || link.host })
    anchor.removeAttribute('href')
    anchor.removeAttribute('target')
  }
  return { html: template.innerHTML, links: [...links.values()] }
}
