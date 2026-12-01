import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { Principal } from '@icp-sdk/core/principal'
import { accountBytes, parseAttestationBundle, verifyAttestationBundle, type AttestationBundle } from '../src/bundle.ts'
import { b64, unb64 } from '../src/encoding.ts'

// The same bundle the Rust verifier checks (`dmsg_protocol` example `attestation_vector`).
const vector = JSON.parse(readFileSync(new URL('../../../src/dmsg_types/tests/attestation_vector.json', import.meta.url), 'utf8'))
const bytes = (s: string) => Uint8Array.from(Buffer.from(s, 'hex'))
const bundle: AttestationBundle = vector.bundle
const rootKey = bytes(vector.root_der_hex)
const file = bytes(vector.file_hex)
const homes = [Principal.fromText(bundle.home).toUint8Array()]

test('account IDs read back to their twelve bytes', () => {
  assert.deepEqual(accountBytes(bundle.account), new Uint8Array(12).fill(1))
  assert.throws(() => accountBytes('040g2081040g2081040h'))
  assert.throws(() => accountBytes('short'))
})

test('the Rust bundle verifies check by check, with its file', async () => {
  const report = await verifyAttestationBundle(bundle, { homes, rootKey, file })
  assert.equal(report.valid, true, JSON.stringify(report.failed))
  assert.equal(report.content, 'matches_file')
  assert.deepEqual([report.signature, report.evidence, report.binding], [true, true, true])
  assert.equal(report.origin, 'https://dmsg.net')
  assert.equal(report.securityEpoch, 3n)
  assert.equal(report.certifiedAt, BigInt(vector.certified_at_ms))
  assert.equal(report.statement?.content.kind, 'file_statement')
  assert.equal((await verifyAttestationBundle(bundle, { homes, rootKey })).content, 'digest_only')
})

test('each failed check is reported on its own', async () => {
  // Another file: the content fails, the signature stands.
  const changed = await verifyAttestationBundle(bundle, { homes, rootKey, file: new TextEncoder().encode('another file') })
  assert.deepEqual([changed.valid, changed.content, changed.signature, changed.failed], [false, 'mismatch', true, ['content']])
  // A home outside the deployment or another root: no evidence.
  const foreign = await verifyAttestationBundle(bundle, { homes: [Uint8Array.of(2, 2)], rootKey })
  assert.deepEqual([foreign.evidence, foreign.binding], [false, false])
  const root = rootKey.slice()
  root[root.length - 1] ^= 1
  assert.equal((await verifyAttestationBundle(bundle, { homes, rootKey: root })).evidence, false)
  // Another request's receipt does not bind this artifact.
  const rebound = await verifyAttestationBundle({ ...bundle, request_id: '09'.repeat(32) }, { homes, rootKey })
  assert.deepEqual([rebound.signature, rebound.evidence, rebound.valid], [true, false, false])
  // A changed signature: nothing about the content can be said.
  const sign1 = unb64(bundle.cose_sign1)
  sign1[sign1.length - 1] ^= 1
  const tampered = await verifyAttestationBundle({ ...bundle, cose_sign1: b64(sign1) }, { homes, rootKey, file })
  assert.deepEqual([tampered.signature, tampered.binding, tampered.content], [false, false, 'unknown'])
})

test('a malformed bundle is refused, not reported', async () => {
  assert.throws(() => parseAttestationBundle({ ...bundle, format: 'other/1' }), { code: 'UNSUPPORTED_PROTOCOL' })
  assert.throws(() => parseAttestationBundle({ ...bundle, extra: 'x' }))
  assert.throws(() => parseAttestationBundle([]))
  await assert.rejects(verifyAttestationBundle({ ...bundle, request_id: 'xyz' }, { homes, rootKey }))
})

// Hybrid PQ attestation vector (`dmsg-attestation/2`, COSE_Sign Tag 98 + ExecutionReceipt schema 3).
const vectorV2 = JSON.parse(readFileSync(new URL('../../../tests/vectors/client/pqc-attestation-v2.json', import.meta.url), 'utf8'))
const bundleV2: AttestationBundle = vectorV2.bundle
const rootKeyV2 = bytes(vectorV2.root_der_hex)
const fileV2 = bytes(vectorV2.file_hex)
const homesV2 = [Principal.fromText(bundleV2.home).toUint8Array()]

test('the hybrid PQ Rust bundle (dmsg-attestation/2, schema 3) verifies byte-for-byte in TS', async () => {
  const report = await verifyAttestationBundle(bundleV2, { homes: homesV2, rootKey: rootKeyV2, file: fileV2 })
  assert.equal(report.valid, true, JSON.stringify(report.failed))
  assert.equal(report.postQuantum, true)
  assert.equal(report.content, 'matches_file')
  assert.deepEqual([report.signature, report.evidence, report.binding], [true, true, true])
  assert.equal(report.origin, 'https://dmsg.net')
  assert.equal(report.securityEpoch, 3n)
  assert.equal(report.certifiedAt, BigInt(vectorV2.certified_at_ms))
  assert.equal(Buffer.from(report.pqKeyFingerprint!).toString('hex'), vectorV2.pq_key_fingerprint_hex)
  assert.equal(report.statement?.content.kind, 'file_statement')

  // Flipping a bit in the ML-DSA-65 signature fails signature & binding even with Ed25519 intact.
  const coseSign = unb64(bundleV2.cose_sign1)
  coseSign[coseSign.length - 1] ^= 1
  const tamperedPq = await verifyAttestationBundle({ ...bundleV2, cose_sign1: b64(coseSign) }, { homes: homesV2, rootKey: rootKeyV2, file: fileV2 })
  assert.deepEqual([tamperedPq.valid, tamperedPq.signature, tamperedPq.binding, tamperedPq.postQuantum], [false, false, false, false])

  // Format/key mismatches (v2 without pq_cose_key, v1 with pq_cose_key) are rejected as malformed.
  const withoutPqKey = { ...bundleV2 }
  delete withoutPqKey.pq_cose_key
  assert.throws(() => parseAttestationBundle(withoutPqKey))
  assert.throws(() => parseAttestationBundle({ ...bundleV2, format: 'dmsg-attestation/1' }))
})
