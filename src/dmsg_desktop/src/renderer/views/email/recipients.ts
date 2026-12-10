const ACCOUNT_ID_RE = /^[0-9a-v]{19}[0g]$/i
const HANDLE_RE = /^[a-z0-9][a-z0-9_]{0,18}$/i
const EMAIL_LOCAL_RE = /^[a-z0-9!#$%&'*+/=?^_`{|}~.-]{1,64}$/i
const DOMAIN_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i

export function isAccountId(value: string): boolean {
  return ACCOUNT_ID_RE.test(value.trim())
}

export function isValidMailHandle(value: string): boolean {
  return HANDLE_RE.test(value)
}

export function isValidMailbox(value: string): boolean {
  if (value.length < 5 || value.length > 254) return false
  const parts = value.split('@')
  if (parts.length !== 2) return false
  const [local, domain] = parts
  if (!EMAIL_LOCAL_RE.test(local)) return false
  if (domain.length < 3 || domain.length > 253 || !domain.includes('.')) return false
  return domain.split('.').every((label) => DOMAIN_LABEL_RE.test(label))
}

export function isValidMailRecipient(value: string): boolean {
  const trimmed = value.trim()
  if (!trimmed) return false
  if (trimmed.startsWith('@')) return isValidMailHandle(trimmed.slice(1))
  if (trimmed.includes('@')) {
    if (!isValidMailbox(trimmed)) return false
    const lower = trimmed.toLowerCase()
    if (lower.endsWith('@dmsg.net')) {
      const base = lower.slice(0, -'@dmsg.net'.length).split('+')[0] ?? ''
      if (!base.includes('-') && !base.includes('.')) {
        return isAccountId(base) || isValidMailHandle(base)
      }
    }
    return true
  }
  return isAccountId(trimmed)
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
