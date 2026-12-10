import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  canArchive,
  canAutoMarkRead,
  canMarkRead,
  canStar,
  canTrash,
  isSelectable,
  nextSelectionAfterRemoval,
  selectionRange,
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
