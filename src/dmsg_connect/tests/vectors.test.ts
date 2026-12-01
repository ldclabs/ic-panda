import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { xidText } from '../src/bridge.ts'
import { canonical, decodeCanonical, hex, unb64, unhex } from '../src/codec.ts'
import { aesOpen, open1, suite } from '../src/crypto.ts'
import {
  REQUEST_TYP,
  POP_TYP,
  operationDigest,
  pairingId,
  pairingMac,
  parseCommand,
  parseInvite,
  parseResponse,
  proofMessage,
  requestAad,
  responseInfo,
  wrapInfo,
  type Command
} from '../src/protocol.ts'

const v = JSON.parse(readFileSync(new URL('../../../tests/vectors/client/connect-v1.json', import.meta.url), 'utf8'))
const buf = (b: Uint8Array) => new Uint8Array(b).buffer

test('reproduces digests, MACs and encodings', async () => {
  const command = parseCommand(v.command) as Command
  assert.equal(hex(canonical(command)), v.command_cbor_hex)
  assert.equal(xidText(unhex(v.account_hex)), v.account)
  const message = proofMessage(unhex(v.proof.nonce_hex), v.proof.origin, unhex(v.proof.connection_id_hex), command)
  assert.equal(hex(message), v.proof.message_hex)
  assert.equal(hex(operationDigest(v.proof.origin, command)), v.operation_digest_hex)
  const pub = unhex(v.keys.pairing_spki_hex)
  assert.equal(hex(pairingId(pub)), v.pairing_id_hex)
  const invite = parseInvite(v.invite.fragment)
  assert.equal(hex(canonical(invite)), v.invite.cbor_hex)
  const mac = await pairingMac(invite.secret, invite.environment, invite.account_id, invite.invite_id, pub, v.invite.label)
  assert.equal(hex(mac), v.invite.mac_hex)
  assert.notEqual(hex(await pairingMac(invite.secret, invite.environment, invite.account_id, invite.invite_id, pub, 'Evil')), v.invite.mac_hex)
})

test('verifies the request, the proof of possession and the page signature', async () => {
  const pub = unhex(v.keys.pairing_spki_hex)
  const pairing = unhex(v.pairing_id_hex)
  const payload = await open1(unhex(v.request.cose_hex), pairing, REQUEST_TYP, pub)
  assert.equal(hex(payload), v.request.cbor_hex)
  await assert.rejects(open1(unhex(v.request.cose_hex), pairing, POP_TYP, pub))
  await assert.rejects(open1(unhex(v.request.cose_hex), pairing, REQUEST_TYP, unhex(v.keys.page_spki_hex)))
  assert.equal(hex(await open1(unhex(v.pop.cose_hex), pairing, POP_TYP, pub)), v.pop.cbor_hex)
  const request = decodeCanonical<Record<string, any>>(payload)
  const key = await crypto.subtle.importKey('spki', buf(unhex(v.keys.page_spki_hex)), { name: 'ECDSA', namedCurve: 'P-256' }, false, ['verify'])
  assert.ok(
    await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, buf(request.page_signature), buf(unhex(v.proof.message_hex)))
  )
})

test('a device opens the envelope; the page opens only the certified device reply', async () => {
  const account = unhex(v.account_hex)
  const pairing = unhex(v.pairing_id_hex)
  const request = decodeCanonical<Record<string, any>>(unhex(v.request.cbor_hex))
  const device = unhex(v.keys.device_id_hex)
  const envelope = decodeCanonical<Record<string, any>>(unhex(v.envelope.cbor_hex))
  assert.equal(hex(requestAad(account, pairing, request.request_id)), v.envelope.aad_hex)
  assert.equal(hex(wrapInfo(account, pairing, request.request_id, device)), v.envelope.wrap_info_hex)
  const deviceKey = await suite.kem.deriveKeyPair(buf(unhex(v.keys.device_hpke_seed_hex)))
  const recipient = envelope.recipients[0]
  const cek = new Uint8Array(
    await suite.open(
      { recipientKey: deviceKey, enc: buf(recipient.enc), info: buf(unhex(v.envelope.wrap_info_hex)) },
      buf(recipient.wrapped),
      buf(unhex(v.envelope.wrap_info_hex))
    )
  )
  assert.equal(hex(cek), v.envelope.cek_hex)
  const cose = await aesOpen(cek, envelope.nonce, envelope.ciphertext, unhex(v.envelope.aad_hex))
  assert.equal(hex(cose), v.request.cose_hex)

  const info = responseInfo(account, pairing, request.request_id, 1, device)
  assert.equal(hex(info), v.response.info_hex)
  const sealed = decodeCanonical<{ enc: Uint8Array; ciphertext: Uint8Array }>(unhex(v.response.sealed_cbor_hex))
  const resultKey = await suite.kem.deriveKeyPair(buf(unhex(v.keys.result_seed_hex)))
  const devicePublic = await suite.kem.deserializePublicKey(buf(unhex(v.keys.device_hpke_public_hex)))
  const plain = new Uint8Array(
    await suite.open({ recipientKey: resultKey, enc: buf(sealed.enc), senderPublicKey: devicePublic, info: buf(info) }, buf(sealed.ciphertext), buf(info))
  )
  assert.equal(hex(plain), v.response.cbor_hex)
  const response = parseResponse(plain, request.request_id, 1)
  assert.deepEqual(JSON.parse(new TextDecoder().decode(response.value)), v.response.value)
  // DT32: a reply that does not come from the certified device's key does not open.
  const other = await suite.kem.generateKeyPair()
  await assert.rejects(
    suite.open({ recipientKey: resultKey, enc: buf(sealed.enc), senderPublicKey: other.publicKey, info: buf(info) }, buf(sealed.ciphertext), buf(info))
  )
  await assert.rejects(
    suite.open(
      { recipientKey: resultKey, enc: buf(sealed.enc), senderPublicKey: devicePublic, info: buf(responseInfo(account, pairing, request.request_id, 2, device)) },
      buf(sealed.ciphertext),
      buf(info)
    )
  )
  assert.throws(() => parseResponse(plain, request.request_id, 2))
  assert.equal(unb64(v.pop.header).length > 0, true)
})

test('seals content keys the device opens', async () => {
  const { hpkeSeal } = await import('../src/crypto.ts')
  const info = unhex(v.envelope.wrap_info_hex)
  const sealed = await hpkeSeal(unhex(v.keys.device_hpke_public_hex), unhex(v.envelope.cek_hex), info)
  assert.equal(sealed.enc.length, 32)
  assert.equal(sealed.ciphertext.length, 48)
  const deviceKey = await suite.kem.deriveKeyPair(buf(unhex(v.keys.device_hpke_seed_hex)))
  const cek = new Uint8Array(
    await suite.open({ recipientKey: deviceKey, enc: buf(sealed.enc), info: buf(info) }, buf(sealed.ciphertext), buf(info))
  )
  assert.equal(hex(cek), v.envelope.cek_hex)
})

test('connect-v2 X-Wing request wrap and non-extractable HKDF AES-GCM + Ed25519 response round-trip', async () => {
  const { ed25519 } = await import('@noble/curves/ed25519.js')
  const { XWING_ENC_LEN, XWING_SUITE, xwingOpen, xwingPublic } = await import('dmsg-sdk/pqc')
  const { aesSeal, ed25519ResponseHeader, importResultSecret, openResponseV2, xwingHpkeSeal } = await import(
    '../src/crypto.ts'
  )
  const { responseAadV2, responseKeyInfoV2, responseSigAadV2, wrapInfoV2 } = await import('../src/protocol.ts')

  const account = unhex(v.account_hex)
  const pairing = unhex(v.pairing_id_hex)
  const requestId = new Uint8Array(32).fill(0x41)
  const device = unhex(v.keys.device_id_hex)

  // Request direction: X-Wing Base mode wrapping CEK.
  const pqSeed = new Uint8Array(32).fill(0x52)
  const pqPub = xwingPublic(pqSeed)
  const cek = new Uint8Array(32).fill(0x53)
  const info = wrapInfoV2(XWING_SUITE, account, pairing, requestId, device)
  const wrapped = await xwingHpkeSeal(pqPub, cek, info)
  assert.equal(wrapped.enc.length, XWING_ENC_LEN)
  assert.equal(wrapped.ciphertext.length, 48)
  const openedCek = await xwingOpen(pqSeed, wrapped, info, info)
  assert.equal(hex(openedCek), hex(cek))

  // Response direction: non-extractable HKDF CryptoKey derives AES-256-GCM key, opens Ed25519 COSE_Sign1.
  const resultSecret = new Uint8Array(32).fill(0x61)
  const hkdfKey = await importResultSecret(resultSecret)
  assert.equal(hkdfKey.extractable, false)
  const keyInfo = responseKeyInfoV2(account, pairing, requestId, 1, device)
  const aesAad = responseAadV2(account, pairing, requestId, 1, device)
  const sigAad = responseSigAadV2(account, pairing, requestId, 1, device)

  const signingSeed = new Uint8Array(32).fill(0x62)
  const signingPub = ed25519.getPublicKey(signingSeed)
  const response = {
    protocol: 'dmsg-connect/1',
    request_id: requestId,
    version: 1,
    operation_digest: new Uint8Array(32).fill(0x63),
    value: new TextEncoder().encode(JSON.stringify({ state: 'signed' }))
  }
  const payload = canonical(response)
  const protectedBytes = ed25519ResponseHeader(device)
  const toBeSigned = canonical(['Signature1', protectedBytes, sigAad, payload])
  const sig = ed25519.sign(toBeSigned, signingSeed)
  const cose = new Uint8Array([0xd2, ...canonical([protectedBytes, new Map(), payload, sig])])

  // Simulate device-side HKDF-SHA-256(salt=[0;32], ikm=resultSecret, info=keyInfo) -> AES-256-GCM.
  const { hkdf } = await import('@noble/hashes/hkdf.js')
  const { sha256 } = await import('@noble/hashes/sha2.js')
  const respKey = hkdf(sha256, resultSecret, new Uint8Array(32), keyInfo, 32)
  resultSecret.fill(0)
  const nonce = new Uint8Array(12).fill(0x64)
  const ciphertext = await aesSeal(respKey, nonce, cose, aesAad)

  const openedPayload = await openResponseV2(hkdfKey, signingPub, device, nonce, ciphertext, keyInfo, aesAad, sigAad)
  const parsed = parseResponse(openedPayload, requestId, 1)
  assert.deepEqual(JSON.parse(new TextDecoder().decode(parsed.value)), { state: 'signed' })

  // Wrong device signing key or tampered version must reject.
  const wrongPub = ed25519.getPublicKey(new Uint8Array(32).fill(0x69))
  await assert.rejects(openResponseV2(hkdfKey, wrongPub, device, nonce, ciphertext, keyInfo, aesAad, sigAad))
})

test('PQ commitment map includes optional ML-DSA-65 sig fields and mixed approvers fall back to v1', async () => {
  const { buildPqCommitmentMap } = await import('../src/certified.ts')
  const { useConnectV2 } = await import('../src/bridge.ts')
  const { XWING_SUITE } = await import('dmsg-sdk/pqc')
  const { digest } = await import('../src/codec.ts')

  const devA = new Uint8Array(32).fill(0x11)
  const devB = new Uint8Array(32).fill(0x22)
  const kemDigest = new Uint8Array(32).fill(0x33)
  const sigDigest = new Uint8Array(32).fill(0x44)

  const withSig = buildPqCommitmentMap([
    [
      devA,
      {
        kem_suite: XWING_SUITE,
        kem_digest: kemDigest,
        sig_suite: ['ml-dsa-65'],
        sig_digest: [sigDigest]
      }
    ],
    [
      devB,
      {
        kem_suite: XWING_SUITE,
        kem_digest: kemDigest,
        sig_suite: [],
        sig_digest: []
      }
    ]
  ])
  const entries = [...withSig.values()]
  assert.equal(entries[0]?.sig_suite, 'ml-dsa-65')
  assert.deepEqual(entries[0]?.sig_digest, sigDigest)
  assert.equal('sig_suite' in (entries[1] ?? {}), false)

  const expected = new Map<Uint8Array, Record<string, unknown>>([
    [devA, { kem_suite: XWING_SUITE, kem_digest: kemDigest, sig_suite: 'ml-dsa-65', sig_digest: sigDigest }],
    [devB, { kem_suite: XWING_SUITE, kem_digest: kemDigest }]
  ])
  assert.deepEqual(digest('dmsg/pq-keys/v1', withSig), digest('dmsg/pq-keys/v1', expected))

  const pqPub = new Uint8Array(1216).fill(1)
  assert.equal(useConnectV2([{ pq_pub: pqPub }, { pq_pub: pqPub }]), true)
  assert.equal(useConnectV2([{ pq_pub: pqPub }, { pq_pub: undefined }]), false)
  assert.equal(useConnectV2([]), false)
})
