const ACCOUNT_ID_RE = /^[0-9a-v]{20}$/i

export function isAccountId(value: string): boolean {
  return ACCOUNT_ID_RE.test(value.trim())
}

export function visibleDmsgHandle(
  pinnedHandle?: string | null,
  displayHandle?: string | null
): string | undefined {
  const pinned = (pinnedHandle ?? '').trim().replace(/^@+|@+$/g, '')
  if (!pinned) return undefined
  const display = (displayHandle ?? '').trim().replace(/^@+|@+$/g, '')
  if (display && display.toLowerCase() === pinned.toLowerCase()) return display
  return pinned
}

export function dmsgMailRecipient(
  accountId: string,
  pinnedHandle?: string | null,
  displayHandle?: string | null
): string {
  const handle = visibleDmsgHandle(pinnedHandle, displayHandle)
  return handle ? `@${handle}` : accountId
}

export function splitMailRecipients(raw: string): string[] {
  return raw
    .split(/[,;\n]+/)
    .map((s) => s.trim())
    .filter(Boolean)
}

export function appendMailRecipient(current: string, picked: string, replacing?: string): string {
  const items = splitMailRecipients(current)
  const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase()
  const existing = items.findIndex((item) => same(item, picked))
  if (existing >= 0) {
    items[existing] = picked
    if (replacing && !same(replacing, picked)) {
      return items.filter((item) => !same(item, replacing)).join(', ')
    }
    return items.join(', ')
  }
  if (replacing) {
    const accountIdx = items.findIndex((item) => same(item, replacing))
    if (accountIdx >= 0) {
      items[accountIdx] = picked
      return items.join(', ')
    }
  }
  items.push(picked)
  return items.join(', ')
}

export function preferredMailRecipient(address: string, handles: Record<string, string>): string {
  return handles[address.trim().toLowerCase()] ?? address
}

export function preferredMailRecipients(raw: string, handles: Record<string, string>): string {
  if (!Object.keys(handles).length) return raw
  return splitMailRecipients(raw)
    .map((item) => preferredMailRecipient(item, handles))
    .join(', ')
}

export function replyAllCcRecipients(
  candidates: string[],
  selfAddr: string,
  primaryRaw: string,
  handles: Record<string, string>
): string[] {
  const seen = new Set<string>()
  const selfNorm = selfAddr.trim().toLowerCase()
  if (selfNorm) seen.add(selfNorm)
  for (const addr of splitMailRecipients(primaryRaw)) {
    seen.add(addr.toLowerCase())
    seen.add(preferredMailRecipient(addr, handles).toLowerCase())
  }
  const out: string[] = []
  for (const raw of candidates) {
    const trimmed = raw.trim()
    if (!trimmed) continue
    const norm = trimmed.toLowerCase()
    const preferred = preferredMailRecipient(trimmed, handles)
    const prefNorm = preferred.toLowerCase()
    if (seen.has(norm) || seen.has(prefNorm)) continue
    seen.add(norm)
    seen.add(prefNorm)
    out.push(preferred)
  }
  return out
}
