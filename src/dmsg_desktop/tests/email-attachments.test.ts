import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  classifyComposeAttachments,
  EMAIL_CLOUD_MAX_BYTES,
  formatAttachmentBytes,
  type ComposeAttachmentItem
} from '../src/renderer/views/email/attachments.ts'

const MIB = 1024 * 1024
const item = (name: string, size: number): ComposeAttachmentItem => ({
  file: `f-${name}`,
  version: 'v1',
  name,
  size,
  mime: 'application/octet-stream'
})

test('attachments up to 25 MiB stay native while 25–100 MiB and overflows auto-convert to cloud links', () => {
  const inline = classifyComposeAttachments([item('small.pdf', 5 * MIB)], 512, false)
  assert.deepEqual(inline.modes, ['native'])
  assert.equal(inline.cloudCount, 0)
  assert.equal(inline.oversized.length, 0)

  const large = classifyComposeAttachments([item('deck.bin', 26 * MIB), item('archive.zip', 100 * MIB)], 512, false)
  assert.deepEqual(large.modes, ['cloud', 'cloud'])
  assert.equal(large.cloudCount, 2)
  assert.equal(large.oversized.length, 0)

  const mixed = classifyComposeAttachments([item('a.bin', 15 * MIB), item('b.bin', 10 * MIB)], 512, false)
  assert.deepEqual(mixed.modes, ['native', 'cloud'])
  assert.equal(mixed.cloudCount, 1)

  const external = classifyComposeAttachments([item('tiny.txt', 2048), item('doc.pdf', 512 * 1024)], 512, true)
  assert.deepEqual(external.modes, ['native', 'cloud'])
  assert.equal(external.cloudCount, 1)

  assert.deepEqual(classifyComposeAttachments([item('scan.pdf', 96 * 1024)], 512, true).modes, ['cloud'])
  assert.deepEqual(classifyComposeAttachments([item('scan.pdf', 80 * 1024)], 512, true).modes, ['native'])

  const tooBig = classifyComposeAttachments([item('huge.iso', EMAIL_CLOUD_MAX_BYTES + 1)], 512, false)
  assert.equal(tooBig.oversized.length, 1)
  assert.equal(formatAttachmentBytes(26 * MIB), '26.0 MiB')
})
