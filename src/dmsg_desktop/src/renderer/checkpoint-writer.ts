/** What became of a draft save, the same for mail, vault and channel editors. */
export type DraftSave = 'saved' | 'stale' | 'consumed'

/** Coalesce typing. A flush joins the current write and persists the newest value after it. */
export class CheckpointWriter {
  private timer?: ReturnType<typeof setTimeout>
  private since?: number
  private dirty = false
  private pending?: Promise<void>
  private readonly write: () => Promise<void>

  constructor(write: () => Promise<void>) { this.write = write }

  schedule() {
    this.dirty = true
    const now = Date.now()
    this.since ??= now
    clearTimeout(this.timer)
    this.timer = setTimeout(() => this.background(), Math.max(0, Math.min(300, this.since + 2000 - now)))
  }

  private stopTimer() {
    clearTimeout(this.timer)
    this.timer = this.since = undefined
  }

  private async drain() {
    while (this.dirty) {
      this.stopTimer()
      this.dirty = false
      try { await this.write() }
      catch (error) { this.dirty = true; throw error }
    }
  }

  flush(): Promise<void> {
    this.stopTimer()
    if (this.pending) return this.pending.then(() => this.flush())
    if (!this.dirty) return Promise.resolve()
    this.pending = this.drain().finally(() => { this.pending = undefined })
    return this.pending
  }

  // The owner displays the error and lets the user retry. Lock never waits on IPC.
  background() { void this.flush().catch(() => {}) }

  async cancel() {
    this.stopTimer()
    this.dirty = false
    await this.pending?.catch(() => {})
    this.dirty = false
  }
}

export function flushOnLeave(get: () => CheckpointWriter | undefined) {
  const save = () => get()?.background()
  window.addEventListener('blur', save)
  window.addEventListener('dmsg-before-lock', save)
  return () => {
    window.removeEventListener('blur', save)
    window.removeEventListener('dmsg-before-lock', save)
    save()
  }
}
