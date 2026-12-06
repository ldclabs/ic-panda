/** Prepared daemon plans for UI tests. Product policy is tested in Rust vectors. */
import { createHash } from 'node:crypto'

const hash = (value) => createHash('sha256').update(value).digest('hex')
const clone = (value) => JSON.parse(JSON.stringify(value))
const PLAN_ACTIONABLE_MS = 86_400_000

const isActionable = (item, now = Date.now()) => {
  if (!item.open) return false
  switch (item.target.kind) {
    case 'recovery':
    case 'approval':
    case 'wallet':
    case 'task':
    case 'service':
      return true
    case 'plan':
      return item.deadline !== null && item.deadline <= now + PLAN_ACTIONABLE_MS
    case 'summary':
      return item.target.id === 'security' || item.target.id === 'action'
    default:
      return false
  }
}

const sameActiveTarget = (target, active) => {
  if (!active) return false
  if (['email', 'inbox'].includes(target.kind) && ['email', 'inbox'].includes(active.kind)) return true
  if (target.kind === 'recovery' && active.kind === 'recovery') return true
  if (target.kind === 'plan' && active.kind === 'plan') return true
  return JSON.stringify(target) === JSON.stringify(active)
}

export function notificationsFixture(account, changed) {
  const categories = Object.fromEntries(['security', 'action', 'message', 'service'].map((kind) => [kind, { enabled: true, sound: kind === 'security' }]))
  let global = { revision: 1, enabled: true, paused_until: null, quiet_hours: null, security_exception: false, badge: 'all' }
  const settings = new Map([[account, { revision: 1, enabled: true, categories, agent_mail: {}, remote_revision: 1 }]])
  const items = new Map(), history = new Map(), pending = [], removed = []
  let context = { foreground: false, active_target: null }, recoveryDigest = null
  const category = (target) => target.kind === 'recovery' ? 'security'
    : ['approval', 'task', 'wallet'].includes(target.kind) ? 'action'
    : ['plan', 'service'].includes(target.kind) ? 'service'
    : target.kind === 'summary' ? target.id : 'message'
  const identity = (target, owner = account) => hash(JSON.stringify([owner, target]))
  const row = (target, values = {}, owner = account) => {
    const item = { id: identity(target, owner), account: owner, target, group: identity(target, owner), version: '1', sync_seq: '1', hint_id: null, open: true,
      unread: category(target) === 'message' ? 1 : 0,
      first_at: Date.now(), updated_at: Date.now(), deadline: null, notified: '0', stage: 0,
      attempted_at: null, pending_since: Date.now(), snoozed_until: null, muted: false, muted_until: null, quiet: false, ...values }
    items.set(item.id, item)
    return item
  }
  const enqueue = (item, values = {}) => {
    const plan = { system_id: hash(`group:${item.id}`), delivery_id: hash(`delivery:${item.id}:${item.version}:${item.snoozed_until}`), account: item.account,
      category: category(item.target), target: item.target, covered: [{ id: item.id, version: item.version, stage: 1 }], count: item.unread,
      sound: category(item.target) === 'security', in_app: context.foreground, update: false, attempted_at: Date.now(), ...values }
    pending.push(plan)
    changed('notifications/changed')
    return plan
  }
  const ref = (target) => {
    const item = items.get(identity(target))
    return item ? { id: item.id, version: item.version } : null
  }
  const methods = {
    'notifications/migrate': () => ({ imported: true, awaiting_account: 0 }),
    'notifications/settings': (p = {}) => ({ global: clone(global), account: clone(settings.get(p.account ?? account) ?? null), account_id: p.account ?? account, remote_supported: false }),
    'notifications/settings_set': (p) => {
      const old = p.scope === 'installation' ? global : settings.get(p.account ?? account)
      if (!old || old.revision !== p.expected_revision) throw { code: 'VERSION_CONFLICT', message: 'Settings changed. Review and save again.' }
      const value = { ...clone(p.settings), revision: old.revision + 1 }
      if (p.scope === 'installation') global = value
      else { value.remote_revision = old.remote_revision; settings.set(p.account ?? account, value) }
      changed('notifications/changed')
      return { settings: clone(value), pending_sync: true }
    },
    'notifications/context': (p) => { context = clone(p.context); return null },
    'notifications/list': (p = {}) => {
      if (p.scope !== undefined && p.scope !== null && p.scope !== 'open') throw { code: 'INVALID_INPUT', message: 'scope' }
      let list = [...items.values()].filter((item) => item.account === (p.account ?? account))
      if (p.id) list = list.filter((item) => item.id === p.id)
      else list = list.filter((item) => isActionable(item))
      return { items: clone(list), next_cursor: null }
    },
    'notifications/status': () => {
      const values = [...items.values()].filter((item) => item.open)
      const count = (rows) => ({
        actionable: rows.filter((item) => isActionable(item)).length,
        unread: rows.filter((item) => category(item.target) === 'message' && !item.muted && !['agent_mail', 'inbox'].includes(item.target.kind)).reduce((sum, item) => sum + (item.unread ?? 0), 0),
        unverified: rows.some((item) => item.unread === null)
      })
      const counts = count(values)
      return { counts, accounts: [...settings].map(([acct, value]) => ({ account: acct, enabled: value.enabled, counts: count(values.filter((item) => item.account === acct)), pending_sync: value.revision > value.remote_revision })), badge: global.badge === 'off' ? 0 : counts.actionable + (global.badge === 'actions' ? 0 : counts.unread), enabled: global.enabled }
    },
    'notifications/next': (p = {}) => {
      const keep = []
      const plans = []
      for (const plan of pending.splice(0)) {
        const active = context.foreground && sameActiveTarget(plan.target, context.active_target)
        if (active) { keep.push(plan); continue }
        if (global.enabled && settings.get(plan.account)?.enabled && settings.get(plan.account).categories[plan.category].enabled) {
          plan.in_app = context.foreground
          plans.push(plan)
          history.set(plan.system_id, plan)
        }
      }
      pending.push(...keep)
      return { plans: clone(plans), remove: removed.splice(0), history: p.restore ? clone([...history.values()]) : [], next_due: null }
    },
    'notifications/result': (p) => { const plan = history.get(p.system_id); if (plan?.delivery_id === p.delivery_id) plan.result = p.result; return null },
    'notifications/snooze': (p) => {
      const item = items.get(p.id)
      if (!item || !isActionable(item) || item.version !== p.version || (item.deadline && p.until >= item.deadline)) throw { code: 'INVALID_INPUT', message: 'Reminder deadline' }
      item.snoozed_until = p.until
      changed('notifications/changed')
      return null
    }
  }
  return {
    methods, items, settings, row, enqueue, ref,
    get context() { return context },
    recovery(warning) {
      if (!warning) return
      if (!warning.pending) {
        for (const item of items.values()) if (item.target.kind === 'recovery' && item.open) {
          item.open = false; removed.push(hash(`group:${item.id}`))
        }
        recoveryDigest = null
        changed('notifications/changed')
      } else if (recoveryDigest !== warning.digest) {
        recoveryDigest = warning.digest
        enqueue(row({ kind: 'recovery', id: warning.digest }))
      }
    }
  }
}
