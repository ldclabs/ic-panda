import { CheckpointWriter, type DraftSave } from '../../checkpoint-writer'
import { call, errorText } from '../../rpc'
import type { ItemType } from './vault'

interface Draft {
  id: string
  item_id: string | null
  base_revision: string | null
  revision: number
  form: string
  active: boolean
}

/** One open form, bound to its original daemon session and vault head. */
export class VaultCheckpoint {
  readonly session: string
  draft: Draft | null = $state.raw(null)
  error = $state('')
  saving = $state(false)

  readonly writer = new CheckpointWriter(() => this.write())
  private readonly ids = new Map<string | null, string>()
  private opening = 0

  constructor(session: string) { this.session = session }

  async restore() {
    const rows = await call<Pick<Draft, 'id' | 'item_id' | 'active'>[]>('vault/draft_list', { session: this.session })
    for (const row of rows) this.ids.set(row.item_id, row.id)
    const active = rows.find(row => row.active)
    if (active) {
      this.ids.set(active.item_id, active.id)
      await this.open(active.item_id)
    }
    return this.draft
  }

  async open(item: string | null) {
    const request = ++this.opening
    await this.writer.flush()
    if (request !== this.opening) return false
    if (this.draft?.item_id === item) return true
    const id = this.ids.get(item)
    const draft = id ? await call<Draft>('vault/draft_get', { session: this.session, id }) : null
    if (request !== this.opening) return false
    if (id && (draft?.id !== id || draft.item_id !== item || JSON.parse(draft.form)?.version !== 1)) {
      throw new Error('Invalid draft')
    }
    this.draft = draft
    this.error = ''
    return true
  }

  get form() { return this.draft && JSON.parse(this.draft.form) }
  get kind(): ItemType | undefined { return this.form?.kind }

  update(kind: ItemType, input: string, initial: string, item: string | null, base: string | null) {
    const old = this.draft
    if (old && old.item_id !== item) return
    const form = JSON.stringify({ version: 1, kind, input, initial })
    if (old?.form === form || (!old && input === initial)) return
    this.draft = {
      id: old?.id ?? crypto.randomUUID().replaceAll('-', '') + crypto.randomUUID().replaceAll('-', ''),
      item_id: item, base_revision: old?.base_revision ?? base, revision: (old?.revision ?? 0) + 1, form, active: true
    }
    this.ids.set(item, this.draft.id)
    this.saving = true
    this.writer.schedule()
  }

  persist() { this.writer.background() }

  private async write() {
    const draft = this.draft
    if (!draft) return
    this.saving = true
    this.error = ''
    try {
      if (await call<DraftSave>('vault/draft_save', { session: this.session, draft }) !== 'saved') throw new Error('Closed editor')
    } catch (e) {
      if (this.draft === draft) this.error = errorText(e)
      throw e
    } finally {
      if (this.draft === draft) this.saving = false
    }
  }

  async commit(type: ItemType, changes: Record<string, unknown>, item: string | null = null) {
    await this.writer.flush()
    const draft = this.draft
    if (!draft || draft.item_id !== item) throw new Error('Missing draft')
    const entry = await call('vault/draft_commit', { session: this.session, draft, type, changes })
    this.ids.delete(item)
    if (this.draft === draft) this.draft = null
    return entry
  }

  async discard() {
    const draft = this.draft
    if (!draft) return
    await this.writer.cancel()
    try { await call('vault/draft_discard', { session: this.session, id: draft.id }) }
    catch (e) { this.writer.schedule(); throw e }
    this.ids.delete(draft.item_id)
    this.error = ''
    this.saving = false
    if (this.draft === draft) this.draft = null
  }
}
