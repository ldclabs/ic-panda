import assert from 'node:assert/strict'
import { test } from 'node:test'
import { single, singleMode } from '../src/shared/single.ts'

test('calls while a run is under way ask for one more run, however many there are', async () => {
  const started: number[] = []
  let release: () => void = () => {}
  const run = single(async () => {
    started.push(started.length)
    if (started.length === 1) await new Promise<void>((resolve) => (release = resolve))
  })
  const first = run()
  const second = run()
  const third = run()
  assert.equal(started.length, 1)
  release()
  await Promise.all([first, second, third])
  assert.equal(started.length, 2)
  await run()
  assert.equal(started.length, 3)
})

test('a failed run rejects its own callers without swallowing the error or blocking a queued run', async () => {
  let runs = 0
  let rejectFirst!: (error: Error) => void
  const run = single(async () => {
    if (++runs === 1) await new Promise<void>((_, reject) => { rejectFirst = reject })
  })
  const first = run()
  const queued = run()
  const queuedAgain = run()
  rejectFirst(new Error('down'))
  await assert.rejects(first, /down/)
  await Promise.all([queued, queuedAgain])
  assert.equal(runs, 2)
})

test('singleMode upgrades queued reads to the highest freshness priority and keeps explicit failures observable', async () => {
  const modes: string[] = []
  let settleFirst!: (error?: Error) => void
  const read = singleMode(async (mode: 'local' | 'swr' | 'fresh') => {
    modes.push(mode)
    if (modes.length === 1) {
      await new Promise<void>((resolve, reject) => {
        settleFirst = (error) => (error ? reject(error) : resolve())
      })
    }
  })
  const first = read('fresh')
  const event1 = read('local')
  const explicit = read('fresh')
  const event2 = read('swr')
  settleFirst(new Error('offline'))
  await assert.rejects(first, /offline/)
  await Promise.all([event1, explicit, event2])
  assert.deepEqual(modes, ['fresh', 'fresh'])
})

test('a synchronous error releases the shared refresh', async () => {
  let attempts = 0
  const read = single(() => {
    if (++attempts === 1) throw new Error('invalid input')
    return Promise.resolve()
  })
  await assert.rejects(read(), /invalid input/)
  await read()
  assert.equal(attempts, 2)
})
