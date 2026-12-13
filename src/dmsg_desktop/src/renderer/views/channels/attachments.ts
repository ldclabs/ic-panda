type Pinned = { id: string; name: string }
type Selected = Pinned & { current?: string }

/** An explicit pick can update the selected version, never guess a missing one. */
export function mergeChannelFiles(existing: Pinned[], selected: Selected[]): Pinned[] | null {
  const byFile = new Map(existing.map(item => [item.id.split('@')[0], item]))
  for (const file of selected) {
    if (!file.id || !file.current || file.id.includes('@') || file.current.includes('@')) return null
    byFile.set(file.id, { id: file.id + '@' + file.current, name: file.name })
  }
  return [...byFile.values()]
}
