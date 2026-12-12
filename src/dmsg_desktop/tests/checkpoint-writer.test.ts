import assert from 'node:assert/strict'
import { test } from 'node:test'
import { CheckpointWriter } from '../src/renderer/checkpoint-writer.ts'

test('a typing burst is coalesced and continuous typing cannot postpone a write past two seconds', async t => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] })
  let writes = 0
  const writer = new CheckpointWriter(async () => { writes++ })
  for (let i = 0; i < 10; i++) {
    writer.schedule()
    assert.equal(writes, 0)
    t.mock.timers.tick(200)
  }
  assert.equal(writes, 1)
  await writer.flush()
  writer.schedule()
  t.mock.timers.tick(299)
  assert.equal(writes, 1)
  t.mock.timers.tick(1)
  assert.equal(writes, 2)
  await writer.flush()
})

test('a flush waits for the first revision and writes only the newest edit', async () => {
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  let revision = 1
  const writes: number[] = []
  const writer = new CheckpointWriter(async () => { writes.push(revision); await gate })
  writer.schedule()
  const first = writer.flush()
  for (revision = 2; revision < 9; revision++) writer.schedule()
  const second = writer.flush()
  assert.deepEqual(writes, [1])
  release()
  await Promise.all([first, second])
  assert.deepEqual(writes, [1, 9])
})

test('failure is retryable, while discard joins an in-flight write and stops later saves', async () => {
  let attempts = 0
  const writer = new CheckpointWriter(async () => { if (++attempts === 1) throw Error('offline') })
  writer.schedule()
  await assert.rejects(writer.flush())
  await writer.flush()
  assert.equal(attempts, 2)
  writer.schedule()
  writer.background()
  writer.schedule()
  await writer.cancel()
  await writer.flush()
  assert.equal(attempts, 3)
})
