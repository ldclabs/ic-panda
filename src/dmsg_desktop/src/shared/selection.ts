/** Inclusive slice between two row IDs in display order, falling back to `[to]` when `from` is absent. */
export function sliceRange(orderedIds: readonly string[], from: string | null | undefined, to: string, limit = Infinity): string[] {
  if (!from) return orderedIds.includes(to) ? [to] : []
  const a = orderedIds.indexOf(from)
  const b = orderedIds.indexOf(to)
  if (a < 0) return b >= 0 ? [to] : []
  if (b < 0) return []
  const [lo, hi] = a <= b ? [a, b] : [b, a]
  return orderedIds.slice(lo, hi + 1).slice(0, limit)
}

/** Toggle `id` in a multi-selection set, seeding with `seedId` when starting from a single focused row. */
export function toggleChoice(
  current: ReadonlySet<string>,
  id: string,
  allowedIds?: ReadonlySet<string>,
  seedId?: string | null,
  limit = Infinity
): Set<string> {
  const next = new Set(current.size ? current : seedId && (!allowedIds || allowedIds.has(seedId)) ? [seedId] : [])
  if (next.has(id)) next.delete(id)
  else if ((!allowedIds || allowedIds.has(id)) && next.size < limit) next.add(id)
  return next
}

/** Safe `localStorage` read that degrades cleanly when storage is unavailable. */
export function readStorage(key: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key) ?? null
  } catch {
    return null
  }
}

/** Safe `localStorage` write that degrades cleanly when storage is unavailable. */
export function writeStorage(key: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key, value)
  } catch {
    /* kept in memory for this window only */
  }
}
