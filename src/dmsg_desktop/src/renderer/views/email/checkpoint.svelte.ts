import { call, errorText } from '../../rpc'

export interface Context {
  to: string
  account: string
  cc: string
  subject: string
  inReplyTo: string
  threadId: string
  from: string
}

type State = { version: 1; active?: string; drafts: Record<string, { context: Context; input: any }> }

/** One monotonically versioned encrypted editor per unlocked account. */
export class MailCheckpoint {
  readonly session: string
  state: State = { version: 1, drafts: {} }
  revision = 0
  saving = $state(false)
  error = $state('')
  private written = 0
  private pending?: Promise<void>

  constructor(session: string) { this.session = session }

  async restore() {
    const row = await call<[number, string] | null>('email/editor_checkpoint_get', { session: this.session })
    if (row) {
      this.revision = this.written = row[0]
      const decoded = JSON.parse(row[1])
      if (decoded.version !== 1 || !decoded.drafts) throw new Error('Unsupported draft')
      this.state = decoded
    }
    return this.state.active ? this.state.drafts[this.state.active]?.context : undefined
  }

  change(key: string, context: Context, input: any, active: boolean) {
    const state = this.state
    if (state.active === (active ? key : undefined) && JSON.stringify(state.drafts[key]) === JSON.stringify({ context, input })) return
    state.drafts[key] = { context, input }
    if (active) state.active = key
    else if (state.active === key) delete state.active
    this.revision++
    void this.flush().catch(() => {})
  }

  flush(): Promise<void> {
    if (this.pending) return this.pending.then(() => this.written < this.revision ? this.flush() : undefined)
    if (this.written === this.revision) return Promise.resolve()
    this.saving = true
    this.error = ''
    this.pending = this.write().catch(e => { this.error = errorText(e); throw e })
      .finally(() => { this.pending = undefined; this.saving = false })
    return this.pending
  }

  private async write() {
    while (this.written < this.revision) {
      const revision = this.revision
      await call('email/editor_checkpoint_save', { session: this.session, revision, state: JSON.stringify(this.state) })
      this.written = revision
    }
  }

  async finish(key: string, queued?: unknown) {
    await this.flush()
    const revision = this.revision
    if (queued) await call('email/queue', { session: this.session, draft: key, revision, input: queued })
    if (this.revision !== revision) throw new Error('Draft changed')
    delete this.state.drafts[key]
    if (this.state.active === key) delete this.state.active
    this.revision++
    if (queued) this.written = this.revision
    else await this.flush()
  }
}
