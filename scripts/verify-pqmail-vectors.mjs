// Zero-dependency conformance verifier for PQMail/1 (Draft v0.3).
// Uses only Node.js built-in modules (`node:crypto`, backed by OpenSSL with
// ML-KEM and ML-DSA support) and its own strict RFC 8949 Core Deterministic
// CBOR codec. It shares no code with scripts/gen-pqmail-vectors.mjs.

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
assert.equal(vec.spec_version, '0.3')

const sha256 = (b) => createHash('sha256').update(b).digest()
const sha512 = (b) => createHash('sha512').update(b).digest()
const fromB64 = (s) => Buffer.from(s, 'base64')
const fromHex = (s) => Buffer.from(s, 'hex')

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
      return new TextDecoder('utf-8', { fatal: true }).decode(slice)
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
        map.set(k, readItem(depth + 1))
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
// 2. Cryptographic & Public-Key Validators (node:crypto / OpenSSL)
// ============================================================================

function validateMlkemCoeffs(polyBytes) {
  assert.equal(polyBytes.length % 3, 0)
  for (let i = 0; i < polyBytes.length; i += 3) {
    const c0 = polyBytes[i] | ((polyBytes[i + 1] & 0x0f) << 8)
    const c1 = (polyBytes[i + 1] >> 4) | (polyBytes[i + 2] << 4)
    assert(c0 < 3329 && c1 < 3329, 'FIPS 203 modulus check failed: coeff >= 3329')
  }
}

const COMP_ALG = -65550
const XWING_ALG = -65551
const MLKEM1024_ALG = -65552

// FIPS 203 Section 7.2 encapsulation key check (the ML-KEM part of an X-Wing key).
function validateEncryptionPublicKey(alg, pub) {
  if (alg === XWING_ALG) {
    assert.equal(pub.length, 1216, 'invalid X-Wing public key length')
    validateMlkemCoeffs(pub.subarray(0, 1152))
  } else {
    assert.equal(alg, MLKEM1024_ALG, `unsupported encryption key alg ${alg}`)
    assert.equal(pub.length, 1568, 'invalid ML-KEM-1024 public key length')
    validateMlkemCoeffs(pub.subarray(0, 1536))
  }
}

// AKP public key: exactly {1: 7, 3: alg, -1: pub}; kid = SHA-256 of its deterministic encoding.
function validateAkpPublicKey(coseKeyMap) {
  assert(coseKeyMap instanceof Map)
  assert(!coseKeyMap.has(-2), 'private parameter -2 (priv) MUST be rejected')
  assert.deepEqual([...coseKeyMap.keys()].sort(), [-1, 1, 3].sort(), 'AKP public key MUST be exactly {1, 3, -1}')
  assert.equal(coseKeyMap.get(1), 7, 'expected AKP kty=7')
  const alg = coseKeyMap.get(3)
  const pub = coseKeyMap.get(-1)
  assert(typeof alg === 'number' && Buffer.isBuffer(pub))
  return { alg, pub, kid: sha256(encodeDeterministicCbor(coseKeyMap)) }
}

const COMP_PREFIX = Buffer.from('CompositeAlgorithmSignatures2025', 'ascii')
const COMP_LABEL = Buffer.from('COMPSIG-MLDSA65-Ed25519-SHA512', 'ascii')
const MLDSA65_SPKI_PREFIX = fromHex('308207b2300b0609608648016503040312038207a100')
const ED25519_SPKI_PREFIX = fromHex('302a300506032b6570032100')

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

const expandSha256 = (prk, label, ctx, length) => hkdfExpand('sha256', prk, Buffer.concat([Buffer.from(label, 'ascii'), ctx]), length)

function xwingDecapsOpenSSL(rawSeed32, enc1120) {
  assert.equal(enc1120.length, 1120)
  const expanded = oneshotHash('shake256', rawSeed32, { outputLength: 96, outputEncoding: 'buffer' })
  const mlkemSk = createPrivateKey({
    key: Buffer.concat([fromHex('3054020100300b060960864801650304040204428040'), expanded.subarray(0, 64)]),
    format: 'der',
    type: 'pkcs8',
  })
  const x25519Sk = createPrivateKey({
    key: Buffer.concat([fromHex('302e020100300506032b656e04220420'), expanded.subarray(64, 96)]),
    format: 'der',
    type: 'pkcs8',
  })
  const pkX = createPublicKey(x25519Sk).export({ format: 'der', type: 'spki' }).subarray(-32)
  const ctM = enc1120.subarray(0, 1088)
  const ctX = enc1120.subarray(1088, 1120)
  const ssM = decapsulate(mlkemSk, ctM)
  const ctXPub = createPublicKey({
    key: Buffer.concat([fromHex('302a300506032b656e032100'), ctX]),
    format: 'der',
    type: 'spki',
  })
  const ssX = diffieHellman({ privateKey: x25519Sk, publicKey: ctXPub })
  return createHash('sha3-256')
    .update(Buffer.concat([ssM, ssX, ctX, pkX, Buffer.from([0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c])]))
    .digest()
}

function mlkem1024DecapsOpenSSL(seed64, enc1568) {
  assert.equal(enc1568.length, 1568)
  const mlkemSk = createPrivateKey({
    key: Buffer.concat([fromHex('3054020100300b060960864801650304040304428040'), seed64]),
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

const HPKE_SUITES = new Map([
  [XWING_ALG, { kemId: 0x647a, kdfId: 0x0001, aeadId: 0x0002, hashAlg: 'sha256' }],
  [MLKEM1024_ALG, { kemId: 0x0042, kdfId: 0x0002, aeadId: 0x0002, hashAlg: 'sha384' }],
])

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
    const info = Buffer.concat([lBuf, Buffer.from('HPKE-v1', 'ascii'), suiteId, Buffer.from(label, 'ascii'), ctx])
    return hkdfExpand(hashAlg, prk, info, L)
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

const nv = vec.negative_vectors

// TV-01 Discovery hash
const localPart = vec.discovery_local_hash.input_address.split('@')[0].replace(/[A-Z]/g, (c) => c.toLowerCase())
assert.equal(sha256(Buffer.from(localPart, 'utf8')).toString('hex'), vec.discovery_local_hash.local_hash_hex)

// TV-02 Negative CBOR & AKP rejection
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_unsorted_map_cbor_hex)), /map key order/)
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_overlong_uint_cbor_hex)), /non-shortest/)
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_trailing_bytes_cbor_hex)), /trailing/)
assert.throws(() => validateAkpPublicKey(decodeDeterministicCbor(fromHex(nv.tv02_akp_with_private_key_cbor_hex))), /-2/)
assert.throws(() => validateAkpPublicKey(decodeDeterministicCbor(fromHex(nv.tv02_akp_with_kid_cbor_hex))), /exactly/)

// TV-05 Public key checks
const keys = vec.keys
for (const name of ['alice_xwing', 'bob_xwing', 'charlie_xwing']) {
  validateEncryptionPublicKey(XWING_ALG, fromB64(keys[name].public_key_b64))
}
validateEncryptionPublicKey(MLKEM1024_ALG, fromB64(keys.carol_mlkem1024.public_key_b64))
assert.throws(() => validateEncryptionPublicKey(XWING_ALG, fromB64(nv.tv05_xwing_coeff_3329_b64)), /modulus/)

// TV-06 & TV-07 Verify PQMailKeyBundle (Tag 18 COSE_Sign1) + tamper rejection
function verifyKeyBundle(coseBytes) {
  const tag = decodeDeterministicCbor(coseBytes)
  assert.equal(tag.__tag, 18)
  const [protBytes, , payloadBytes, sig] = tag.value
  const prot = decodeDeterministicCbor(protBytes)
  assert.equal(prot.get(1), COMP_ALG)
  assert.equal(prot.get(16), 'application/pqmail-key-bundle+cose;v=1')
  const payload = decodeDeterministicCbor(payloadBytes)
  const address = payload.get(2)
  assert.equal(prot.get(15).get(1), address, 'bundle iss != address')
  assert(payload.get(5) > payload.get(4), 'bundle expires_at MUST be after issued_at')
  for (const key of payload.get(6)) {
    const { alg, pub } = validateAkpPublicKey(key)
    validateEncryptionPublicKey(alg, pub)
  }
  const signing = payload.get(7).map((entry) => ({ entry, ...validateAkpPublicKey(entry.get(1)) }))
  const owner = signing.find((e) => e.kid.equals(prot.get(4)))
  assert(owner && !owner.entry.has(4), 'key bundle MUST be signed by an unrestricted signing key')
  const tbs = (externalAad) => encodeDeterministicCbor(['Signature1', protBytes, Buffer.from(externalAad, 'utf8'), payloadBytes])
  assert(verifyCompositeSignature(owner.pub, tbs('pqmail/v1/key-bundle'), sig), 'bundle signature invalid')
  return { address, payloadBytes, signing, owner, sig, tbs }
}

const bundle = verifyKeyBundle(fromB64(vec.key_bundle.cose_sign1_b64))
assert.equal(bundle.payloadBytes.toString('base64'), vec.key_bundle.payload_cbor_b64)
assert.equal(sha256(bundle.payloadBytes).toString('hex'), vec.key_bundle.payload_sha256_hex) // a successor's prev_bundle_hash
assert.equal(bundle.address, vec.discovery_local_hash.canonical_address)
assert.equal(bundle.owner.kid.toString('hex'), keys.alice_signing.kid_hex)
const bundleAddress = bundle.address
const signingEntries = bundle.signing
const ownerEntry = bundle.owner
const bSig = bundle.sig
const bundleTbs = bundle.tbs
const bSigStruct = bundleTbs('pqmail/v1/key-bundle')
// TV-04 a restricted (agent) key MUST NOT sign a key bundle, even with a valid signature
const byAgent = fromB64(nv.tv04_bundle_signed_by_restricted_key_b64)
assert.throws(() => verifyKeyBundle(byAgent), /unrestricted signing key/)
// TV-07 tamper Ed25519 tail byte -> MUST fail even though ML-DSA-65 half is untouched!
const tamperedSig = Buffer.from(bSig)
tamperedSig[tamperedSig.length - 1] ^= 0x01
assert.equal(verifyCompositeSignature(ownerEntry.pub, bSigStruct, tamperedSig), false, 'TV-07 Ed25519 tamper not caught')
// TV-07 tamper ML-DSA-65 head byte -> MUST fail even though Ed25519 half is untouched!
const tamperedPqSig = Buffer.from(bSig)
tamperedPqSig[0] ^= 0x01
assert.equal(verifyCompositeSignature(ownerEntry.pub, bSigStruct, tamperedPqSig), false, 'TV-07 ML-DSA-65 tamper not caught')
// TV-07 a bundle signature MUST NOT verify as a signed manifest (external_aad domain separation)
const crossTypeTbs = bundleTbs('pqmail/v1/signed-manifest')
assert.equal(verifyCompositeSignature(ownerEntry.pub, crossTypeTbs, bSig), false, 'TV-07 external_aad not bound')

// Helper: Verify a PQMailSignedManifest under Core-only vs AI-enabled mode
function verifySignedManifest(coseBytes, { supportAiExt = false } = {}) {
  const cose = decodeDeterministicCbor(coseBytes)
  assert.equal(cose.__tag, 18)
  const [protBytes, , payloadBytes, sig] = cose.value
  const prot = decodeDeterministicCbor(protBytes)
  const crit = prot.get(2)
  assert(crit.includes(15) && crit.includes(16), 'crit MUST include 15 and 16')
  const understoodCrit = new Set([15, 16, ...(supportAiExt ? [-65538] : [])])
  for (const label of crit) {
    assert(understoodCrit.has(label), `unknown critical COSE header: ${label}`)
  }
  assert.equal(prot.get(1), COMP_ALG)
  assert.equal(prot.get(16), 'application/pqmail-signed+cose;v=1')
  const signer = signingEntries.find((e) => e.kid.equals(prot.get(4)))
  assert(signer, 'unknown signer kid')
  const entry = signer.entry
  if (entry.has(4)) {
    const reqExt = entry.get(4)
    assert(supportAiExt && reqExt === 'urn:pqmail:ext:ai-v1', `restricted signer key rejected: ${reqExt}`)
    assert([2, 3].includes(entry.get(65536)), 'restricted AI key without allowed_subject_kind')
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
  assert.equal(prot.get(15).get(1), bundleAddress, 'iss != sender bundle address')
  const tbs = encodeDeterministicCbor(['Signature1', protBytes, Buffer.from('pqmail/v1/signed-manifest', 'utf8'), payloadBytes])
  assert(verifyCompositeSignature(signer.pub, tbs, sig), 'manifest signature invalid')
  return manifest
}

// TV-03 & TV-04 Core-only vs PQMail-AI/1 extension verification
const agentValidRaw = fromB64(vec.ai_extension.valid_agent_signed_cose_b64)
const agentOmitRaw = fromB64(vec.ai_extension.invalid_agent_omitted_header_cose_b64)
const unknownCritRaw = fromB64(nv.tv04_unknown_crit_cose_b64)
// TV-03 the main manifest carries an unknown non-critical unprotected header and an ext-key field
const mainManifest = verifySignedManifest(fromB64(vec.main_message.signed_manifest_cose_b64))
assert(mainManifest.has(65536))
assert(decodeDeterministicCbor(fromB64(vec.main_message.signed_manifest_cose_b64)).value[1].has(999))
assert.equal(encodeDeterministicCbor(mainManifest).toString('base64'), vec.main_message.manifest_cbor_b64)
// TV-04 an unknown crit header is rejected even on a validly signed owner message
assert.throws(() => verifySignedManifest(unknownCritRaw, { supportAiExt: false }), /unknown critical COSE header: -65599/)
assert.throws(() => verifySignedManifest(unknownCritRaw, { supportAiExt: true }), /unknown critical COSE header: -65599/)
// TV-04 a Core-only client MUST reject agent messages (-65538 in crit, and the key is restricted)
assert.throws(() => verifySignedManifest(agentValidRaw, { supportAiExt: false }), /unknown critical COSE header: -65538/)
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: false }), /restricted signer key rejected/)
// An AI-enabled client accepts the valid agent message and rejects the omitted-header impersonation attempt
verifySignedManifest(agentValidRaw, { supportAiExt: true })
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: true }), /subject_kind mismatch/)

// TV-08 .. TV-10 Envelopes. A recipient knows its address, its key and how to decapsulate.
const recipients = {
  bob: { address: 'mailto:bob@provider-b.example', key: keys.bob_xwing, alg: XWING_ALG },
  carol: { address: 'mailto:carol@gov.example', key: keys.carol_mlkem1024, alg: MLKEM1024_ALG },
  charlie: { address: 'mailto:charlie@audit.example', key: keys.charlie_xwing, alg: XWING_ALG },
}
const decap = (r, enc) =>
  r.alg === XWING_ALG
    ? xwingDecapsOpenSSL(fromHex(r.key.xwing_seed_hex), enc)
    : mlkem1024DecapsOpenSSL(fromHex(r.key.mlkem1024_seed_hex), enc)

function openEnvelopeAs(envCborBytes, r, address = r.address) {
  const env = decodeDeterministicCbor(envCborBytes)
  assert.equal(env.get(1), 1)
  const msgId = env.get(2)
  const aeadAlg = env.get(3)
  const kid = fromHex(r.key.kid_hex)
  const rec = env.get(4).find((e) => e.get(1).equals(kid))
  assert(rec, `recipient kid ${r.key.kid_hex} not found`)
  const info = encodeDeterministicCbor(['pqmail/v1/recipient', address, msgId, kid])
  const mek = hpkeOpenBase(HPKE_SUITES.get(r.alg), decap(r, rec.get(2)), info, Buffer.alloc(0), rec.get(3))
  assert.equal(mek.length, 32)
  const commitment = expandSha256(mek, 'pqmail/v1/commitment', msgId, 32)
  assert(commitment.equals(env.get(5)), 'MEK commitment mismatch')

  const mKey = expandSha256(mek, 'pqmail/v1/manifest-key', msgId, 32)
  const mNonce = expandSha256(mek, 'pqmail/v1/manifest-nonce', msgId, 12)
  const mAad = encodeDeterministicCbor(['pqmail/v1/manifest', aeadAlg, msgId])
  const padded = aes256GcmOpen(mKey, mNonce, mAad, env.get(6))
  const signedBytes = unpadIso7816(padded)
  const manifest = verifySignedManifest(signedBytes, { supportAiExt: false })
  assert(manifest.get(2).equals(msgId), 'Manifest.msg_id != Envelope.msg_id')

  // Recipient intent check (Section 3.3)
  if (manifest.has(7)) {
    assert.equal(manifest.get(7).get(1), address, 'surreptitious forwarding / Bcc recipient mismatch')
  } else {
    const visible = [...manifest.get(5), ...(manifest.get(6) ?? [])].map((m) => m.get(1))
    assert(visible.includes(address) || manifest.get(4).get(1) === address, 'surreptitious forwarding / recipient intent mismatch')
  }
  return { mek, commitment, manifest, signedBytes, paddedLen: padded.length }
}

// TV-08 Bob (X-Wing) and Carol (ML-KEM-1024) share one envelope
const mainEnvRaw = fromB64(vec.main_message.envelope_cbor_b64)
const bobRes = openEnvelopeAs(mainEnvRaw, recipients.bob)
const carolRes = openEnvelopeAs(mainEnvRaw, recipients.carol)
assert(bobRes.mek.equals(carolRes.mek), 'Bob (X-Wing) and Carol (ML-KEM-1024) MUST recover identical MEK')
assert.equal(bobRes.mek.toString('hex'), vec.main_message.mek_hex)
assert.equal(bobRes.commitment.toString('hex'), vec.main_message.commitment_hex)
assert.equal(bobRes.signedBytes.toString('base64'), vec.main_message.signed_manifest_cose_b64)
assert.equal(bobRes.paddedLen, vec.main_message.padded_bucket_bytes)

// TV-09 Context transplant, commitment & padding edge checks
assert.throws(() => openEnvelopeAs(mainEnvRaw, recipients.bob, 'mailto:mallory@evil.example')) // wrong address in HPKE info
const transplanted = decodeDeterministicCbor(mainEnvRaw)
transplanted.set(2, fromHex(vec.bcc_message.msg_id_hex))
assert.throws(() => openEnvelopeAs(encodeDeterministicCbor(transplanted), recipients.bob)) // entry moved to another msg_id
assert.throws(() => openEnvelopeAs(fromB64(nv.tv09_bad_commitment_envelope_b64), recipients.bob), /commitment/)
// A recipient re-seals the signed manifest under a new msg_id: HPKE, commitment and signature pass.
assert.throws(() => openEnvelopeAs(fromB64(nv.tv09_resealed_manifest_envelope_b64), recipients.carol), /msg_id/)
assert.throws(() => unpadIso7816(Buffer.alloc(1024, 0x00)), /0x80/) // missing 0x80 delimiter
const edge999 = Buffer.concat([Buffer.alloc(999, 0xab), Buffer.from([0x80]), Buffer.alloc(24, 0x00)])
assert.equal(edge999.length, vec.padding_edge_case.bucket_len)
assert.equal(sha256(edge999).toString('hex'), vec.padding_edge_case.padded_sha256_hex)
assert.equal(unpadIso7816(edge999).length, vec.padding_edge_case.input_len)

// TV-10 Isolated Bcc positive vs surreptitious forwarding negatives
const bccRes = openEnvelopeAs(fromB64(vec.bcc_message.envelope_cbor_b64), recipients.charlie)
assert.equal(bccRes.signedBytes.toString('base64'), vec.bcc_message.signed_manifest_cose_b64)
assert.equal(bccRes.manifest.get(3), mainManifest.get(3), 'Bcc copy keeps the RFC 5322 Message-ID')
// Bob (a To recipient) re-wraps the main MEK for Charlie.
assert.throws(() => openEnvelopeAs(fromB64(nv.tv10_surreptitious_forward_envelope_b64), recipients.charlie), /recipient intent/)
// Charlie (Bcc) re-wraps the Bcc MEK for Bob: HPKE and signature verify, the intent check fails.
assert.throws(() => openEnvelopeAs(fromB64(nv.tv10_bcc_forward_envelope_b64), recipients.bob), /Bcc recipient mismatch/)

// TV-11 Chunked AEAD stream with derived chunk count and whole-ciphertext hash
function openBlob(ciphertext, ref) {
  const [streamId, aeadAlg, blobKey, chunkSize, plaintextSize, ciphertextSha256] = [1, 2, 3, 4, 5, 6].map((k) => ref.get(k))
  assert.equal(aeadAlg, 3)
  const n = Math.max(1, Math.ceil(plaintextSize / chunkSize))
  assert.equal(ciphertext.length, plaintextSize + 16 * n, 'blob ciphertext length mismatch')
  assert(sha256(ciphertext).equals(ciphertextSha256), 'blob ciphertext_sha256 mismatch')
  const key = expandSha256(blobKey, 'pqmail/v1/chunk-key', streamId, 32)
  const noncePrefix = expandSha256(blobKey, 'pqmail/v1/chunk-nonce', streamId, 8)
  const parts = []
  for (let i = 0; i < n; i++) {
    const idx = Buffer.alloc(4)
    idx.writeUInt32BE(i, 0)
    const ct = ciphertext.subarray(i * (chunkSize + 16), Math.min((i + 1) * (chunkSize + 16), ciphertext.length))
    const aad = encodeDeterministicCbor(['pqmail/v1/chunk', aeadAlg, streamId, i, i === n - 1])
    parts.push(aes256GcmOpen(key, Buffer.concat([noncePrefix, idx]), aad, ct))
  }
  return Buffer.concat(parts)
}

const cs = vec.chunk_stream
const pdfRef = mainManifest.get(17).find((p) => p.get(5) instanceof Map).get(5)
assert.equal(pdfRef.get(1).toString('hex'), cs.stream_id_hex)
assert.equal(pdfRef.get(3).toString('hex'), cs.blob_key_hex)
assert.equal(pdfRef.get(4), cs.chunk_size)
assert.equal(pdfRef.get(5), cs.plaintext_size)
assert.equal(pdfRef.get(6).toString('hex'), cs.ciphertext_sha256_hex)
const csCiphertext = fromB64(cs.ciphertext_b64)
const pdf = openBlob(csCiphertext, pdfRef)
assert.equal(sha256(pdf).toString('hex'), cs.plaintext_sha256_hex)
// Negative TV-11: swap chunk 0 & 1, or truncate -> MUST fail
const step = cs.chunk_size + 16
const swapped = Buffer.concat([csCiphertext.subarray(step, 2 * step), csCiphertext.subarray(0, step), csCiphertext.subarray(2 * step)])
assert.throws(() => openBlob(swapped, pdfRef), /ciphertext_sha256/)
assert.throws(() => openBlob(csCiphertext.subarray(0, 2 * step), pdfRef), /length/)
// Negative TV-11: two full chunks plus an extra empty final chunk is rejected even when the signed hash matches it
const extra = nv.tv11_extra_empty_chunk
const extraCiphertext = Buffer.concat([csCiphertext.subarray(0, 2 * step), fromB64(extra.final_chunk_b64)])
assert.equal(sha256(extraCiphertext).toString('hex'), extra.ciphertext_sha256_hex)
const extraRef = new Map([...pdfRef, [5, extra.plaintext_size], [6, fromHex(extra.ciphertext_sha256_hex)]])
assert.throws(() => openBlob(extraCiphertext, extraRef), /length/)

// TV-12 RFC 1847 PQMail-over-SMTP two-part verification & outer-From spoofing check
function parseVerifyPqmailSmtp(rawEml) {
  const rawHeaders = rawEml.split('\r\n\r\n', 1)[0]
  const bodyRest = rawEml.slice(rawHeaders.length + 4)
  assert(rawHeaders.includes('Subject: ...'), 'outer Subject MUST be neutral placeholder')
  assert(!/^(Bcc|In-Reply-To|References):/im.test(rawHeaders), 'outer Bcc / In-Reply-To / References MUST NOT be present')
  const ctMatch = rawHeaders.match(/Content-Type:\s*multipart\/encrypted;\s*protocol="([^"]+)";\s*boundary="([^"]+)"/i)
  assert(ctMatch && ctMatch[1] === 'application/pqmail-encrypted')
  const boundary = `--${ctMatch[2]}`
  const parts = bodyRest.split(boundary).slice(1, -1).map((p) => p.replace(/^\r\n/, '').replace(/\r\n$/, ''))
  assert.equal(parts.length, 2, 'RFC 1847 multipart/encrypted MUST have exactly 2 body parts')
  assert(parts[0].includes('Content-Type: application/pqmail-encrypted') && parts[0].includes('Version: 1'))
  assert(parts[1].includes('Content-Type: application/octet-stream'))
  const b64Payload = parts[1].split('\r\n\r\n')[1].replace(/\s+/g, '')
  const { manifest } = openEnvelopeAs(fromB64(b64Payload), recipients.bob)
  const outerFromMatch = rawHeaders.match(/^From:.*<([^>]+)>/im)
  assert.equal(`mailto:${outerFromMatch[1].toLowerCase()}`, manifest.get(4).get(1), 'outer From spoofing detected')
}

parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml)
assert.throws(
  () => parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml.replace('alice@provider-a.example', 'ceo@spoofed.example')),
  /outer From spoofing/,
)

console.log(
  `Verified all 12 PQMail/1 v0.3 conformance test groups (Node.js ${process.versions.node}, OpenSSL ${process.versions.openssl}).`,
)
