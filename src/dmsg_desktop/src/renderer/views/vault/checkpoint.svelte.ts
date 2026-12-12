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

  constructor(session: string) { this.session = session }

  async restore() {
    const rows = await call<Draft[]>('vault/draft_list', { session: this.session })
    this.draft = rows.find(row => row.active) ?? null
    if (this.draft && this.form?.version !== 1) throw new Error('Unsupported draft')
    return this.draft
  }

  get form() { return this.draft && JSON.parse(this.draft.form) }
  get kind(): ItemType | undefined { return this.form?.kind }

  update(kind: ItemType, input: string, initial: string, item: string | null, base: string | null) {
    const old = this.draft
    if (old && old.item_id !== item) {
      this.error = errorText(new Error('Another draft is active'))
      return
    }
    const form = JSON.stringify({ version: 1, kind, input, initial })
    if (old?.form === form || (!old && input === initial)) return
    this.draft = {
      id: old?.id ?? crypto.randomUUID().replaceAll('-', '') + crypto.randomUUID().replaceAll('-', ''),
      item_id: item, base_revision: old?.base_revision ?? base, revision: (old?.revision ?? 0) + 1, form, active: true
    }
    void this.persist()
  }

  async persist() {
    const draft = this.draft
    if (!draft) return
    this.saving = true
    this.error = ''
    try {
      if (!await call('vault/draft_save', { session: this.session, draft })) throw new Error('Closed editor')
    } catch (e) {
      if (this.draft === draft) this.error = errorText(e)
    } finally {
      if (this.draft === draft) this.saving = false
    }
  }

  async commit(type: ItemType, changes: Record<string, unknown>, item: string | null = null) {
    const draft = this.draft
    if (!draft || draft.item_id !== item) throw new Error('Missing draft')
    const entry = await call('vault/draft_commit', { session: this.session, draft, type, changes })
    if (this.draft === draft) this.draft = null
    return entry
  }

  async discard() {
    const draft = this.draft
    if (draft) await call('vault/draft_discard', { session: this.session, id: draft.id })
    if (this.draft === draft) this.draft = null
  }
}
