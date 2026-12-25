/** Validated external web destination without credentials; rejects relative, non-web, or userinfo URLs. */
export function webDestination(value: string): { url: string; host: string } | null {
  try {
    const url = new URL(value)
    if (!['http:', 'https:'].includes(url.protocol) || !url.hostname || url.username || url.password) return null
    return { url: url.href, host: url.host }
  } catch {
    return null
  }
}

/** Extract only the bare address portion of a `mailto:` link, stripping query/hash parameters and control characters. */
export function mailtoAddress(value: string): string | null {
  if (!/^mailto:/i.test(value)) return null
  const raw = value.slice(7).split(/[?#]/, 1)[0] ?? ''
  let decoded = raw
  try {
    decoded = decodeURIComponent(raw)
  } catch {
    return null
  }
  const address = decoded.trim()
  if (!address || /[\x00-\x1f\x7f]/.test(address)) return null
  return address
}
