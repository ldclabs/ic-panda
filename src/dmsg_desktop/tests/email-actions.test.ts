import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  canArchive,
  canAutoMarkRead,
  canCategorize,
  canGuardFeedback,
  canMarkRead,
  canStar,
  canTrash,
  categorySenderKey,
  displayedEmailRows,
  effectiveCategoryOf,
  hasGuardPhishing,
  hasSecurityWarning,
  isSelectable,
  isSuspectedSpam,
  nextSelectionAfterRemoval,
  selectionRange,
  shouldShowCategoryBar,
  summarizeSelection,
  undoFolderFor,
  type EmailRowLike
} from '../src/renderer/views/email/actions.ts'

const regularInbox: EmailRowLike = {
  email_id: '11'.repeat(32),
  folder: 'inbox',
  source: 'dmsg_internal',
  read: false,
  starred: false
}
const regularRead: EmailRowLike = {
  email_id: '22'.repeat(32),
  folder: 'inbox',
  source: 'smtp_inbound',
  read: true,
  starred: true
}
const legacyReceived: EmailRowLike = {
  email_id: `legacy:${'aa'.repeat(32)}`,
  folder: 'inbox',
  source: 'legacy_letter',
  read: false,
  starred: false
}
const legacySent: EmailRowLike = {
  email_id: `legacy-sent:${'bb'.repeat(32)}`,
  folder: 'sent',
  source: 'legacy_letter',
  read: true,
  starred: false
}
const screenerItem: EmailRowLike = {
  email_id: '33'.repeat(32),
  folder: 'screener',
  source: 'smtp_inbound',
  read: false,
  starred: false
}
const archivedLegacy: EmailRowLike = {
  ...legacyReceived,
  folder: 'archive',
  read: true
}

test('email capabilities differentiate regular, legacy received, legacy sent, and screener items', () => {
  assert.equal(canMarkRead(regularInbox), true)
  assert.equal(canAutoMarkRead(regularInbox), true)
  assert.equal(canArchive(regularInbox), true)
  assert.equal(canTrash(regularInbox), true)
  assert.equal(canStar(regularInbox), true)

  assert.equal(canMarkRead(legacyReceived), true)
  assert.equal(canAutoMarkRead(legacyReceived), true)
  assert.equal(canArchive(legacyReceived), true)
  assert.equal(canTrash(legacyReceived), false)
  assert.equal(canStar(legacyReceived), false)
  assert.equal(isSelectable(legacyReceived), true)

  assert.equal(canMarkRead(legacySent), false)
  assert.equal(canArchive(legacySent), false)
  assert.equal(canTrash(legacySent), false)
  assert.equal(canStar(legacySent), false)
  assert.equal(isSelectable(legacySent), false)

  assert.equal(canMarkRead(screenerItem), false)
  assert.equal(canArchive(screenerItem), false)
  assert.equal(canTrash(screenerItem), false)
  assert.equal(isSelectable(screenerItem), true)
})

test('summarizeSelection handles mixed regular and legacy selections accurately', () => {
  const rows = [regularInbox, regularRead, legacyReceived]
  const legacyOnly = summarizeSelection(rows, new Set([legacyReceived.email_id]))
  assert.equal(legacyOnly.count, 1)
  assert.equal(legacyOnly.canRead, true)
  assert.equal(legacyOnly.preferMarkRead, true)
  assert.equal(legacyOnly.canArchive, true)
  assert.equal(legacyOnly.canTrash, false)
  assert.equal(legacyOnly.canStar, false)

  const mixed = summarizeSelection(rows, new Set([regularRead.email_id, legacyReceived.email_id]))
  assert.equal(mixed.count, 2)
  assert.equal(mixed.preferMarkRead, true)
  assert.equal(mixed.canArchive, true)
  assert.equal(mixed.canTrash, true)
  assert.equal(mixed.canStar, true)
  assert.equal(mixed.preferStar, false)

  const archived = summarizeSelection([archivedLegacy], new Set([archivedLegacy.email_id]))
  assert.equal(archived.canRestore, true)
  assert.equal(archived.canArchive, false)
  assert.equal(archived.preferMarkRead, false)
  assert.equal(archived.canUnread, true)
})

test('selectionRange skips non-selectable legacy-sent rows and preserves list order', () => {
  const rows = [regularInbox, legacySent, regularRead, legacyReceived]
  assert.deepEqual(selectionRange(rows, legacyReceived.email_id, regularInbox.email_id), [
    regularInbox.email_id,
    regularRead.email_id,
    legacyReceived.email_id
  ])
})

test('nextSelectionAfterRemoval moves to the next surviving row or previous when at the end', () => {
  const rows = [regularInbox, regularRead, legacyReceived]
  assert.equal(
    nextSelectionAfterRemoval(rows, new Set([regularInbox.email_id]), regularInbox.email_id),
    regularRead.email_id
  )
  assert.equal(
    nextSelectionAfterRemoval(rows, new Set([legacyReceived.email_id]), legacyReceived.email_id),
    regularRead.email_id
  )
  assert.equal(
    nextSelectionAfterRemoval(rows, new Set(rows.map((r) => r.email_id)), regularRead.email_id),
    null
  )
  assert.equal(undoFolderFor('sent'), 'inbox')
  assert.equal(undoFolderFor('archive'), 'archive')
  assert.equal(undoFolderFor('screener'), null)
})

test('mail guard helpers honor user not_spam override and fold suspected spam cleanly', () => {
  const phishRow: EmailRowLike = {
    ...regularRead,
    email_id: '44'.repeat(32),
    mail_guard: {
      phishing: {
        level: 'high',
        score: 95,
        reasons: [{ code: 'link_text_mismatch', params: ['partner.org', '198.51.100.7'] }]
      },
      spam: { flagged: false, probability_bps: 0 }
    }
  }
  const overriddenRow: EmailRowLike = {
    ...phishRow,
    email_id: '55'.repeat(32),
    mail_guard: {
      ...phishRow.mail_guard,
      spam: { flagged: true, probability_bps: 9600 },
      user_verdict: 'not_spam'
    }
  }
  const spamRow: EmailRowLike = {
    ...screenerItem,
    email_id: '66'.repeat(32),
    mail_guard: {
      phishing: { level: 'none', score: 0, reasons: [] },
      spam: { flagged: true, probability_bps: 9400 }
    }
  }
  const sentRow: EmailRowLike = {
    ...regularRead,
    email_id: `sent:${'77'.repeat(32)}`,
    folder: 'sent',
    source: 'sent'
  }

  assert.equal(hasGuardPhishing(phishRow), true)
  assert.equal(hasSecurityWarning(phishRow), true)
  assert.equal(hasGuardPhishing(overriddenRow), false)
  assert.equal(hasSecurityWarning(overriddenRow), false)
  assert.equal(isSuspectedSpam(overriddenRow), false)
  assert.equal(isSuspectedSpam(spamRow), true)

  assert.equal(canGuardFeedback(regularRead), true)
  assert.equal(canGuardFeedback(screenerItem), true)
  assert.equal(canGuardFeedback(legacyReceived), false)
  assert.equal(canGuardFeedback(sentRow), false)
})

test('suspected spam folds below ordinary mail and its rows stay put while the group is open', () => {
  const guard = { phishing: { level: 'none' as const }, spam: { flagged: true } }
  const spam = (n: number): EmailRowLike => ({ ...regularInbox, email_id: `${n}`.repeat(64), mail_guard: guard })
  const [s1, s2, s3] = [spam(6), spam(7), spam(8)]
  const none = new Set<string>()
  const ids = (rows: readonly EmailRowLike[]) => rows.map((row) => row.email_id)
  const shown = (
    rows: readonly EmailRowLike[],
    expanded: boolean,
    selected: string | null = null,
    chosen: ReadonlySet<string> = none
  ) => displayedEmailRows(rows, true, expanded, selected, chosen)
  const mixed = [s1, regularInbox, s2, regularRead]

  // Collapsed spam is out of sight, and so out of reach of `Select all`.
  const collapsed = shown(mixed, false)
  assert.deepEqual(ids(collapsed.primary), ids([regularInbox, regularRead]))
  assert.deepEqual(ids(collapsed.folded), ids([s1, s2]))
  assert.deepEqual(ids(collapsed.displayed), ids([regularInbox, regularRead]))

  // The open message and the chosen rows stay in view.
  assert.deepEqual(ids(shown(mixed, false, s2.email_id).displayed), ids([regularInbox, s2, regularRead]))
  assert.deepEqual(
    ids(shown(mixed, false, null, new Set([s1.email_id])).displayed),
    ids([s1, regularInbox, regularRead])
  )

  // An open group shows all rows, and opening or choosing one leaves the order alone.
  const open = shown(mixed, true)
  assert.deepEqual(ids(open.displayed), ids([regularInbox, regularRead, s1, s2]))
  assert.deepEqual(shown(mixed, true, s2.email_id, new Set([s1.email_id])), open)

  // A folder of nothing but suspected spam is never collapsed.
  const only = shown([s1, s2, s3], false)
  assert.deepEqual(ids(only.primary), [])
  assert.deepEqual(ids(only.displayed), ids([s1, s2, s3]))
  assert.deepEqual(shown([s1, s2, s3], false, s2.email_id, new Set([s3.email_id])), only)

  assert.deepEqual(ids(displayedEmailRows(mixed, false, false, null, none).displayed), ids(mixed))

  // Filing a message opens the next one in view, not a folded one.
  const inbox = [regularInbox, s1, regularRead]
  assert.equal(
    nextSelectionAfterRemoval(
      shown(inbox, false, regularInbox.email_id).displayed,
      new Set([regularInbox.email_id]),
      regularInbox.email_id
    ),
    regularRead.email_id
  )
})

test('email category helpers gate visibility, resolve sender keys, and respect progressive disclosure', () => {
  assert.equal(canCategorize(regularInbox), true)
  assert.equal(canCategorize(regularRead), true)
  assert.equal(canCategorize(legacyReceived), false)
  assert.equal(canCategorize(legacySent), false)
  assert.equal(canCategorize(screenerItem), false)

  assert.equal(
    effectiveCategoryOf({ ...regularRead, effective_category: 'updates' }),
    'updates'
  )
  assert.equal(
    effectiveCategoryOf({ ...regularRead, mail_guard: { category: { category: 'purchases', confidence_bps: 8100 } } }),
    'purchases'
  )
  assert.equal(effectiveCategoryOf(regularInbox), 'primary')

  assert.equal(
    categorySenderKey({ source: 'smtp_inbound', from: 'Billing <Billing@Vendor.Example>' }),
    'billing@vendor.example'
  )
  assert.equal(
    categorySenderKey({ source: 'dmsg_internal', sender_account: 'dbejn3uu97gecq800000' }),
    'account:dbejn3uu97gecq800000'
  )

  assert.equal(
    shouldShowCategoryBar({ categories_enabled: true, inbox_categories: { primary: { total: 5, unread: 1 } } }),
    false
  )
  assert.equal(
    shouldShowCategoryBar({
      categories_enabled: true,
      inbox_categories: { primary: { total: 5, unread: 1 }, updates: { total: 1, unread: 1 } }
    }),
    true
  )
  assert.equal(
    shouldShowCategoryBar({
      categories_enabled: false,
      inbox_categories: { primary: { total: 5, unread: 1 }, updates: { total: 3, unread: 2 } }
    }),
    false
  )
  assert.equal(
    shouldShowCategoryBar({ categories_enabled: true, category_rules_count: 1, inbox_categories: {} }),
    true
  )
})
