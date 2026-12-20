/** Category accounting returned by `files/cloud_breakdown`. */
export type CloudCategory = {
  reserved: number
  committed: number
  items: number
}

export type CloudQuota = {
  reserved: number
  committed: number
  storage_limit: number | null
  status: string
}

/** Read-only per-category cloud storage breakdown from the daemon. */
export type CloudBreakdown = CloudQuota & {
  available: number | null
  backups: CloudCategory
  links: CloudCategory
  vault: CloudCategory
  email: CloudCategory
  channels: CloudCategory
  file_requests: CloudCategory
  pending_release: CloudCategory
  other: CloudCategory
  cleanup_errors: number
  reconciled: boolean
}

export type BreakdownKey =
  | 'backups'
  | 'links'
  | 'email'
  | 'channels'
  | 'vault'
  | 'file_requests'
  | 'pending_release'
  | 'other'

export type BreakdownRow = {
  key: BreakdownKey
  bytes: number
  reserved: number
  committed: number
  items: number
  sharePercent: number
  route?: string
}

export type StorageRoom = {
  used: number
  limit: number | null
  available: number | null
  percent: number
  tone: 'forest' | 'warn' | 'danger'
}

const ROUTES: Partial<Record<BreakdownKey, string>> = {
  backups: '/files/cloud',
  links: '/files/links',
  email: '/inbox',
  channels: '/channels',
  vault: '/vault',
  file_requests: '/files/requests'
}

const BASE_ORDER: BreakdownKey[] = [
  'backups',
  'links',
  'email',
  'channels',
  'vault',
  'file_requests'
]

/** Compute used, remaining, percent and alert tone from a quota projection. */
export function storageRoom(usage?: Partial<CloudQuota> | null): StorageRoom {
  const used = Math.max(0, (usage?.reserved ?? 0) + (usage?.committed ?? 0))
  // A stale plan may carry its last limit. It cannot establish current availability.
  const limit = usage?.status === 'unknown' ? null : usage?.storage_limit ?? null
  const available = limit != null ? Math.max(0, limit - used) : null
  // The account-wide over_limit flag also covers channels. Use bytes for this meter.
  const full = limit != null && used > 0 && used >= limit
  const percent = full ? 100 : limit ? Math.min(99, Math.round((used / limit) * 100)) : 0
  const tone = full ? 'danger' : percent >= 80 ? 'warn' : 'forest'
  return { used, limit, available, percent, tone }
}

/** Order breakdown rows by size descending while keeping main categories visible. */
export function breakdownRows(breakdown: CloudBreakdown): BreakdownRow[] {
  const keys: BreakdownKey[] = [...BASE_ORDER]
  const pending = breakdown.pending_release
  if ((pending?.reserved ?? 0) + (pending?.committed ?? 0) > 0 || (pending?.items ?? 0) > 0) {
    keys.push('pending_release')
  }
  const other = breakdown.other
  if ((other?.reserved ?? 0) + (other?.committed ?? 0) > 0 || (other?.items ?? 0) > 0) {
    keys.push('other')
  }
  const totalUsed = Math.max(
    0,
    (breakdown.reserved ?? 0) + (breakdown.committed ?? 0),
    keys.reduce((sum, key) => sum + (breakdown[key]?.reserved ?? 0) + (breakdown[key]?.committed ?? 0), 0)
  )
  return keys
    .map((key, index) => {
      const cat = breakdown[key] ?? { reserved: 0, committed: 0, items: 0 }
      const reserved = Math.max(0, cat.reserved ?? 0)
      const committed = Math.max(0, cat.committed ?? 0)
      const bytes = reserved + committed
      const sharePercent = totalUsed > 0 ? (bytes / totalUsed) * 100 : 0
      return {
        key,
        bytes,
        reserved,
        committed,
        items: cat.items ?? 0,
        sharePercent,
        route: ROUTES[key],
        index
      }
    })
    .sort((a, b) => (b.bytes !== a.bytes ? b.bytes - a.bytes : a.index - b.index))
    .map(({ index: _index, ...row }) => row)
}
