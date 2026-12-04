// Reproducible generator for tests/vectors/pqmail-v1/pqmail-v1.vectors.json (PQMail/1 Draft v0.3).
//
//   node scripts/gen-pqmail-vectors.mjs [output.json]
//
// Every input (seeds, keys, MEKs, encapsulation seeds, timestamps, content) is a fixed
// constant, so repeated runs produce identical bytes. Node.js built-ins cover hashing,
// AES-GCM, Ed25519, X25519 and decapsulation checks. Deterministic ML-DSA signing and
// derandomized ML-KEM encapsulation are not exposed by node:crypto, so those two steps
// call the OpenSSL 3.5+ command line (`OPENSSL` env var, default `openssl`). Each
// signature and encapsulation is checked with node:crypto before it is written.
// Validate the result with `node scripts/verify-pqmail-vectors.mjs`.

import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import {
  createCipheriv,
  createHash,
  createHmac,
  createPrivateKey,
  createPublicKey,
  decapsulate,
  diffieHellman,
  hash,
  sign,
  verify,
} from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const OUT = process.argv[2] ?? new URL('../tests/vectors/pqmail-v1/pqmail-v1.vectors.json', import.meta.url)
const OPENSSL = process.env.OPENSSL ?? 'openssl'
const WORK = mkdtempSync(join(tmpdir(), 'pqmail-vectors-'))
process.on('exit', () => rmSync(WORK, { recursive: true, force: true }))

const hex = (s) => Buffer.from(s, 'hex')
const fill = (byte, len) => Buffer.alloc(len, byte)
const sha256 = (b) => createHash('sha256').update(b).digest()
const sha512 = (b) => createHash('sha512').update(b).digest()
const b64 = (b) => b.toString('base64')

// ============================================================================
// Deterministic CBOR encoder (RFC 8949 Section 4.2.1)
// ============================================================================

function cbor(val) {
  const head = (major, n) => {
    let v = BigInt(n)
    if (v < 24n) return Buffer.from([(major << 5) | Number(v)])
    const size = v <= 0xffn ? 1 : v <= 0xffffn ? 2 : v <= 0xffffffffn ? 4 : 8
    const b = Buffer.alloc(1 + size)
    b[0] = (major << 5) | { 1: 24, 2: 25, 4: 26, 8: 27 }[size]
    for (let i = size; i >= 1; i--) {
      b[i] = Number(v & 0xffn)
      v >>= 8n
    }
    return b
  }
  if (typeof val === 'boolean') return Buffer.from([val ? 0xf5 : 0xf4])
  if (typeof val === 'number' || typeof val === 'bigint') {
    const v = BigInt(val)
    return v >= 0n ? head(0, v) : head(1, -1n - v)
  }
  if (Buffer.isBuffer(val)) return Buffer.concat([head(2, val.length), val])
  if (typeof val === 'string') {
    const b = Buffer.from(val, 'utf8')
    return Buffer.concat([head(3, b.length), b])
  }
  if (Array.isArray(val)) return Buffer.concat([head(4, val.length), ...val.map(cbor)])
  if (val instanceof Map) {
    const pairs = [...val].map(([k, v]) => [cbor(k), cbor(v)]).sort((a, b) => Buffer.compare(a[0], b[0]))
    return Buffer.concat([head(5, pairs.length), ...pairs.flat()])
  }
  if (val && typeof val === 'object' && 'tag' in val) return Buffer.concat([head(6, val.tag), cbor(val.value)])
  throw new Error(`unsupported CBOR value: ${val}`)
}

const map = (entries) => new Map(entries)

// ============================================================================
// Keys
// ============================================================================

const pkcs8 = (prefix, seed) => createPrivateKey({ key: Buffer.concat([hex(prefix), seed]), format: 'der', type: 'pkcs8' })
const spkiTail = (key, len) => createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-len)
const x25519Pub = (raw) =>
  createPublicKey({ key: Buffer.concat([hex('302a300506032b656e032100'), raw]), format: 'der', type: 'spki' })
const akp = (alg, pub) => map([[1, 7], [3, alg], [-1, pub]])
const thumbprint = (key) => sha256(cbor(key))

const COMP_ALG = -65550
const XWING_ALG = -65551
const MLKEM1024_ALG = -65552
const COMP_PREFIX = Buffer.from('CompositeAlgorithmSignatures2025', 'ascii')
const COMP_LABEL = Buffer.from('COMPSIG-MLDSA65-Ed25519-SHA512', 'ascii')

function compositeSigner(name, mldsaSeed, edSeed) {
  const ml = pkcs8('3034020100300b060960864801650304031204228020', mldsaSeed)
  const ed = pkcs8('302e020100300506032b657004220420', edSeed)
  const pemPath = join(WORK, `${name}.pem`)
  writeFileSync(pemPath, ml.export({ format: 'pem', type: 'pkcs8' }))
  const pub = Buffer.concat([spkiTail(ml, 1952), spkiTail(ed, 32)])
  const key = akp(COMP_ALG, pub)
  const signFn = (message) => {
    const mPrime = Buffer.concat([COMP_PREFIX, COMP_LABEL, Buffer.from([0x00]), sha512(message)])
    const msgPath = join(WORK, 'mprime.bin')
    writeFileSync(msgPath, mPrime)
    const sigMl = execFileSync(OPENSSL, [
      'pkeyutl', '-sign', '-inkey', pemPath, '-rawin', '-in', msgPath,
      '-pkeyopt', 'deterministic:1', '-pkeyopt', `hexcontext-string:${COMP_LABEL.toString('hex')}`,
    ])
    assert.equal(sigMl.length, 3309)
    assert(verify(null, mPrime, { key: createPublicKey(ml), context: COMP_LABEL }, sigMl), 'ML-DSA-65 signature check')
    return Buffer.concat([sigMl, sign(null, mPrime, ed)])
  }
  return { seeds: { mldsa65_seed_hex: mldsaSeed, ed25519_seed_hex: edSeed }, key, kid: thumbprint(key), sign: signFn }
}

function xwingRecipient(seed) {
  const expanded = hash('shake256', seed, { outputLength: 96, outputEncoding: 'buffer' })
  const mlkem = pkcs8('3054020100300b060960864801650304040204428040', expanded.subarray(0, 64))
  const x = pkcs8('302e020100300506032b656e04220420', expanded.subarray(64, 96))
  const pkM = spkiTail(mlkem, 1184)
  const pkX = spkiTail(x, 32)
  const key = akp(XWING_ALG, Buffer.concat([pkM, pkX]))
  // X-Wing EncapsulateDerand(pk, eseed), draft-connolly-cfrg-xwing-kem Section 5.4.1.
  const encap = (eseed) => {
    assert.equal(eseed.length, 64)
    const { ss: ssM, ct: ctM } = mlkemEncapDerand(mlkem, eseed.subarray(0, 32))
    const ek = pkcs8('302e020100300506032b656e04220420', eseed.subarray(32, 64))
    const ctX = spkiTail(ek, 32)
    const ssX = diffieHellman({ privateKey: ek, publicKey: x25519Pub(pkX) })
    const ss = createHash('sha3-256').update(Buffer.concat([ssM, ssX, ctX, pkX, hex('5c2e2f2f5e5c')])).digest()
    return { ss, enc: Buffer.concat([ctM, ctX]) }
  }
  const suite = { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hash: 'sha256', nh: 32 }
  return { seeds: { xwing_seed_hex: seed }, key, kid: thumbprint(key), encap, suite }
}

function mlkem1024Recipient(seed) {
  const mlkem = pkcs8('3054020100300b060960864801650304040304428040', seed)
  const key = akp(MLKEM1024_ALG, spkiTail(mlkem, 1568))
  const encap = (m) => {
    assert.equal(m.length, 32)
    const { ss, ct } = mlkemEncapDerand(mlkem, m)
    return { ss, enc: ct }
  }
  const suite = { kemId: 0x0042, kdfId: 0x0002, aeadId: 0x0002, hash: 'sha384', nh: 48 }
  return { seeds: { mlkem1024_seed_hex: seed }, key, kid: thumbprint(key), encap, suite }
}

// FIPS 203 ML-KEM.Encaps_internal(ek, m) through the OpenSSL CLI ("ikme"), checked with node:crypto.
function mlkemEncapDerand(privateKey, m) {
  const pubPath = join(WORK, 'kem.pub.der')
  writeFileSync(pubPath, createPublicKey(privateKey).export({ format: 'der', type: 'spki' }))
  execFileSync(OPENSSL, [
    'pkeyutl', '-encap', '-pubin', '-inkey', pubPath, '-keyform', 'DER',
    '-pkeyopt', `hexikme:${m.toString('hex')}`, '-out', join(WORK, 'ct'), '-secret', join(WORK, 'ss'),
  ])
  const ct = readFileSync(join(WORK, 'ct'))
  const ss = readFileSync(join(WORK, 'ss'))
  assert(decapsulate(privateKey, ct).equals(ss), 'ML-KEM decapsulation check')
  return { ss, ct }
}

// ============================================================================
// HKDF, HPKE (RFC 9180 Base mode) and AES-256-GCM
// ============================================================================

const hmac = (alg, key, data) => createHmac(alg, key).update(data).digest()
function hkdfExpand(alg, prk, info, length) {
  const out = []
  let t = Buffer.alloc(0)
  for (let i = 1; Buffer.concat(out).length < length; i++) {
    t = hmac(alg, prk, Buffer.concat([t, info, Buffer.from([i])]))
    out.push(t)
  }
  return Buffer.concat(out).subarray(0, length)
}
const expand256 = (prk, label, ctx, length) => hkdfExpand('sha256', prk, Buffer.concat([Buffer.from(label, 'ascii'), ctx]), length)

function sealGcm(key, nonce, aad, plaintext) {
  const c = createCipheriv('aes-256-gcm', key, nonce)
  c.setAAD(aad)
  return Buffer.concat([c.update(plaintext), c.final(), c.getAuthTag()])
}

function hpkeSealBase(recipient, eseed, info, aad, plaintext) {
  const { kemId, kdfId, aeadId, hash: alg, nh } = recipient.suite
  const suiteId = Buffer.concat([Buffer.from('HPKE'), Buffer.from([kemId >> 8, kemId & 0xff, 0, kdfId, 0, aeadId])])
  const labeled = (label) => Buffer.concat([Buffer.from('HPKE-v1'), suiteId, Buffer.from(label)])
  const extract = (salt, label, ikm) => hmac(alg, salt.length ? salt : Buffer.alloc(nh), Buffer.concat([labeled(label), ikm]))
  const exp = (prk, label, ctx, L) => hkdfExpand(alg, prk, Buffer.concat([Buffer.from([L >> 8, L & 0xff]), labeled(label), ctx]), L)
  const { ss, enc } = recipient.encap(eseed)
  const empty = Buffer.alloc(0)
  const ctx = Buffer.concat([Buffer.from([0]), extract(empty, 'psk_id_hash', empty), extract(empty, 'info_hash', info)])
  const secret = extract(ss, 'secret', Buffer.alloc(0))
  return { enc, ciphertext: sealGcm(exp(secret, 'key', ctx, 32), exp(secret, 'base_nonce', ctx, 12), aad, plaintext) }
}

// ============================================================================
// PQMail/1 construction
// ============================================================================

const ALICE = 'mailto:alice@provider-a.example'
const BOB = 'mailto:bob@provider-b.example'
const CAROL = 'mailto:carol@gov.example'
const CHARLIE = 'mailto:charlie@audit.example'
const AI_EXT = 'urn:pqmail:ext:ai-v1'

const aliceSigning = compositeSigner('alice', fill(0x11, 32), fill(0x12, 32))
const aliceAgent = compositeSigner('alice-agent', fill(0x13, 32), fill(0x14, 32))
const aliceXwing = xwingRecipient(fill(0x15, 32))
const bob = xwingRecipient(fill(0x23, 32))
const carol = mlkem1024Recipient(fill(0x33, 64))
const charlie = xwingRecipient(fill(0x41, 32))

function coseSign1(signer, protectedMap, unprotectedMap, payload, externalAad) {
  const protectedBytes = cbor(protectedMap)
  const tbs = cbor(['Signature1', protectedBytes, Buffer.from(externalAad, 'utf8'), payload])
  return cbor({ tag: 18, value: [protectedBytes, unprotectedMap, payload, signer.sign(tbs)] })
}

function signedManifest(signer, manifestBytes, { unprotected = map([]), extraCrit = [], extraHeaders = [] } = {}) {
  const prot = map([
    [1, COMP_ALG],
    [2, [15, 16, ...extraCrit]],
    [3, 'application/pqmail-manifest+cbor'],
    [4, signer.kid],
    [15, map([[1, ALICE], [6, 1796401800]])],
    [16, 'application/pqmail-signed+cose;v=1'],
    ...extraHeaders,
  ])
  return coseSign1(signer, prot, unprotected, manifestBytes, 'pqmail/v1/signed-manifest')
}

function padToBucket(signedBytes) {
  let bucket = 1
  while (bucket < signedBytes.length + 1) bucket *= 2
  return Buffer.concat([signedBytes, Buffer.from([0x80]), Buffer.alloc(bucket - signedBytes.length - 1)])
}

const recipientInfo = (address, msgId, kid) => cbor(['pqmail/v1/recipient', address, msgId, kid])

function recipientEntry(recipient, address, msgId, mek, eseed) {
  const { enc, ciphertext } = hpkeSealBase(recipient, eseed, recipientInfo(address, msgId, recipient.kid), Buffer.alloc(0), mek)
  assert.equal(ciphertext.length, 48)
  return map([[1, recipient.kid], [2, enc], [3, ciphertext]])
}

function envelope(msgId, mek, signedBytes, recipients) {
  const padded = padToBucket(signedBytes)
  const manifestKey = expand256(mek, 'pqmail/v1/manifest-key', msgId, 32)
  const manifestNonce = expand256(mek, 'pqmail/v1/manifest-nonce', msgId, 12)
  const manifestAad = cbor(['pqmail/v1/manifest', 3, msgId])
  const commitment = expand256(mek, 'pqmail/v1/commitment', msgId, 32)
  const env = map([
    [1, 1],
    [2, msgId],
    [3, 3],
    [4, recipients],
    [5, commitment],
    [6, sealGcm(manifestKey, manifestNonce, manifestAad, padded)],
  ])
  return { env, padded, manifestKey, manifestNonce, manifestAad, commitment }
}

// --- Discovery ----------------------------------------------------------------

const inputAddress = 'Alice@Provider-A.Example'
const localLower = inputAddress.split('@')[0].replace(/[A-Z]/g, (c) => c.toLowerCase())
const localHash = sha256(Buffer.from(localLower, 'utf8')).toString('hex')

// --- Key bundle ---------------------------------------------------------------

const bundlePayload = cbor(
  map([
    [1, 1],
    [2, ALICE],
    [3, 1],
    [4, 1796400000],
    [5, 1799000000],
    [6, [aliceXwing.key]],
    [7, [
      map([[1, aliceSigning.key], [2, 1796400000]]),
      map([[1, aliceAgent.key], [2, 1796400000], [4, AI_EXT], [65536, 2]]),
    ]],
  ]),
)
const signBundle = (signer) =>
  coseSign1(
    signer,
    map([
      [1, COMP_ALG],
      [2, [15, 16]],
      [3, 'application/pqmail-key-bundle+cbor'],
      [4, signer.kid],
      [15, map([[1, ALICE], [6, 1796400000]])],
      [16, 'application/pqmail-key-bundle+cose;v=1'],
    ]),
    map([]),
    bundlePayload,
    'pqmail/v1/key-bundle',
  )
const bundle = signBundle(aliceSigning)
// Negative: the same payload signed by the restricted agent key.
const bundleByAgent = signBundle(aliceAgent)

// --- Attachment chunk stream --------------------------------------------------

const streamId = hex('a1a2a3a4a5a6a7a8b1b2b3b4b5b6b7b8')
const blobKey = fill(0x77, 32)
const chunkSize = 65536
const pdf = Buffer.alloc(2 * chunkSize + 1024)
for (let i = 0; i < pdf.length; i++) pdf[i] = (i * 131 + 17) & 0xff
Buffer.from('%PDF-1.7\n%PQMail/1 test attachment\n', 'ascii').copy(pdf)
const chunkKey = expand256(blobKey, 'pqmail/v1/chunk-key', streamId, 32)
const chunkNoncePrefix = expand256(blobKey, 'pqmail/v1/chunk-nonce', streamId, 8)

function encryptStream(plaintext, chunkCount) {
  const chunks = []
  for (let i = 0; i < chunkCount; i++) {
    const nonce = Buffer.concat([chunkNoncePrefix, Buffer.from([i >>> 24, (i >>> 16) & 0xff, (i >>> 8) & 0xff, i & 0xff])])
    const aad = cbor(['pqmail/v1/chunk', 3, streamId, i, i === chunkCount - 1])
    chunks.push(sealGcm(chunkKey, nonce, aad, plaintext.subarray(i * chunkSize, (i + 1) * chunkSize)))
  }
  return Buffer.concat(chunks)
}

const streamCiphertext = encryptStream(pdf, Math.max(1, Math.ceil(pdf.length / chunkSize)))
assert.equal(streamCiphertext.length, pdf.length + 3 * 16)
// Negative: two full chunks followed by an empty final chunk (the canonical count is 2).
// The first two chunks equal those of the positive stream, so only the last 16 bytes are stored.
const extraChunkPlain = pdf.subarray(0, 2 * chunkSize)
const extraChunkCiphertext = encryptStream(extraChunkPlain, 3)
const sharedPrefix = 2 * (chunkSize + 16)
assert(extraChunkCiphertext.subarray(0, sharedPrefix).equals(streamCiphertext.subarray(0, sharedPrefix)))
assert.equal(extraChunkCiphertext.length, sharedPrefix + 16)

// --- Manifests ----------------------------------------------------------------

const msgId = hex('019ae8f19c2a7b4d8f123c4d5e6f7a8b')
const bccMsgId = hex('019ae8f19c2b7c99a123456789abcdef')
const mek = fill(0x55, 32)
const bccMek = fill(0x88, 32)
const invite = Buffer.from('BEGIN:VCALENDAR\r\nVERSION:2.0\r\nSUMMARY:PQMail Interop Sync\r\nEND:VCALENDAR\r\n', 'utf8')
const approval = Buffer.from('{"contract_id":"C-2026-04","status":"ok"}', 'utf8')

const manifestEntries = (id) => [
  [1, 1],
  [2, id],
  [3, '<019ae8f1-9c2a-7b4d-8f12-3c4d5e6f7a8b@provider-a.example>'],
  [4, map([[1, ALICE], [2, 'Alice']])],
  [5, [map([[1, BOB], [2, 'Bob']])]],
  [6, [map([[1, CAROL], [2, 'Carol']])]],
  [10, 'Q4 Post-Quantum Interop Contract & Invite'],
  [11, 1796401800000],
  [12, 480],
  [15, 'Hi Bob and Carol,\nPlease review the attached post-quantum contract and calendar invite.\n'],
  [16, '<p>Hi Bob and Carol,</p><p>Please review the attached post-quantum contract and calendar invite.</p>'],
  [17, [
    map([[1, 1], [2, 'text/calendar;charset=utf-8'], [3, 'invite.ics'], [5, invite]]),
    map([
      [1, 2],
      [2, 'application/pdf'],
      [3, 'contract-v1.pdf'],
      [5, map([
        [1, streamId],
        [2, 3],
        [3, blobKey],
        [4, chunkSize],
        [5, pdf.length],
        [6, sha256(streamCiphertext)],
        [7, map([[2, [map([
          [1, `https://blob.provider-a.example/v1/streams/${streamId.toString('hex')}`],
          [2, 'tok_ro_9f8e7d6c5b4a'],
          [3, 1797006600],
        ])]]])],
      ])],
    ]),
  ]],
  // PQMail-AI/1 structured part: an ext-key field that Core-only verifiers ignore (TV-03).
  [65536, [map([[1, 'https://schema.org/ApproveAction'], [2, 'application/json'], [3, 1], [4, approval], [5, 'contract_summary']])]],
]

const manifest = cbor(map(manifestEntries(msgId)))
const bccManifest = cbor(map([...manifestEntries(bccMsgId), [7, map([[1, CHARLIE], [2, 'Charlie']])]]))

const mainSigned = signedManifest(aliceSigning, manifest, { unprotected: map([[999, 'ignore-unknown-unprotected']]) })
const bccSigned = signedManifest(aliceSigning, bccManifest)
const unknownCritSigned = signedManifest(aliceSigning, manifest, { extraCrit: [-65599], extraHeaders: [[-65599, 1]] })
const delegationRef = sha256(Buffer.from('urn:example:delegation:alice-agent-1', 'utf8'))
const agentSigned = signedManifest(aliceAgent, manifest, {
  extraCrit: [-65538],
  extraHeaders: [[-65538, 2], [-65539, delegationRef]],
})
const agentOmittedSigned = signedManifest(aliceAgent, manifest)

// --- Envelopes ----------------------------------------------------------------

const eseeds = {
  bob: fill(0x61, 64),
  carol: fill(0x62, 32),
  charlie: fill(0x63, 64),
  forwardToCharlie: fill(0x64, 64),
  bccForwardToBob: fill(0x65, 64),
}
const main = envelope(msgId, mek, mainSigned, [
  recipientEntry(bob, BOB, msgId, mek, eseeds.bob),
  recipientEntry(carol, CAROL, msgId, mek, eseeds.carol),
])
const bcc = envelope(bccMsgId, bccMek, bccSigned, [recipientEntry(charlie, CHARLIE, bccMsgId, bccMek, eseeds.charlie)])
const withRecipients = (base, recipients) => map([...base.env].map(([k, v]) => [k, k === 4 ? recipients : v]))
// Bob (a To recipient) re-wraps the main MEK for Charlie; Charlie (Bcc) re-wraps the Bcc MEK for Bob.
const forwardToCharlie = withRecipients(main, [recipientEntry(charlie, CHARLIE, msgId, mek, eseeds.forwardToCharlie)])
const bccForwardToBob = withRecipients(bcc, [recipientEntry(bob, BOB, bccMsgId, bccMek, eseeds.bccForwardToBob)])
const badCommitment = map([...main.env].map(([k, v]) => [k, k === 5 ? Buffer.from(v.map((b, i) => (i === 0 ? b ^ 1 : b))) : v]))
// A recipient re-seals the signed main manifest under a new msg_id and MEK for Carol.
const replayMsgId = hex('019ae8f19c2d7e01b2c3d4e5f6a7b8c9')
const replayMek = fill(0x99, 32)
const replay = envelope(replayMsgId, replayMek, mainSigned, [recipientEntry(carol, CAROL, replayMsgId, replayMek, fill(0x66, 32))])

// --- SMTP ---------------------------------------------------------------------

const mainEnvelopeBytes = cbor(main.env)
const rawEml = [
  'From: Alice <alice@provider-a.example>',
  'To: Bob <bob@provider-b.example>',
  'Cc: Carol <carol@gov.example>',
  'Date: Fri, 04 Dec 2026 16:30:00 +0000',
  'Message-ID: <019ae8f1-9c2a-7b4d-8f12-3c4d5e6f7a8b@provider-a.example>',
  'MIME-Version: 1.0',
  'Subject: ...',
  'Content-Type: multipart/encrypted; protocol="application/pqmail-encrypted"; boundary="pqmail-enc-7f3a"',
  '',
  '--pqmail-enc-7f3a',
  'Content-Type: application/pqmail-encrypted',
  '',
  'Version: 1',
  '--pqmail-enc-7f3a',
  'Content-Type: application/octet-stream; name="envelope.pqm"',
  'Content-Disposition: inline; filename="envelope.pqm"',
  'Content-Transfer-Encoding: base64',
  '',
  ...b64(mainEnvelopeBytes).match(/.{1,76}/g),
  '--pqmail-enc-7f3a--',
  '',
].join('\r\n')

// --- Negative inputs ------------------------------------------------------------

const xwingBadCoeff = Buffer.from(bob.key.get(-1))
xwingBadCoeff[0] = 0x01 // first 12-bit coefficient becomes 0xd01 = 3329
xwingBadCoeff[1] = (xwingBadCoeff[1] & 0xf0) | 0x0d

const padEdge = Buffer.concat([fill(0xab, 999), Buffer.from([0x80]), Buffer.alloc(24)])

const keyJson = (k, pubLen) => {
  assert.equal(k.key.get(-1).length, pubLen)
  return {
    ...Object.fromEntries(Object.entries(k.seeds).map(([n, v]) => [n, v.toString('hex')])),
    public_key_b64: b64(k.key.get(-1)),
    kid_hex: k.kid.toString('hex'),
  }
}

const vectors = {
  schema: 'pqmail-v1-test-vectors',
  spec_version: '0.3',
  generator: 'node scripts/gen-pqmail-vectors.mjs',
  discovery_local_hash: {
    input_address: inputAddress,
    canonical_address: ALICE,
    ascii_lower_local: localLower,
    local_hash_hex: localHash,
    well_known_path: `/.well-known/pqmail/keys/${localHash}`,
  },
  keys: {
    alice_signing: keyJson(aliceSigning, 1984),
    alice_agent_signing: keyJson(aliceAgent, 1984),
    alice_xwing: keyJson(aliceXwing, 1216),
    bob_xwing: keyJson(bob, 1216),
    carol_mlkem1024: keyJson(carol, 1568),
    charlie_xwing: keyJson(charlie, 1216),
  },
  key_bundle: {
    payload_cbor_b64: b64(bundlePayload),
    payload_sha256_hex: sha256(bundlePayload).toString('hex'),
    cose_sign1_b64: b64(bundle),
  },
  main_message: {
    msg_id_hex: msgId.toString('hex'),
    mek_hex: mek.toString('hex'),
    commitment_hex: main.commitment.toString('hex'),
    manifest_key_hex: main.manifestKey.toString('hex'),
    manifest_nonce_hex: main.manifestNonce.toString('hex'),
    manifest_aad_hex: main.manifestAad.toString('hex'),
    manifest_cbor_b64: b64(manifest),
    signed_manifest_cose_b64: b64(mainSigned),
    padded_bucket_bytes: main.padded.length,
    encapsulation_seeds_hex: { bob: eseeds.bob.toString('hex'), carol: eseeds.carol.toString('hex') },
    envelope_cbor_b64: b64(mainEnvelopeBytes),
  },
  bcc_message: {
    msg_id_hex: bccMsgId.toString('hex'),
    mek_hex: bccMek.toString('hex'),
    recipient_uri: CHARLIE,
    signed_manifest_cose_b64: b64(bccSigned),
    encapsulation_seed_hex: eseeds.charlie.toString('hex'),
    envelope_cbor_b64: b64(cbor(bcc.env)),
  },
  chunk_stream: {
    stream_id_hex: streamId.toString('hex'),
    blob_key_hex: blobKey.toString('hex'),
    chunk_size: chunkSize,
    plaintext_size: pdf.length,
    plaintext_sha256_hex: sha256(pdf).toString('hex'),
    chunk_key_hex: chunkKey.toString('hex'),
    chunk_nonce_prefix_hex: chunkNoncePrefix.toString('hex'),
    ciphertext_sha256_hex: sha256(streamCiphertext).toString('hex'),
    ciphertext_b64: b64(streamCiphertext),
  },
  padding_edge_case: {
    input_len: 999,
    bucket_len: padEdge.length,
    padded_sha256_hex: sha256(padEdge).toString('hex'),
    padded_tail_hex: padEdge.subarray(995).toString('hex'),
  },
  ai_extension: {
    delegation_ref_hex: delegationRef.toString('hex'),
    valid_agent_signed_cose_b64: b64(agentSigned),
    invalid_agent_omitted_header_cose_b64: b64(agentOmittedSigned),
  },
  smtp_mime: { raw_eml: rawEml },
  negative_vectors: {
    tv02_unsorted_map_cbor_hex: 'a202010101',
    tv02_overlong_uint_cbor_hex: '1801',
    tv02_trailing_bytes_cbor_hex: 'a1010100',
    tv02_akp_with_private_key_cbor_hex: cbor(map([[1, 7], [3, XWING_ALG], [-1, fill(0xaa, 32)], [-2, fill(0xff, 32)]])).toString('hex'),
    tv02_akp_with_kid_cbor_hex: cbor(map([[1, 7], [2, aliceSigning.kid], [3, COMP_ALG], [-1, aliceSigning.key.get(-1)]])).toString('hex'),
    tv04_unknown_crit_cose_b64: b64(unknownCritSigned),
    tv04_bundle_signed_by_restricted_key_b64: b64(bundleByAgent),
    tv05_xwing_coeff_3329_b64: b64(xwingBadCoeff),
    tv09_bad_commitment_envelope_b64: b64(cbor(badCommitment)),
    tv09_resealed_manifest_envelope_b64: b64(cbor(replay.env)),
    tv10_surreptitious_forward_envelope_b64: b64(cbor(forwardToCharlie)),
    tv10_bcc_forward_envelope_b64: b64(cbor(bccForwardToBob)),
    tv11_extra_empty_chunk: {
      plaintext_size: extraChunkPlain.length,
      ciphertext_sha256_hex: sha256(extraChunkCiphertext).toString('hex'),
      // Ciphertext = first two chunks of chunk_stream || final_chunk.
      final_chunk_b64: b64(extraChunkCiphertext.subarray(sharedPrefix)),
    },
  },
}

writeFileSync(OUT, JSON.stringify(vectors, null, 2) + '\n')
console.log(`Wrote ${OUT instanceof URL ? OUT.pathname : OUT}`)
