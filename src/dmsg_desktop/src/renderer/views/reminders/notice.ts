import type { Glyph } from '../../components/glyphs'
import { t, type Label } from '../../i18n/index.svelte'
import { call } from '../../rpc'
import { titleOf } from '../../approval'
import type { NoticeItem, NoticeTarget } from '../../../shared/notifications'

/** What waits for the person. Unread messages stay with their conversations. */
const icons: Partial<Record<NoticeTarget['kind'], Glyph>> = {
  recovery: 'security', approval: 'approvals', wallet: 'coins', task: 'sync', service: 'bell', plan: 'plan'
}
export const noticeIcon = (item: NoticeItem): Glyph => icons[item.target.kind] ?? 'bell'

/** Requests by ID: the notifications themselves carry no content. */
export type NoticeNames = Map<string, any>
export const noNames = (): NoticeNames => new Map()

/** Read locally when the list opens; a locked device just shows the plain titles. */
export async function noticeNames(): Promise<NoticeNames> {
  const approvals = await call<any[]>('approval/list').catch(() => null)
  return new Map((approvals ?? []).map((a) => [a.id, a]))
}

/** What the reminder is about, by name once the names are known. */
export function noticeTitle(item: NoticeItem, names: NoticeNames): string {
  const { kind, id } = item.target
  switch (kind) {
    case 'recovery': return t('pendingRecovery')
    case 'approval': {
      const request = names.get(id)
      if (!request) return t('approvals')
      const title = titleOf(request)
      return title.detail ? `${t(title.label)} · ${title.detail}` : t(title.label)
    }
    case 'wallet': return `${t('twNav')} · ${t('approvals')}`
    case 'task': return id.startsWith('conflicts:') ? t('conflict') : t('syncFailed')
    case 'service': return id.startsWith('network:') ? t('reminderSyncTitle') : t('reminderConnectionTitle')
    case 'plan': return t('membership')
    default: return t('noticeTitle')
  }
}

/** What went wrong, where the title alone does not say it. */
export function noticeDetail(item: NoticeItem): string {
  if (item.target.kind === 'service') return item.target.id.startsWith('network:') ? t('networkUnavailable') : t('reminderConnectionHint')
  if (item.target.kind === 'task' && item.target.id.startsWith('conflicts:')) return t('conflictItem')
  return ''
}

/** What the deadline does: a recovery takes effect, a membership ends, a request closes. */
export const deadlineLabel = (item: NoticeItem): Label =>
  item.target.kind === 'recovery' ? 'executeAfter' : item.target.kind === 'plan' ? 'validUntil' : 'deadline'
