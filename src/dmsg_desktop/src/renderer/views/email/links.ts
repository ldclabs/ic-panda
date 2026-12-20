/** Only web destinations go through the reader's external-link confirmation. */
export function webDestination(value: string) {
  try {
    const url = new URL(value)
    if (!['http:', 'https:'].includes(url.protocol) || !url.hostname || url.username || url.password) return null
    return { url: url.href, host: url.host }
  } catch {
    return null
  }
}
