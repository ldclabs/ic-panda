// Independent zero-dependency conformance verifier for PQMail/1 (Draft v0.2).
// Uses ONLY Node.js built-in modules (`node:crypto` OpenSSL native C primitives)
// with an independent strict RFC 8949 Core Deterministic CBOR codec — sharing
// zero cryptographic or serialization code with the vector generator.

import assert from 'node:assert/strict'
import {
  createDecipheriv,
  createHash,
  createHmac,
  createPrivateKey,
  createPublicKey,
  decapsulate,
  diffieHellman,
  hash as oneshotHash,
  verify,
} from 'node:crypto'
import { readFileSync } from 'node:fs'

const inputPath =
  process.argv[2] ?? new URL('../tests/vectors/pqmail-v1/pqmail-v1.vectors.json', import.meta.url)
const vec = JSON.parse(readFileSync(inputPath, 'utf8'))
assert.equal(vec.schema, 'pqmail-v1-test-vectors')
assert.equal(vec.spec_version, '0.2')

const sha256 = (b) => createHash('sha256').update(b).digest()
const sha512 = (b) => createHash('sha512').update(b).digest()

// ============================================================================
// 1. Strict RFC 8949 Section 4.2.1 Core Deterministic CBOR Decoder & Encoder
// ============================================================================

function decodeDeterministicCbor(buf, maxDepth = 32) {
  let pos = 0

  function readUintArg(ai) {
    if (ai < 24) return BigInt(ai)
    if (ai === 24) {
      assert(pos + 1 <= buf.length, 'truncated CBOR 1-byte uint')
      const v = BigInt(buf[pos++])
      assert(v >= 24n, 'non-shortest 1-byte CBOR integer encoding')
      return v
    }
    if (ai === 25) {
      assert(pos + 2 <= buf.length, 'truncated CBOR 2-byte uint')
      const v = BigInt(buf.readUInt16BE(pos))
      pos += 2
      assert(v > 0xffn, 'non-shortest 2-byte CBOR integer encoding')
      return v
    }
    if (ai === 26) {
      assert(pos + 4 <= buf.length, 'truncated CBOR 4-byte uint')
      const v = BigInt(buf.readUInt32BE(pos))
      pos += 4
      assert(v > 0xffffn, 'non-shortest 4-byte CBOR integer encoding')
      return v
    }
    if (ai === 27) {
      assert(pos + 8 <= buf.length, 'truncated CBOR 8-byte uint')
      const v = buf.readBigUInt64BE(pos)
      pos += 8
      assert(v > 0xffffffffn, 'non-shortest 8-byte CBOR integer encoding')
      return v
    }
    throw new Error(`indefinite or invalid CBOR additional info: ${ai}`)
  }

  function readItem(depth) {
    assert(depth <= maxDepth, 'CBOR max depth exceeded')
    assert(pos < buf.length, 'unexpected end of CBOR input')
    const ib = buf[pos++]
    const major = ib >> 5
    const ai = ib & 0x1f

    if (major === 0) {
      const u = readUintArg(ai)
      return u <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(u) : u
    }
    if (major === 1) {
      const n = -1n - readUintArg(ai)
      return n >= BigInt(Number.MIN_SAFE_INTEGER) ? Number(n) : n
    }
    if (major === 2) {
      const len = Number(readUintArg(ai))
      assert(pos + len <= buf.length, 'truncated CBOR bstr')
      const out = Buffer.from(buf.subarray(pos, pos + len))
      pos += len
      return out
    }
    if (major === 3) {
      const len = Number(readUintArg(ai))
      assert(pos + len <= buf.length, 'truncated CBOR tstr')
      const slice = buf.subarray(pos, pos + len)
      pos += len
      const str = new TextDecoder('utf-8', { fatal: true }).decode(slice)
      return str
    }
    if (major === 4) {
      const len = Number(readUintArg(ai))
      const arr = []
      for (let i = 0; i < len; i++) arr.push(readItem(depth + 1))
      return arr
    }
    if (major === 5) {
      const len = Number(readUintArg(ai))
      const map = new Map()
      let prevKeyBytes = null
      for (let i = 0; i < len; i++) {
        const keyStart = pos
        const k = readItem(depth + 1)
        const keyBytes = buf.subarray(keyStart, pos)
        if (prevKeyBytes !== null) {
          assert(Buffer.compare(prevKeyBytes, keyBytes) < 0, 'non-canonical or duplicate CBOR map key order')
        }
        prevKeyBytes = keyBytes
        const v = readItem(depth + 1)
        assert(v !== null, 'null value forbidden in PQMail deterministic CBOR')
        map.set(k, v)
      }
      return map
    }
    if (major === 6) {
      const tag = Number(readUintArg(ai))
      const value = readItem(depth + 1)
      return { __tag: tag, value }
    }
    if (major === 7) {
      if (ai === 20) return false
      if (ai === 21) return true
      throw new Error(`floating-point, null, or simple value forbidden: ai=${ai}`)
    }
    throw new Error(`unreachable major=${major}`)
  }

  const root = readItem(0)
  assert.equal(pos, buf.length, 'trailing unconsumed bytes after CBOR root')
  return root
}

function encodeDeterministicCbor(val) {
  function head(major, n) {
    let v = BigInt(n)
    if (v < 24n) return Buffer.from([(major << 5) | Number(v)])
    const size = v <= 0xffn ? 1 : v <= 0xffffn ? 2 : v <= 0xffffffffn ? 4 : 8
    const b = Buffer.alloc(1 + size)
    b[0] = (major << 5) | ({ 1: 24, 2: 25, 4: 26, 8: 27 })[size]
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
  if (Array.isArray(val)) return Buffer.concat([head(4, val.length), ...val.map(encodeDeterministicCbor)])
  if (val && typeof val === 'object' && '__tag' in val) {
    return Buffer.concat([head(6, val.__tag), encodeDeterministicCbor(val.value)])
  }
  if (val instanceof Map) {
    const pairs = [...val.entries()].map(([k, v]) => [encodeDeterministicCbor(k), encodeDeterministicCbor(v)])
    pairs.sort((a, b) => Buffer.compare(a[0], b[0]))
    return Buffer.concat([head(5, pairs.length), ...pairs.flat()])
  }
  throw new Error('unsupported value')
}

// ============================================================================
// 2. Cryptographic & Public-Key Validators (Pure OpenSSL 4.1 via node:crypto)
// ============================================================================

function validateMlkemCoeffs(polyBytes) {
  assert.equal(polyBytes.length % 3, 0)
  for (let i = 0; i < polyBytes.length; i += 3) {
    const c0 = polyBytes[i] | ((polyBytes[i + 1] & 0x0f) << 8)
    const c1 = (polyBytes[i + 1] >> 4) | (polyBytes[i + 2] << 4)
    assert(c0 < 3329 && c1 < 3329, 'FIPS 203 modulus check failed: coeff >= 3329')
  }
}

const LOW_ORDER_X25519_HEX = new Set([
  '0000000000000000000000000000000000000000000000000000000000000000',
  '0100000000000000000000000000000000000000000000000000000000000000',
  'e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800',
  '5f9c95bcA3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157'.toLowerCase(),
  'ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
  'edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
  'eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f',
])

function validateXwingPublicKey(pub) {
  assert.equal(pub.length, 1216, 'invalid X-Wing public key length')
  validateMlkemCoeffs(pub.subarray(0, 1152))
  const xHex = pub.subarray(1184, 1216).toString('hex')
  assert(!LOW_ORDER_X25519_HEX.has(xHex), 'zero or low-order X25519 component in X-Wing key')
}

function validateAkpPublicKey(coseKeyMap) {
  assert(coseKeyMap instanceof Map)
  assert.equal(coseKeyMap.get(1), 7, 'expected AKP kty=7')
  assert(!coseKeyMap.has(-2), 'private parameter -2 (priv) MUST be rejected')
  const alg = coseKeyMap.get(3)
  const pub = coseKeyMap.get(-1)
  assert(typeof alg === 'number' && Buffer.isBuffer(pub))
  const thumbprint = sha256(encodeDeterministicCbor(new Map([[1, 7], [3, alg], [-1, pub]])))
  if (coseKeyMap.has(2)) {
    assert(coseKeyMap.get(2).equals(thumbprint), 'COSE_Key kid does not match RFC 9964 thumbprint')
  }
  return { alg, pub, thumbprint }
}

const COMP_ALG = -65550
const COMP_PREFIX = Buffer.from('CompositeAlgorithmSignatures2025', 'ascii')
const COMP_LABEL = Buffer.from('COMPSIG-MLDSA65-Ed25519-SHA512', 'ascii')
const MLDSA65_SPKI_PREFIX = Buffer.from('308207b2300b0609608648016503040312038207a100', 'hex')
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex')

function verifyCompositeSignature(pub1984, messageBytes, sig3373) {
  assert.equal(pub1984.length, 1984)
  assert.equal(sig3373.length, 3373)
  const mPrime = Buffer.concat([COMP_PREFIX, COMP_LABEL, Buffer.from([0x00]), sha512(messageBytes)])
  const mldsaPub = createPublicKey({
    key: Buffer.concat([MLDSA65_SPKI_PREFIX, pub1984.subarray(0, 1952)]),
    format: 'der',
    type: 'spki',
  })
  const edPub = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, pub1984.subarray(1952, 1984)]),
    format: 'der',
    type: 'spki',
  })
  const okPq = verify(null, mPrime, { key: mldsaPub, context: COMP_LABEL }, sig3373.subarray(0, 3309))
  const okCl = verify(null, mPrime, edPub, sig3373.subarray(3309, 3373))
  return okPq && okCl
}

function hkdfExtract(hashAlg, salt, ikm) {
  const nh = hashAlg === 'sha384' ? 48 : 32
  const key = salt.length > 0 ? salt : Buffer.alloc(nh, 0)
  return createHmac(hashAlg, key).update(ikm).digest()
}

function hkdfExpand(hashAlg, prk, info, length) {
  const nh = hashAlg === 'sha384' ? 48 : 32
  const n = Math.ceil(length / nh)
  let t = Buffer.alloc(0)
  const out = []
  for (let i = 1; i <= n; i++) {
    t = createHmac(hashAlg, prk).update(Buffer.concat([t, info, Buffer.from([i])])).digest()
    out.push(t)
  }
  return Buffer.concat(out).subarray(0, length)
}

function xwingDecapsOpenSSL(rawSeed32, pkX32, enc1120) {
  assert.equal(enc1120.length, 1120)
  const expanded = oneshotHash('shake256', rawSeed32, { outputLength: 96, outputEncoding: 'buffer' })
  const mlkemSk = createPrivateKey({
    key: Buffer.concat([Buffer.from('3054020100300b060960864801650304040204428040', 'hex'), expanded.subarray(0, 64)]),
    format: 'der',
    type: 'pkcs8',
  })
  const x25519Sk = createPrivateKey({
    key: Buffer.concat([Buffer.from('302e020100300506032b656e04220420', 'hex'), expanded.subarray(64, 96)]),
    format: 'der',
    type: 'pkcs8',
  })
  const ctM = enc1120.subarray(0, 1088)
  const ctX = enc1120.subarray(1088, 1120)
  const ssM = decapsulate(mlkemSk, ctM)
  const ctXPub = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b656e032100', 'hex'), ctX]),
    format: 'der',
    type: 'spki',
  })
  const ssX = diffieHellman({ privateKey: x25519Sk, publicKey: ctXPub })
  return createHash('sha3-256')
    .update(Buffer.concat([ssM, ssX, ctX, pkX32, Buffer.from([0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c])]))
    .digest()
}

function mlkem1024DecapsOpenSSL(seed64, enc1568) {
  assert.equal(enc1568.length, 1568)
  const mlkemSk = createPrivateKey({
    key: Buffer.concat([Buffer.from('3054020100300b060960864801650304040304428040', 'hex'), seed64]),
    format: 'der',
    type: 'pkcs8',
  })
  return decapsulate(mlkemSk, enc1568)
}

function aes256GcmOpen(key, nonce, aad, ctWithTag) {
  assert(ctWithTag.length >= 16)
  const ct = ctWithTag.subarray(0, ctWithTag.length - 16)
  const tag = ctWithTag.subarray(ctWithTag.length - 16)
  const decipher = createDecipheriv('aes-256-gcm', key, nonce)
  decipher.setAAD(aad)
  decipher.setAuthTag(tag)
  return Buffer.concat([decipher.update(ct), decipher.final()])
}

function hpkeOpenBase({ kemId, kdfId, aeadId, hashAlg }, sharedSecret, info, aad, ct) {
  const suiteId = Buffer.alloc(10)
  suiteId.write('HPKE', 0, 'ascii')
  suiteId.writeUInt16BE(kemId, 4)
  suiteId.writeUInt16BE(kdfId, 6)
  suiteId.writeUInt16BE(aeadId, 8)
  const lExt = (salt, label, ikm) =>
    hkdfExtract(hashAlg, salt, Buffer.concat([Buffer.from('HPKE-v1', 'ascii'), suiteId, Buffer.from(label, 'ascii'), ikm]))
  const lExp = (prk, label, ctx, L) => {
    const lBuf = Buffer.alloc(2)
    lBuf.writeUInt16BE(L, 0)
    return hkdfExpand(hashAlg, prk, Buffer.concat([lBuf, Buffer.from('HPKE-v1', 'ascii'), suiteId, Buffer.from(label, 'ascii'), ctx]), L)
  }
  const ksCtx = Buffer.concat([
    Buffer.from([0x00]),
    lExt(Buffer.alloc(0), 'psk_id_hash', Buffer.alloc(0)),
    lExt(Buffer.alloc(0), 'info_hash', info),
  ])
  const secret = lExt(sharedSecret, 'secret', Buffer.alloc(0))
  const key = lExp(secret, 'key', ksCtx, 32)
  const nonce = lExp(secret, 'base_nonce', ksCtx, 12)
  return aes256GcmOpen(key, nonce, aad, ct)
}

function unpadIso7816(padded) {
  let idx = padded.length - 1
  while (idx >= 0 && padded[idx] === 0x00) idx--
  assert(idx >= 0 && padded[idx] === 0x80, 'missing 0x80 ISO/IEC 7816-4 padding delimiter')
  return padded.subarray(0, idx)
}

// ============================================================================
// 3. Execute Conformance Suite TV-01 .. TV-12
// ============================================================================

// TV-01 & Discovery hash
const localPart = vec.discovery_local_hash.input_address.split('@')[0].replace(/[A-Z]/g, (c) => c.toLowerCase())
assert.equal(sha256(Buffer.from(localPart, 'utf8')).toString('hex'), vec.discovery_local_hash.local_hash_hex)

// TV-02 Negative CBOR & AKP private parameter rejection
assert.throws(() => decodeDeterministicCbor(Buffer.from(vec.negative_vectors.tv02_unsorted_map_cbor_hex, 'hex')))
assert.throws(() => decodeDeterministicCbor(Buffer.from(vec.negative_vectors.tv02_overlong_uint_cbor_hex, 'hex')))
assert.throws(() => validateAkpPublicKey(decodeDeterministicCbor(Buffer.from(vec.negative_vectors.tv02_akp_with_private_key_cbor_hex, 'hex'))))

// TV-05 Negative X-Wing public key checks
validateXwingPublicKey(Buffer.from(vec.keys.bob_xwing_suite1.xwing_pub_b64, 'base64'))
assert.throws(() => validateXwingPublicKey(Buffer.from(vec.negative_vectors.tv05_xwing_coeff_3329_b64, 'base64')))
assert.throws(() => validateXwingPublicKey(Buffer.from(vec.negative_vectors.tv05_xwing_zero_x25519_b64, 'base64')))

// TV-06 & TV-07 Verify PQMailKeyBundle (Tag 18 COSE_Sign1) + tamper rejection
const bundleRaw = Buffer.from(vec.key_bundle.cose_sign1_b64, 'base64')
assert.equal(sha256(bundleRaw).toString('hex'), vec.key_bundle.bundle_sha256_hex)
const bundleTag = decodeDeterministicCbor(bundleRaw)
assert.equal(bundleTag.__tag, 18)
const [bProtBytes, , bPayloadBytes, bSig] = bundleTag.value
const bProt = decodeDeterministicCbor(bProtBytes)
const bundlePayload = decodeDeterministicCbor(bPayloadBytes)
const signingEntries = bundlePayload.get(7)
const ownerEntry = signingEntries.find((e) => e.get(1).equals(bProt.get(4)))
assert(ownerEntry && !ownerEntry.has(5), 'key bundle MUST be signed by an unrestricted owner key')
const ownerKey = validateAkpPublicKey(ownerEntry.get(2))
assert.equal(ownerKey.thumbprint.toString('hex'), vec.keys.alice_signing.kid_hex)
const bSigStruct = encodeDeterministicCbor(['Signature1', bProtBytes, Buffer.from('pqmail/v1/key-bundle', 'utf8'), bPayloadBytes])
assert(verifyCompositeSignature(ownerKey.pub, bSigStruct, bSig), 'TV-06 bundle composite signature failed')
// TV-07 tamper Ed25519 tail byte -> MUST fail even though ML-DSA-65 half is untouched!
const tamperedSig = Buffer.from(bSig)
tamperedSig[tamperedSig.length - 1] ^= 0x01
assert.equal(verifyCompositeSignature(ownerKey.pub, bSigStruct, tamperedSig), false, 'TV-07 Ed25519 tamper not caught')
// TV-07 tamper ML-DSA-65 head byte -> MUST fail even though Ed25519 half is untouched!
const tamperedPqSig = Buffer.from(bSig)
tamperedPqSig[0] ^= 0x01
assert.equal(verifyCompositeSignature(ownerKey.pub, bSigStruct, tamperedPqSig), false, 'TV-07 ML-DSA-65 tamper not caught')

// Helper: Verify a PQMailSignedManifest under Core-only vs AI-enabled mode
function verifySignedManifest(coseBytes, { supportAiExt = false } = {}) {
  const cose = decodeDeterministicCbor(coseBytes)
  assert.equal(cose.__tag, 18)
  const [protBytes, , payloadBytes, sig] = cose.value
  const prot = decodeDeterministicCbor(protBytes)
  const crit = prot.get(2)
  const understoodCrit = new Set([15, 16, ...(supportAiExt ? [-65538] : [])])
  for (const label of crit) {
    assert(understoodCrit.has(label), `unknown critical COSE header: ${label}`)
  }
  const kid = prot.get(4)
  const entry = signingEntries.find((e) => e.get(1).equals(kid))
  assert(entry, 'unknown signer kid')
  if (entry.has(5)) {
    const reqExt = entry.get(5)
    assert(supportAiExt && reqExt === 'urn:pqmail:ext:ai-v1', `restricted signer key rejected: ${reqExt}`)
  }
  if (supportAiExt) {
    const effSubjectKind = prot.has(-65538) ? prot.get(-65538) : 1
    const allowedKind = entry.has(65536) ? entry.get(65536) : 1
    assert.equal(effSubjectKind, allowedKind, 'subject_kind mismatch against allowed_subject_kind')
    if (effSubjectKind !== 1) {
      assert(crit.includes(-65538), 'non-human subject_kind MUST be listed in crit')
    }
  }
  const manifest = decodeDeterministicCbor(payloadBytes)
  assert.equal(prot.get(15).get(1), manifest.get(4).get(1), 'iss != Manifest.from.uri')
  const keyInfo = validateAkpPublicKey(entry.get(2))
  const tbs = encodeDeterministicCbor(['Signature1', protBytes, Buffer.from('pqmail/v1/signed-manifest', 'utf8'), payloadBytes])
  assert(verifyCompositeSignature(keyInfo.pub, tbs, sig), 'manifest signature invalid')
  return manifest
}

// TV-03 & TV-04 Core-only vs PQMail-AI/1 extension verification
const agentValidRaw = Buffer.from(vec.ai_extension.valid_agent_signed_cose_b64, 'base64')
const agentOmitRaw = Buffer.from(vec.ai_extension.invalid_agent_omitted_header_cose_b64, 'base64')
// Core-only client MUST reject agent message (because -65538 is in crit AND key has restricted_to_extension)
assert.throws(() => verifySignedManifest(agentValidRaw, { supportAiExt: false }))
// AI-enabled client accepts valid agent message, and rejects omitted-header impersonation attempt!
verifySignedManifest(agentValidRaw, { supportAiExt: true })
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: true }))
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: false }))

// TV-08 & TV-09 Multi-recipient heterogeneous HPKE (Bob = X-Wing Suite 1, Carol = ML-KEM-1024 Suite 2)
function openEnvelopeAs(envCborBytes, recipientUri, kidHex, kemDecapsFn, hpkeSuiteMeta) {
  const env = decodeDeterministicCbor(envCborBytes)
  assert.equal(env.get(1), 1)
  const msgId = env.get(2)
  const aeadAlg = env.get(3)
  const recipients = env.get(4)
  const rec = recipients.find((r) => r.get(2).toString('hex') === kidHex)
  assert(rec, `recipient kid ${kidHex} not found`)
  const suite = rec.get(1)
  const sharedSecret = kemDecapsFn(rec.get(3))
  const info = encodeDeterministicCbor(['pqmail/v1/recipient-info', suite, recipientUri, msgId, rec.get(2)])
  const aad = encodeDeterministicCbor(['pqmail/v1/recipient-aad', suite, recipientUri, msgId, rec.get(2)])
  const mek = hpkeOpenBase(hpkeSuiteMeta, sharedSecret, info, aad, rec.get(4))
  assert.equal(mek.length, 32)

  const mKey = hkdfExpand('sha256', mek, Buffer.concat([Buffer.from('pqmail/v1/manifest-key', 'ascii'), msgId]), 32)
  const mNonce = hkdfExpand('sha256', mek, Buffer.concat([Buffer.from('pqmail/v1/manifest-nonce', 'ascii'), msgId]), 12)
  const mAad = encodeDeterministicCbor(['pqmail/v1/manifest', aeadAlg, msgId])
  const padded = aes256GcmOpen(mKey, mNonce, mAad, env.get(5))
  const signedBytes = unpadIso7816(padded)
  const manifest = verifySignedManifest(signedBytes, { supportAiExt: false })
  assert(manifest.get(2).equals(msgId), 'Manifest.msg_id != Envelope.msg_id')

  // Recipient Intent Check (Section 3.3)
  if (manifest.has(7)) {
    assert.equal(recipients.length, 1, 'isolated Bcc envelope MUST have exactly 1 recipient')
    assert.equal(manifest.get(7).get(1), recipientUri, 'Bcc recipient URI mismatch')
  } else {
    const visible = [...manifest.get(5), ...(manifest.get(6) ?? [])].map((m) => m.get(1))
    assert(visible.includes(recipientUri), 'surreptitious forwarding / recipient intent mismatch')
  }
  return { mek, manifest, paddedLen: padded.length }
}

const mainEnvRaw = Buffer.from(vec.main_message.envelope_cbor_b64, 'base64')
const bobPub = Buffer.from(vec.keys.bob_xwing_suite1.xwing_pub_b64, 'base64')
const bobRes = openEnvelopeAs(
  mainEnvRaw,
  'mailto:bob@provider-b.example',
  vec.keys.bob_xwing_suite1.kid_hex,
  (enc) => xwingDecapsOpenSSL(Buffer.from(vec.keys.bob_xwing_suite1.raw_xwing_seed_hex, 'hex'), bobPub.subarray(1184, 1216), enc),
  { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' },
)
const carolRes = openEnvelopeAs(
  mainEnvRaw,
  'mailto:carol@gov.example',
  vec.keys.carol_mlkem1024_suite2.kid_hex,
  (enc) => mlkem1024DecapsOpenSSL(Buffer.from(vec.keys.carol_mlkem1024_suite2.mlkem1024_seed_hex, 'hex'), enc),
  { kemId: 0x0042, kdfId: 0x0002, aeadId: 0x0002, hashAlg: 'sha384' },
)
assert(bobRes.mek.equals(carolRes.mek), 'Bob (X-Wing) and Carol (ML-KEM-1024) MUST recover identical MEK')
assert.equal(bobRes.paddedLen, 8192)

// TV-09 Context transplant & padding edge checks
assert.throws(() =>
  openEnvelopeAs(
    mainEnvRaw,
    'mailto:mallory@evil.example', // wrong recipient URI in HPKE info/aad!
    vec.keys.bob_xwing_suite1.kid_hex,
    (enc) => xwingDecapsOpenSSL(Buffer.from(vec.keys.bob_xwing_suite1.raw_xwing_seed_hex, 'hex'), bobPub.subarray(1184, 1216), enc),
    { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' },
  ),
)
assert.throws(() => unpadIso7816(Buffer.alloc(1024, 0x00))) // missing 0x80 delimiter
const edge999 = Buffer.concat([Buffer.alloc(999, 0xab), Buffer.from([0x80]), Buffer.alloc(24, 0x00)])
assert.equal(edge999.length, 1024)
assert.equal(sha256(edge999).toString('hex'), vec.padding_edge_case.padded_sha256_hex)
assert.equal(unpadIso7816(edge999).length, 999)

// TV-10 Isolated Bcc positive vs Surreptitious Forwarding negative
const charliePub = Buffer.from(vec.keys.charlie_xwing_suite1.xwing_pub_b64, 'base64')
const charlieDecap = (enc) =>
  xwingDecapsOpenSSL(Buffer.from(vec.keys.charlie_xwing_suite1.raw_xwing_seed_hex, 'hex'), charliePub.subarray(1184, 1216), enc)

openEnvelopeAs(
  Buffer.from(vec.bcc_isolated_message.envelope_cbor_b64, 'base64'),
  'mailto:charlie@audit.example',
  vec.keys.charlie_xwing_suite1.kid_hex,
  charlieDecap,
  { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' },
)
assert.throws(
  () =>
    openEnvelopeAs(
      Buffer.from(vec.negative_vectors.tv10_surreptitious_forward_envelope_b64, 'base64'),
      'mailto:charlie@audit.example',
      vec.keys.charlie_xwing_suite1.kid_hex,
      charlieDecap,
      { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' },
    ),
  /surreptitious forwarding/,
)

// TV-11 Streaming AEAD chunks + RFC 6962 binary Merkle tree (3 chunks, odd-leaf promotion)
function verifyChunkStream(chunks, { streamId, blobKey, chunkSize, expectedMerkleHex, expectedPlainShaHex }) {
  assert(chunks.length >= 1)
  let level = chunks.map((c) => sha256(Buffer.concat([Buffer.from([0x00]), c])))
  while (level.length > 1) {
    const next = []
    for (let i = 0; i < level.length; i += 2) {
      next.push(i + 1 < level.length ? sha256(Buffer.concat([Buffer.from([0x01]), level[i], level[i + 1]])) : level[i])
    }
    level = next
  }
  assert.equal(level[0].toString('hex'), expectedMerkleHex, 'RFC 6962 Merkle root mismatch')

  const cKey = hkdfExpand('sha256', blobKey, Buffer.concat([Buffer.from('pqmail/v1/chunk-key', 'ascii'), streamId]), 32)
  const cNoncePre = hkdfExpand('sha256', blobKey, Buffer.concat([Buffer.from('pqmail/v1/chunk-nonce', 'ascii'), streamId]), 8)
  const plainParts = chunks.map((ct, idx) => {
    const isLast = idx === chunks.length - 1
    const idxBe = Buffer.alloc(4)
    idxBe.writeUInt32BE(idx, 0)
    const pt = aes256GcmOpen(cKey, Buffer.concat([cNoncePre, idxBe]), encodeDeterministicCbor(['pqmail/v1/chunk', 3, streamId, idx, isLast]), ct)
    if (!isLast) assert.equal(pt.length, chunkSize, 'non-final chunk length != chunk_size')
    else if (chunks.length > 1) assert(pt.length >= 1 && pt.length <= chunkSize, 'empty trailing chunk forbidden when chunk_count > 1')
    return pt
  })
  const fullPlain = Buffer.concat(plainParts)
  assert.equal(sha256(fullPlain).toString('hex'), expectedPlainShaHex)
}

const cs = vec.chunk_stream
const csChunks = cs.chunks_b64.map((b) => Buffer.from(b, 'base64'))
verifyChunkStream(csChunks, {
  streamId: Buffer.from(cs.stream_id_hex, 'hex'),
  blobKey: Buffer.from(cs.blob_key_hex, 'hex'),
  chunkSize: cs.chunk_size,
  expectedMerkleHex: cs.ciphertext_merkle_root_hex,
  expectedPlainShaHex: cs.plaintext_sha256_hex,
})
// Negative TV-11: swap chunk 0 & chunk 1 or truncate last chunk -> MUST fail!
assert.throws(() =>
  verifyChunkStream([csChunks[1], csChunks[0], csChunks[2]], {
    streamId: Buffer.from(cs.stream_id_hex, 'hex'),
    blobKey: Buffer.from(cs.blob_key_hex, 'hex'),
    chunkSize: cs.chunk_size,
    expectedMerkleHex: cs.ciphertext_merkle_root_hex,
    expectedPlainShaHex: cs.plaintext_sha256_hex,
  }),
)
assert.throws(() =>
  verifyChunkStream(csChunks.slice(0, 2), {
    streamId: Buffer.from(cs.stream_id_hex, 'hex'),
    blobKey: Buffer.from(cs.blob_key_hex, 'hex'),
    chunkSize: cs.chunk_size,
    expectedMerkleHex: cs.ciphertext_merkle_root_hex,
    expectedPlainShaHex: cs.plaintext_sha256_hex,
  }),
)

// TV-12 RFC 1847 PQMail-over-SMTP two-part verification & outer-From spoofing check
function parseVerifyPqmailSmtp(rawEml) {
  const [rawHeaders, rawBody] = rawEml.split('\r\n\r\n', 2)
  const bodyRest = rawEml.slice(rawHeaders.length + 4)
  assert(rawHeaders.includes('Subject: ...'), 'outer Subject MUST be neutral placeholder')
  assert(!/^Bcc:/im.test(rawHeaders), 'outer Bcc MUST NOT be present')
  const ctMatch = rawHeaders.match(/Content-Type:\s*multipart\/encrypted;\s*protocol="([^"]+)";\s*boundary="([^"]+)"/i)
  assert(ctMatch && ctMatch[1] === 'application/pqmail-encrypted')
  const boundary = `--${ctMatch[2]}`
  const parts = bodyRest.split(boundary).slice(1, -1).map((p) => p.replace(/^\r\n/, '').replace(/\r\n$/, ''))
  assert.equal(parts.length, 2, 'RFC 1847 multipart/encrypted MUST have exactly 2 body parts')
  assert(parts[0].includes('Content-Type: application/pqmail-encrypted') && parts[0].includes('Version: 1'))
  assert(parts[1].includes('Content-Type: application/octet-stream'))
  const b64Payload = parts[1].split('\r\n\r\n')[1].replace(/\s+/g, '')
  const envBytes = Buffer.from(b64Payload, 'base64')
  const { manifest } = openEnvelopeAs(
    envBytes,
    'mailto:bob@provider-b.example',
    vec.keys.bob_xwing_suite1.kid_hex,
    (enc) => xwingDecapsOpenSSL(Buffer.from(vec.keys.bob_xwing_suite1.raw_xwing_seed_hex, 'hex'), bobPub.subarray(1184, 1216), enc),
    { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' },
  )
  const outerFromMatch = rawHeaders.match(/^From:.*<([^>]+)>/im)
  assert.equal(`mailto:${outerFromMatch[1].toLowerCase()}`, manifest.get(4).get(1), 'outer From spoofing detected')
}

parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml)
assert.throws(
  () => parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml.replace('alice@provider-a.example', 'ceo@spoofed.example')),
  /outer From spoofing/,
)

console.log('Verified all 12 PQMail/1 v0.2 positive & negative conformance test groups (OpenSSL 4.1 clean-room verifier).')
