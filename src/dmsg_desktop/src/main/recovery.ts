import { isRead, requestKey } from '../shared/requests.ts'

export type RecoveryState = 'idle' | 'recovering' | 'offline'

/** Side-effect-free reads that carry private input, reveal secret values, or export interactive payloads:
 * never replayed automatically in the background after a timeout or transient error. */
export const NO_BACKGROUND_RETRY = new Set([
  'recovery/verify_pq_kit',
  'email/render_markdown',
  'vault/reveal',
  'vault/otp',
  'contacts/export_vcard',
  'device/pair_scan'
])

/** Background recovery of failed reads, bound to one daemon/account session.
 * No write, approval, signing or payment operation can enter this queue. */
export class ReadRecovery {
  state: RecoveryState = 'idle'
  generation = 0
  viewGeneration = 0
  private visible = true
  private failed = new Map<string, { method: string; params: unknown }>()
  private timer: ReturnType<typeof setTimeout> | undefined
  private running = false
  private rounds = 0

  private read: (method: string, params: unknown) => Promise<unknown>
  private changed: () => void
  private recovered: () => void
  private delay: number

  constructor(
    read: (method: string, params: unknown) => Promise<unknown>,
    changed: () => void,
    recovered: () => void,
    delay = 5000,
  ) { this.read = read; this.changed = changed; this.recovered = recovered; this.delay = delay }

  // Drop display retries when their route/window goes away. Session reads
  // without a display mode are independent of the current screen.
  leaveView(visible = this.visible) {
    this.visible = visible
    this.viewGeneration++
    for (const [key, request] of this.failed) {
      if (this.displayRead(request.params)) this.failed.delete(key)
    }
    if (!this.failed.size) {
      clearTimeout(this.timer)
      this.timer = undefined
      this.rounds = 0
      this.set('idle')
    }
  }

  private displayRead(params: unknown) {
    return ['local', 'swr', 'fresh'].includes((params as { mode?: string } | null)?.mode ?? '')
  }

  add(method: string, params: unknown, generation: number, view = this.viewGeneration) {
    if (this.displayRead(params) && (!this.visible || view !== this.viewGeneration)) return
    // These reads carry private user input or reveal secret material. Only the active caller may retry them.
    if (generation !== this.generation || NO_BACKGROUND_RETRY.has(method) || !isRead(method, params)) return
    this.failed.set(requestKey(method, params), { method, params })
    this.set(this.rounds ? 'offline' : 'recovering')
    this.schedule()
  }

  reset() {
    this.generation++
    this.failed.clear()
    clearTimeout(this.timer)
    this.timer = undefined
    this.rounds = 0
    this.set('idle')
  }

  private set(state: RecoveryState) {
    if (state !== this.state) { this.state = state; this.changed() }
  }

  private schedule() {
    if (this.timer || this.running || !this.failed.size) return
    this.timer = setTimeout(() => { this.timer = undefined; void this.retry() }, Math.min(this.delay * 2 ** this.rounds, 60_000))
  }

  async retry() {
    if (this.running || !this.failed.size) return
    clearTimeout(this.timer)
    this.timer = undefined
    const generation = this.generation
    this.running = true
    this.set('recovering')
    let recovered = false
    try {
      // Sequential reads keep an outage from causing a retry burst.
      for (const [key, request] of [...this.failed]) {
        if (generation !== this.generation) break
        if (this.failed.get(key) !== request) continue
        try {
          await this.read(request.method, request.params)
          if (generation !== this.generation) break
          if (this.failed.get(key) !== request) continue
          this.failed.delete(key)
          recovered = true
        } catch (error) {
          if (generation !== this.generation) break
          if (this.failed.get(key) !== request) continue
          if ((error as { code?: string }).code !== 'NETWORK_UNAVAILABLE') {
            this.failed.delete(key)
            recovered = true // Reload to show the authoritative refusal.
          }
        }
      }
    } finally {
      this.running = false
      if (generation === this.generation) {
        // Backoff counts consecutive failed rounds; a drained queue starts over.
        this.rounds = this.failed.size ? this.rounds + 1 : 0
        this.set(this.failed.size ? 'offline' : 'idle')
        if (recovered) this.recovered()
      }
      this.schedule()
    }
  }
}
