import assert from 'node:assert/strict'
import { test } from 'node:test'
import { breakdownRows, storageRoom, type CloudBreakdown } from '../src/renderer/views/cloud-storage.ts'

const zero = () => ({ reserved: 0, committed: 0, items: 0 })

test('storageRoom computes used, available, percent and threshold tones', () => {
  assert.deepEqual(storageRoom({ reserved: 0, committed: 5 * 1048576, storage_limit: 256 * 1048576, status: 'within_limit' }), {
    used: 5 * 1048576,
    limit: 256 * 1048576,
    available: 251 * 1048576,
    percent: 2,
    tone: 'forest'
  })
  assert.equal(storageRoom({ reserved: 0, committed: 85, storage_limit: 100, status: 'within_limit' }).tone, 'warn')
  // The relay also reports over_limit for excess active channels.
  assert.equal(storageRoom({ committed: 1, storage_limit: 100, status: 'over_limit' }).tone, 'forest')
  const almostFull = storageRoom({ committed: 999, storage_limit: 1000 })
  assert.equal(almostFull.percent, 99)
  assert.equal(almostFull.tone, 'warn')
  assert.equal(storageRoom({ committed: 1000, storage_limit: 1000 }).tone, 'danger')
  assert.deepEqual(storageRoom({ reserved: 10, committed: 120, storage_limit: 100, status: 'over_limit' }), {
    used: 130,
    limit: 100,
    available: 0,
    percent: 100,
    tone: 'danger'
  })
  // A previous plan's limit may still be present when the current one is unknown.
  assert.deepEqual(storageRoom({ reserved: 0, committed: 50, storage_limit: 100, status: 'unknown' }), {
    used: 50,
    limit: null,
    available: null,
    percent: 0,
    tone: 'forest'
  })
})

test('breakdownRows sorts by bytes descending and conditionally includes pending cleanup and other', () => {
  const sample: CloudBreakdown = {
    reserved: 100,
    committed: 5_000,
    storage_limit: 10_000,
    available: 4_900,
    status: 'within_limit',
    backups: zero(),
    links: { reserved: 100, committed: 3_000, items: 3 },
    vault: { reserved: 0, committed: 400, items: 2 },
    email: { reserved: 0, committed: 1_200, items: 2 },
    channels: zero(),
    file_requests: zero(),
    pending_release: { reserved: 0, committed: 400, items: 1 },
    other: zero(),
    cleanup_errors: 0,
    reconciled: true
  }
  const rows = breakdownRows(sample)
  assert.deepEqual(
    rows.map((r) => [r.key, r.bytes]),
    [
      ['links', 3_100],
      ['email', 1_200],
      ['vault', 400],
      ['pending_release', 400],
      ['backups', 0],
      ['channels', 0],
      ['file_requests', 0]
    ]
  )
  assert.equal(rows.some((r) => r.key === 'other'), false)
  assert.equal(rows[0].route, '/files/links')
  assert.equal(rows.find((r) => r.key === 'pending_release')?.route, undefined)
  assert.equal(Math.round(rows[0].sharePercent), 61)
  const tiny = breakdownRows({ ...sample, vault: { reserved: 0, committed: 1, items: 1 } })
  assert.ok(tiny.find(r => r.key === 'vault')!.sharePercent < 1)
})
