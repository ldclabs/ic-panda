export type EmailFolder = 'inbox' | 'screener' | 'sent' | 'archive' | 'trash'
export type EmailCategory = 'primary' | 'updates' | 'purchases' | 'promotions' | 'social' | 'forums'
export type EmailCategoryFilter = 'all' | EmailCategory
export type EmailCategorySource = 'model' | 'sender_rule' | 'manual'

export const EMAIL_CATEGORY_ORDER: readonly EmailCategory[] = [
  'primary',
  'updates',
  'purchases',
  'promotions',
  'social',
  'forums'
]

export const OPTIONAL_EMAIL_CATEGORIES: readonly EmailCategory[] = [
  'updates',
  'purchases',
  'promotions',
  'social',
  'forums'
]

export interface EmailCategoryCount {
  total: number
  unread: number
}

export interface EmailCategoryRule {
  sender: string
  category: EmailCategory
  updated_at: number
}

export interface EmailCategoryConfig {
  enabled: boolean
  enabled_categories: EmailCategory[]
  rules: EmailCategoryRule[]
}

export interface MailGuardReason {
  code: string
  params?: string[]
}

export interface MailGuardVerdict {
  v?: number
  engine_rev?: number
  body_evaluated?: boolean
  phishing?: {
    level?: 'none' | 'low' | 'medium' | 'high'
    score?: number
    reasons?: MailGuardReason[]
  }
  spam?: {
    level?: 'none' | 'low' | 'medium' | 'high'
    probability_bps?: number
    flagged?: boolean
    protected_known_or_transactional?: boolean
    reasons?: MailGuardReason[]
  }
  category?: {
    category?: EmailCategory
    confidence_bps?: number
  }
  user_verdict?: 'spam' | 'not_spam' | null
}

export interface EmailRowLike {
  email_id: string
  folder: string
  source?: string
  from?: string
  mail_from?: string | null
  sender_account?: string | null
  read: boolean
  starred: boolean
  spoof_warnings?: unknown[]
  mail_guard?: MailGuardVerdict | null
  effective_category?: EmailCategory
  raw_category?: EmailCategory
  category_source?: EmailCategorySource
}

export interface EmailBatchSkip {
  email_id: string
  reason: string
}

export interface EmailBatchFailure {
  email_id: string
  code: string
  message: string
}

export interface EmailBatchReport {
  requested: number
  succeeded: string[]
  skipped: EmailBatchSkip[]
  failed: EmailBatchFailure[]
}

export const MAX_EMAIL_BATCH = 200

export const isLegacyReceived = (item: Pick<EmailRowLike, 'email_id'>) => item.email_id.startsWith('legacy:')
export const isLegacySent = (item: Pick<EmailRowLike, 'email_id'>) => item.email_id.startsWith('legacy-sent:')
export const isLegacyAny = (item: Pick<EmailRowLike, 'email_id'>) => isLegacyReceived(item) || isLegacySent(item)
export const isScreener = (item: Pick<EmailRowLike, 'folder'>) => item.folder === 'screener'

export const canMarkRead = (item: Pick<EmailRowLike, 'email_id' | 'folder'>) =>
  !isScreener(item) && !isLegacySent(item)

export const canAutoMarkRead = (item: Pick<EmailRowLike, 'email_id' | 'folder' | 'read'>) =>
  !item.read && item.folder === 'inbox' && canMarkRead(item)

export const canArchive = (item: Pick<EmailRowLike, 'email_id' | 'folder'>) =>
  !isScreener(item) && !isLegacySent(item)

export const isRestoreFolder = (item: Pick<EmailRowLike, 'folder'>) =>
  item.folder === 'archive' || item.folder === 'trash'

export const canTrash = (item: Pick<EmailRowLike, 'email_id' | 'folder'>) =>
  !isScreener(item) && !isLegacyAny(item) && item.folder !== 'trash'

export const canStar = (item: Pick<EmailRowLike, 'email_id' | 'folder'>) =>
  !isScreener(item) && !isLegacyAny(item)

export const isSelectable = (item: Pick<EmailRowLike, 'email_id' | 'folder'>) =>
  isScreener(item) || canMarkRead(item) || canArchive(item) || canTrash(item)

export const isOutgoing = (item: Pick<EmailRowLike, 'folder' | 'source'>) =>
  item.folder === 'sent' || item.source === 'sent'

export const hasGuardPhishing = (item: Pick<EmailRowLike, 'mail_guard'> | null | undefined): boolean => {
  const guard = item?.mail_guard
  if (!guard || guard.user_verdict === 'not_spam') return false
  return guard.phishing?.level === 'high' || guard.phishing?.level === 'medium'
}

export const hasSecurityWarning = (
  item: Pick<EmailRowLike, 'spoof_warnings' | 'mail_guard'> | null | undefined
): boolean => Boolean((item?.spoof_warnings?.length ?? 0) > 0 || hasGuardPhishing(item))

export const isSuspectedSpam = (item: Pick<EmailRowLike, 'mail_guard'> | null | undefined): boolean => {
  const guard = item?.mail_guard
  if (!guard || guard.user_verdict === 'not_spam') return false
  return guard.user_verdict === 'spam' || guard.spam?.flagged === true
}

export const canGuardFeedback = (item: Pick<EmailRowLike, 'email_id' | 'folder' | 'source'>): boolean =>
  !isOutgoing(item) && !isLegacyAny(item)

export const canCategorize = (item: Pick<EmailRowLike, 'email_id' | 'folder' | 'source'>): boolean =>
  !isOutgoing(item) && !isLegacyAny(item) && !isScreener(item)

export const effectiveCategoryOf = (
  item: Pick<EmailRowLike, 'effective_category' | 'mail_guard'> | null | undefined
): EmailCategory => item?.effective_category ?? item?.mail_guard?.category?.category ?? 'primary'

export const rawCategoryOf = (
  item: Pick<EmailRowLike, 'raw_category' | 'effective_category' | 'mail_guard'> | null | undefined
): EmailCategory => item?.raw_category ?? item?.effective_category ?? item?.mail_guard?.category?.category ?? 'primary'

export function categorySenderKey(
  item: Pick<EmailRowLike, 'source' | 'sender_account' | 'from' | 'mail_from'> | null | undefined
): string | null {
  if (!item) return null
  if (item.source === 'dmsg_internal') {
    const acct = (item.sender_account ?? '').trim()
    return acct ? `account:${acct}` : null
  }
  for (const raw of [item.from, item.mail_from]) {
    const trimmed = (raw ?? '').trim()
    if (!trimmed) continue
    const bracket = trimmed.match(/<([^<>\s]+@[^<>\s]+)>/)
    if (bracket?.[1]) return bracket[1].trim().toLowerCase()
    if (/^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/.test(trimmed)) return trimmed.toLowerCase()
  }
  return null
}

export function shouldShowCategoryBar(counts: {
  categories_enabled?: boolean
  category_rules_count?: number
  inbox_categories?: Record<string, EmailCategoryCount>
}): boolean {
  if (counts.categories_enabled === false) return false
  if ((counts.category_rules_count ?? 0) > 0) return true
  const buckets = counts.inbox_categories
  if (!buckets) return false
  return OPTIONAL_EMAIL_CATEGORIES.some((cat) => (buckets[cat]?.total ?? 0) > 0)
}

/**
 * Rows in the order shown: ordinary mail first, then suspected spam in a group of its own. While that
 * group is collapsed, its selected and chosen rows stay in view among the others. Once it is open every
 * row keeps its place, so choosing one does not move it away from the pointer.
 */
export function displayedEmailRows<T extends Pick<EmailRowLike, 'email_id' | 'mail_guard'>>(
  rows: readonly T[],
  foldEnabled: boolean,
  spamExpanded: boolean,
  selectedId: string | null,
  chosen: ReadonlySet<string>
): { primary: T[]; folded: T[]; displayed: T[] } {
  const spamOpen = spamExpanded || rows.every((row) => isSuspectedSpam(row))
  const folds = (row: T) =>
    foldEnabled &&
    isSuspectedSpam(row) &&
    (spamOpen || (row.email_id !== selectedId && !chosen.has(row.email_id)))
  const primary = rows.filter((row) => !folds(row))
  const folded = rows.filter(folds)
  return { primary, folded, displayed: spamOpen ? [...primary, ...folded] : primary }
}

export function undoFolderFor(folder: EmailFolder): 'inbox' | 'archive' | 'trash' | null {
  switch (folder) {
    case 'inbox':
    case 'sent':
      return 'inbox'
    case 'archive':
      return 'archive'
    case 'trash':
      return 'trash'
    case 'screener':
      return null
  }
}

export interface SelectionSummary<T extends EmailRowLike = EmailRowLike> {
  items: T[]
  count: number
  canRead: boolean
  canUnread: boolean
  preferMarkRead: boolean
  canArchive: boolean
  canRestore: boolean
  canTrash: boolean
  canStar: boolean
  preferStar: boolean
  canCategorize: boolean
  canScreenerAllow: boolean
  canScreenerDelete: boolean
}

export function summarizeSelection<T extends EmailRowLike>(
  rows: readonly T[],
  chosen: ReadonlySet<string>
): SelectionSummary<T> {
  const items = rows.filter((row) => chosen.has(row.email_id))
  const readable = items.filter(canMarkRead)
  const archivable = items.filter(canArchive)
  const starable = items.filter(canStar)
  const screenerItems = items.filter(isScreener)
  const anyUnread = readable.some((row) => !row.read)
  const anyRead = readable.some((row) => row.read)
  const anyUnstarred = starable.some((row) => !row.starred)

  return {
    items,
    count: items.length,
    canRead: anyUnread,
    canUnread: anyRead,
    preferMarkRead: anyUnread,
    canArchive: archivable.some((row) => !isRestoreFolder(row)),
    canRestore: archivable.some(isRestoreFolder),
    canTrash: items.some(canTrash),
    canStar: starable.length > 0,
    preferStar: anyUnstarred,
    canCategorize: items.some(canCategorize),
    canScreenerAllow: screenerItems.length > 0,
    canScreenerDelete: screenerItems.length > 0
  }
}

export function selectionRange<T extends Pick<EmailRowLike, 'email_id' | 'folder'>>(
  rows: readonly T[],
  anchorId: string,
  targetId: string
): string[] {
  const from = rows.findIndex((row) => row.email_id === anchorId)
  const to = rows.findIndex((row) => row.email_id === targetId)
  if (from < 0 || to < 0) return []
  const [start, end] = from < to ? [from, to] : [to, from]
  return rows
    .slice(start, end + 1)
    .filter(isSelectable)
    .map((row) => row.email_id)
}

export function nextSelectionAfterRemoval<T extends Pick<EmailRowLike, 'email_id'>>(
  rows: readonly T[],
  removedIds: ReadonlySet<string>,
  currentId: string | null
): string | null {
  if (!currentId || !removedIds.has(currentId)) return currentId
  const index = rows.findIndex((row) => row.email_id === currentId)
  if (index < 0) return rows.find((row) => !removedIds.has(row.email_id))?.email_id ?? null
  for (let i = index + 1; i < rows.length; i++) {
    if (!removedIds.has(rows[i].email_id)) return rows[i].email_id
  }
  for (let i = index - 1; i >= 0; i--) {
    if (!removedIds.has(rows[i].email_id)) return rows[i].email_id
  }
  return null
}
