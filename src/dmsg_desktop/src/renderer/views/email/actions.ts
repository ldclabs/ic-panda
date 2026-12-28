export type EmailFolder = 'inbox' | 'screener' | 'sent' | 'archive' | 'trash'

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
  user_verdict?: 'spam' | 'not_spam' | null
}

export interface EmailRowLike {
  email_id: string
  folder: string
  source?: string
  read: boolean
  starred: boolean
  spoof_warnings?: unknown[]
  mail_guard?: MailGuardVerdict | null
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

export function partitionSuspectedSpam<T extends Pick<EmailRowLike, 'email_id' | 'mail_guard'>>(
  rows: readonly T[],
  foldEnabled: boolean,
  selectedId: string | null,
  chosen: ReadonlySet<string>
): { primary: T[]; folded: T[] } {
  if (!foldEnabled) return { primary: [...rows], folded: [] }
  const primary: T[] = []
  const folded: T[] = []
  for (const row of rows) {
    if (isSuspectedSpam(row) && row.email_id !== selectedId && !chosen.has(row.email_id)) {
      folded.push(row)
    } else {
      primary.push(row)
    }
  }
  return { primary, folded }
}

export function displayedEmailRows<T extends Pick<EmailRowLike, 'email_id' | 'mail_guard'>>(
  rows: readonly T[],
  foldEnabled: boolean,
  spamExpanded: boolean,
  selectedId: string | null,
  chosen: ReadonlySet<string>
): { primary: T[]; folded: T[]; spamOpen: boolean; displayed: T[] } {
  const { primary, folded } = partitionSuspectedSpam(rows, foldEnabled, selectedId, chosen)
  const spamOpen = spamExpanded || primary.length === 0
  const displayed = foldEnabled ? [...primary, ...(spamOpen ? folded : [])] : [...rows]
  return { primary, folded, spamOpen, displayed }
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
