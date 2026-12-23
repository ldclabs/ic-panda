import assert from 'node:assert/strict'
import { test } from 'node:test'
import { passwordShort } from '../src/renderer/password.ts'

test('a new password needs twelve characters as a person counts them', () => {
  for (const value of ['', '12345678901', '👨‍👩‍👧‍👦1234567890', 'e\u0301'.repeat(11)]) assert.ok(passwordShort(value), value)
  for (const value of ['123456789012', ' 1234567890 ', '临时备份口令二零二六年春', '👨‍👩‍👧‍👦12345678901', 'e\u0301'.repeat(12)]) assert.ok(!passwordShort(value), value)
})
