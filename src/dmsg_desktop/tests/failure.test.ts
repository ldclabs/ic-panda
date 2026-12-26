import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { failureLabel, failureTone, isFailure, rememberFailures, temporaryFailure } from '../src/renderer/failure.ts'
import en from '../src/renderer/i18n/messages/en.ts'
import zh from '../src/renderer/i18n/messages/zh.json' with { type: 'json' }

test('temporary transport errors and uncertain submissions have safe, actionable wording', () => {
  assert.equal(failureLabel('NETWORK_UNAVAILABLE'), 'networkUnavailable')
  assert.equal(failureLabel('EXECUTION_UNKNOWN'), 'operationUnknown')
  assert.equal(failureLabel('UNAVAILABLE'), 'serviceUnavailable')
  assert.equal(failureLabel('MEMBERSHIP_STALE'), 'membershipRefreshHint')
  assert.equal(failureLabel('INTEGRITY_FAILED'), undefined)
  for (const catalog of [en, zh]) {
    rememberFailures(catalog)
    assert.equal(failureTone(catalog.messages.networkUnavailable), 'warn')
    assert.equal(failureTone(catalog.messages.operationUnknown), 'warn')
    assert.equal(failureTone(catalog.messages.membershipRefreshHint), 'warn')
    assert.equal(failureTone(catalog.messages.localStorageUnavailable), 'danger')
    assert.equal(temporaryFailure(catalog.messages.networkUnavailable), true)
    assert.equal(failureTone([catalog.messages.networkUnavailable, 'INTEGRITY_FAILED']), 'danger')
    assert.equal(isFailure(catalog.messages.operationUnknown), true)
    assert.equal(isFailure(catalog.messages.copyFailed), true)
    assert.equal(isFailure(`${catalog.messages.error}: INTEGRITY_FAILED`), true)
    assert.equal(isFailure(catalog.messages.copiedText), false)
  }
})

test('every reason the core names for a waiting mail has its own wording', () => {
  const core = readFileSync(new URL('../../dmsg_client/src/email/outbox.rs', import.meta.url), 'utf8')
  const codes = [...core.matchAll(/^const \w+: &str = "(EMAIL_\w+)";$/gm)].map(match => match[1])
  assert.equal(codes.length, 5)
  for (const code of codes) assert.ok(failureLabel(code), code)
})
