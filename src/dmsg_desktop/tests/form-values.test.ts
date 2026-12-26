import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  idChunks,
  localMinute,
  passwordShort,
  progressValue,
  textInputTypes,
  validDateText
} from '../src/renderer/components/form-values.ts'
import { sliceRange, toggleChoice } from '../src/shared/selection.ts'

test('calendar values reject rollover, malformed input and invalid month ranges', () => {
  for (const value of ['2024-02-29', '2026-10-26', '1900-01-01'])
    assert.equal(validDateText(value, 'date'), true)
  for (const value of [
    '',
    '2026-02-29',
    '2026-04-31',
    '2026-13-01',
    '2026-00-01',
    '0000-01-01',
    '26-01-01',
    '2026-1-1'
  ])
    assert.equal(validDateText(value, 'date'), false)
  assert.equal(validDateText('2026-10', 'month'), true)
  assert.equal(validDateText('2026-13', 'month'), false)
  assert.equal(validDateText('2026-10-01', 'month'), false)
})

test('local date-time round trips preserve minutes and reject impossible hours', () => {
  const date = new Date(2026, 9, 26, 15, 32)
  assert.equal(localMinute(date.getTime()), '2026-10-26T15:32')
  assert.equal(new Date(localMinute(date.getTime())).getTime(), date.getTime())
  assert.equal(validDateText('2026-10-26T15:32', 'datetime'), true)
  assert.equal(validDateText('2026-10-26T24:00', 'datetime'), false)
  assert.equal(validDateText('2026-10-26T15:60', 'datetime'), false)
})

test('progress bounds overshoot and does not claim zero completion for an unknown total', () => {
  assert.deepEqual(progressValue(2, 4), { value: 2, max: 4, percent: 50 })
  assert.deepEqual(progressValue(5, 4), { value: 4, max: 4, percent: 100 })
  assert.equal(progressValue(null, 4).value, null)
  assert.equal(progressValue(2, 0).value, null)
  assert.equal(progressValue(NaN, 4).value, null)
  assert.equal(progressValue(-1, 4).value, 0)
  assert.deepEqual(textInputTypes, ['text', 'search', 'url', 'email', 'tel'])
})

test('a long ID reads in groups of four and short IDs or principals stay whole', () => {
  const id = 'ab'.repeat(32)
  const parts = idChunks(id)
  assert.equal(parts.length, 16)
  assert.ok(parts.every((part) => part.length === 4))
  assert.equal(parts.join(''), id)
  assert.deepEqual(idChunks('0123456789abcdefgh'), ['0123', '4567', '89ab', 'cdef', 'gh'])
  assert.deepEqual(idChunks('ab12cd34'), ['ab12cd34'])
  assert.deepEqual(idChunks('rdmx6-jaaaa-aaaaa-aaadq-cai'), ['rdmx6-jaaaa-aaaaa-aaadq-cai'])
})

test('a new password needs twelve characters as a person counts them', () => {
  for (const value of ['', '12345678901', '👨‍👩‍👧‍👦1234567890', 'e\u0301'.repeat(11)]) assert.ok(passwordShort(value), value)
  for (const value of ['123456789012', ' 1234567890 ', '临时备份口令二零二六年春', '👨‍👩‍👧‍👦12345678901', 'e\u0301'.repeat(12)]) assert.ok(!passwordShort(value), value)
})

test('sliceRange and toggleChoice handle multi-selection order and limits cleanly', () => {
  assert.deepEqual(sliceRange(['a', 'b', 'c', 'd'], 'd', 'b'), ['b', 'c', 'd'])
  assert.deepEqual(sliceRange(['a', 'b', 'c', 'd'], 'missing', 'c'), ['c'])
  assert.deepEqual([...toggleChoice(new Set(), 'b', new Set(['a', 'b']), 'a')], ['a', 'b'])
  assert.deepEqual([...toggleChoice(new Set(['a', 'b']), 'a')], ['b'])
})
