import assert from 'node:assert/strict'
import { test } from 'node:test'
import { mergeChannelFiles } from '../src/renderer/views/channels/attachments.ts'

test('an explicit selection pins one version per file and refuses versionless results', () => {
  const old = [{ id: 'a@1', name: 'first' }]
  const next = { id: 'a', current: '2', name: 'second' }
  assert.deepEqual(mergeChannelFiles(old, [next, next]), [{ id: 'a@2', name: 'second' }])
  assert.equal(mergeChannelFiles(old, [{ id: 'b', name: 'missing' }]), null)
  assert.deepEqual(old, [{ id: 'a@1', name: 'first' }])
})
