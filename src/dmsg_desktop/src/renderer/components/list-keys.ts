/** Move keyboard focus through a single-selection list. Enter opens the focused row. */
export function focusListRow(event: KeyboardEvent) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return
  const row = event.currentTarget as HTMLButtonElement
  const rows = Array.from(row.closest('[data-list]')?.querySelectorAll<HTMLButtonElement>('[data-row]') ?? [])
  const at = rows.indexOf(row)
  if (at < 0) return
  let next: number
  switch (event.key) {
    case 'ArrowDown': next = Math.min(rows.length - 1, at + 1); break
    case 'ArrowUp': next = Math.max(0, at - 1); break
    case 'Home': next = 0; break
    case 'End': next = rows.length - 1; break
    default: return
  }
  event.preventDefault()
  rows[next]?.focus()
}
