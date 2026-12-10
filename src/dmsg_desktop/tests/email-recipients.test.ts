import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  appendMailRecipient,
  dmsgMailRecipient,
  isAccountId,
  isValidMailRecipient,
  preferredMailRecipient,
  preferredMailRecipients,
  replyAllCcRecipients,
  splitMailRecipients,
  visibleDmsgHandle
} from '../src/renderer/views/email/recipients.ts'

test('dmsg contact recipients prefer display_handle casing, then pinned @handle, then account ID', () => {
  assert.equal(visibleDmsgHandle('icpandadao', 'ICPandaDAO'), 'ICPandaDAO')
  assert.equal(visibleDmsgHandle('icpandadao', 'OtherDAO'), 'icpandadao')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', 'icpandadao', 'ICPandaDAO'), '@ICPandaDAO')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', 'icpandadao', 'OtherDAO'), '@icpandadao')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', 'icpandadao'), '@icpandadao')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', ' @icpandadao '), '@icpandadao')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', ' @ '), 'dbckt3mu97gecq800000')
  assert.equal(dmsgMailRecipient('dbckt3mu97gecq800000', null), 'dbckt3mu97gecq800000')
  assert.equal(isAccountId('dbckt3mu97gecq800000'), true)
  assert.equal(isAccountId('@ICPandaDAO'), false)
  assert.deepEqual(splitMailRecipients(' @ada ; bob@example.com,\ncarol@example.com '), [
    '@ada',
    'bob@example.com',
    'carol@example.com'
  ])
})

test('appendMailRecipient deduplicates case-insensitively and upgrades account ID to @handle', () => {
  assert.equal(appendMailRecipient('', '@ICPandaDAO', 'dbckt3mu97gecq800000'), '@ICPandaDAO')
  assert.equal(
    appendMailRecipient('dbckt3mu97gecq800000, bob@example.com', '@ICPandaDAO', 'dbckt3mu97gecq800000'),
    '@ICPandaDAO, bob@example.com'
  )
  assert.equal(
    appendMailRecipient('@icpandadao, dbckt3mu97gecq800000', '@ICPandaDAO', 'dbckt3mu97gecq800000'),
    '@ICPandaDAO'
  )
  assert.equal(
    appendMailRecipient('dbckt3mu97gecq800000', 'dbckt3mu97gecq800000', 'dbckt3mu97gecq800000'),
    'dbckt3mu97gecq800000'
  )
  assert.equal(
    appendMailRecipient('@ICPandaDAO', 'work@example.com'),
    '@ICPandaDAO, work@example.com'
  )
  assert.equal(
    appendMailRecipient('personal@example.com', 'work@example.com'),
    'personal@example.com, work@example.com'
  )
})

test('reader and reply helpers map account IDs to contact @handles and deduplicate reply-all Cc', () => {
  const handles = {
    dbckt3mu97gecq800000: '@ICPandaDAO',
    '040g2081040g2001040g': '@Alice'
  }
  assert.equal(preferredMailRecipient('DBCKT3MU97GECQ800000', handles), '@ICPandaDAO')
  assert.equal(preferredMailRecipient('bob@example.com', handles), 'bob@example.com')
  assert.equal(
    preferredMailRecipients('DBCKT3MU97GECQ800000, bob@example.com', handles),
    '@ICPandaDAO, bob@example.com'
  )
  assert.deepEqual(
    replyAllCcRecipients(
      ['@icpandadao', 'dbckt3mu97gecq800000', '040g2081040g2001040g', '@alice', 'bob@example.com', 'me@dmsg.net'],
      'me@dmsg.net',
      'dbckt3mu97gecq800000',
      handles
    ),
    ['@Alice', 'bob@example.com']
  )
})

test('isValidMailRecipient accepts valid email addresses, @handles, and account IDs only', () => {
  for (const valid of [
    '@ICPandaDAO',
    '@studio_1',
    'dbckt3mu97gecq800000',
    '040G2081040G2001040G',
    'ada@dmsg.net',
    'ada+work@dmsg.net',
    'dbckt3mu97gecq800000@dmsg.net',
    'studio-7c+work@dmsg.net',
    'bob+team@example.com'
  ]) {
    assert.equal(isValidMailRecipient(valid), true, valid)
  }
  for (const invalid of [
    '',
    'alice',
    'hello world',
    '@',
    '@_bad',
    '@bad-handle',
    '@12345678901234567890',
    'bad!@dmsg.net',
    'not@@example.com',
    'ada@localhost',
    'a@-bad.example'
  ]) {
    assert.equal(isValidMailRecipient(invalid), false, invalid)
  }
})
