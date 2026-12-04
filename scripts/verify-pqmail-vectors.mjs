// Zero-dependency conformance vector verifier for PQMail/1 (Draft v0.5).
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
import { domainToASCII } from 'node:url'

const profile = process.argv[2]?.match(/^--(profile-[bc])$/)?.[1]
assert(process.argv.length <= (profile ? 4 : 3) && (profile || !process.argv[2]?.startsWith('--')), 'invalid vector arguments')
const inputPath = process.argv[profile ? 3 : 2] ?? new URL(`../tests/vectors/pqmail-v1/${profile ?? 'pqmail-v1'}.vectors.json`, import.meta.url)
const vec = JSON.parse(readFileSync(inputPath, 'utf8'))

const sha256 = (b) => createHash('sha256').update(b).digest()
const sha512 = (b) => createHash('sha512').update(b).digest()
const fromB64 = (s) => Buffer.from(s, 'base64')
const fromHex = (s) => Buffer.from(s, 'hex')
const MAX_CLOCK_SKEW = 300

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
      return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(slice)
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
      const n = readUintArg(ai)
      const tag = n <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(n) : n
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

const P25519 = (1n << 255n) - 19n
// All Curve25519 u-coordinates (mod 2^255-19) of order <= 8 that yield an all-zero X25519 shared secret (RFC 7748 Section 6.1).
const SMALL_ORDER_X25519_U = new Set([
  0n,
  1n,
  325606250916557431795983626356110631294008115727848805560023387167927233504n,
  39382357235489614581723060781553021112529911719440698176882885853963445705823n,
  P25519 - 1n,
])

function validateX25519Public(raw32) {
  assert.equal(raw32.length, 32)
  const le = BigInt('0x' + Buffer.from(raw32).reverse().toString('hex'))
  const u = (le & ((1n << 255n) - 1n)) % P25519
  assert(!SMALL_ORDER_X25519_U.has(u), 'zero or low-order X25519 public key component')
}

const COMP_ALG = -65550
const XWING_ALG = -65551
const MLKEM1024_ALG = -65552

function validateEncryptionPublicKey(alg, pub) {
  if (alg === XWING_ALG) {
    assert.equal(pub.length, 1216, 'invalid X-Wing public key length')
    validateMlkemCoeffs(pub.subarray(0, 1152))
    validateX25519Public(pub.subarray(1184, 1216))
  } else {
    assert.equal(alg, MLKEM1024_ALG, `unsupported encryption key alg ${alg}`)
    assert.equal(pub.length, 1568, 'invalid ML-KEM-1024 public key length')
    validateMlkemCoeffs(pub.subarray(0, 1536))
  }
}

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
const MLDSA87_SPKI_PREFIX = fromHex('30820a32300b060960864801650304031303820a2100')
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

const signingSizes = new Map([[COMP_ALG, 1984], [-49, 1952], [-50, 2592]])

function validateSigningKey(alg, pub) {
  assert.equal(pub.length, signingSizes.get(alg), 'unsupported signing algorithm or wrong key size')
  if (alg !== COMP_ALG) return
  const d = 37095705934669439343138083508754565189542113879843219016388785533085940283555n
  const encoded = BigInt('0x' + Buffer.from(pub.subarray(1952)).reverse().toString('hex'))
  const y = encoded & ((1n << 255n) - 1n)
  const y2 = (y * y) % P25519
  const u = (y2 + P25519 - 1n) % P25519
  const v = (d * y2 + 1n) % P25519
  assert(y < P25519 && u !== 0n && y !== 0n && (y2 * v + u) % P25519 !== 0n, 'non-canonical or small-order Ed25519 point')
  let base = (u * v) % P25519
  let residue = 1n
  for (let e = (P25519 - 1n) / 2n; e > 0n; e >>= 1n) {
    if (e & 1n) residue = (residue * base) % P25519
    base = (base * base) % P25519
  }
  assert.equal(residue, 1n, 'invalid Ed25519 point')
}

function signatureValid({ alg, pub }, message, sig) {
  if (alg === COMP_ALG) return verifyCompositeSignature(pub, message, sig)
  assert(alg === -49 || alg === -50, 'unsupported ML-DSA algorithm')
  const prefix = alg === -49 ? MLDSA65_SPKI_PREFIX : MLDSA87_SPKI_PREFIX
  assert.equal(sig.length, alg === -49 ? 3309 : 4627, 'ML-DSA signature size')
  const key = createPublicKey({ key: Buffer.concat([prefix, pub]), format: 'der', type: 'spki' })
  return verify(null, message, key, sig)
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
  validateX25519Public(ctX)
  const ssM = decapsulate(mlkemSk, ctM)
  const ctXPub = createPublicKey({
    key: Buffer.concat([fromHex('302a300506032b656e032100'), ctX]),
    format: 'der',
    type: 'spki',
  })
  const ssX = diffieHellman({ privateKey: x25519Sk, publicKey: ctXPub })
  assert(!ssX.equals(Buffer.alloc(32, 0)), 'zero X25519 shared secret')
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

function aeadOpen(alg, key, nonce, aad, ctWithTag) {
  const cipher = { 3: 'aes-256-gcm', 24: 'chacha20-poly1305' }[alg]
  assert(cipher, 'unsupported AEAD')
  assert(ctWithTag.length >= 16)
  const ct = ctWithTag.subarray(0, ctWithTag.length - 16)
  const tag = ctWithTag.subarray(ctWithTag.length - 16)
  const decipher = createDecipheriv(cipher, key, nonce, { authTagLength: 16 })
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
  return aeadOpen(3, key, nonce, aad, ct)
}

function unpadIso7816(padded) {
  let idx = padded.length - 1
  while (idx >= 0 && padded[idx] === 0x00) idx--
  assert(idx >= 0 && padded[idx] === 0x80, 'missing 0x80 ISO/IEC 7816-4 padding delimiter')
  return padded.subarray(0, idx)
}

function rfc9162ChunkMerkleRoot(chunks) {
  assert(chunks.length >= 1)
  const leaves = chunks.map((ct) => sha256(Buffer.concat([Buffer.from([0x00]), ct])))
  const reduce = (list) => {
    if (list.length === 1) return list[0]
    const k = 2 ** Math.floor(Math.log2(list.length - 1))
    return sha256(Buffer.concat([Buffer.from([0x01]), reduce(list.slice(0, k)), reduce(list.slice(k))]))
  }
  return reduce(leaves)
}

// ============================================================================
// 3. Identity, COSE_Sign1, Key Bundles & Rollover Verification
// ============================================================================

function mailboxIdentity(smtp) {
  const at = smtp.lastIndexOf('@')
  assert(at > 0 && at < smtp.length - 1 && !/\p{Cc}/u.test(smtp), 'invalid mailbox')
  let local = smtp.slice(0, at)
  const atom = /^[A-Za-z0-9!#$%&'*+/=?^_`{|}~\-\u0080-\u{10ffff}]+$/u
  if (local.startsWith('"')) {
    assert(/^"(?:[^"\\]|\\.)*"$/u.test(local), 'invalid quoted local part')
    const unquoted = local.slice(1, -1).replace(/\\(.)/gu, '$1')
    local = unquoted.split('.').every((s) => atom.test(s)) ? unquoted : '"' + unquoted.replace(/["\\]/g, '\\$&') + '"'
  } else assert(local.split('.').every((s) => atom.test(s)), 'invalid unquoted local part')
  const domain = domainToASCII(smtp.slice(at + 1).replace(/\.$/, '')).toLowerCase()
  assert(domain && domain.split('.').every((s) => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(s)), 'invalid DNS domain')
  const lookup = local.replace(/[A-Z]/g, (s) => s.toLowerCase())
  const escaped = encodeURIComponent(local).replace(/[!'()*]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase())
  return { domain, lookup, address: `mailto:${escaped}@${domain}`, hash: sha256(Buffer.from(lookup)).toString('hex') }
}

function wireIdentity(uri) {
  assert(typeof uri === 'string' && uri.startsWith('mailto:'), 'expected mailto address')
  const id = mailboxIdentity(decodeURIComponent(uri.slice(7)))
  assert.equal(uri, id.address, 'non-canonical wire address')
  return id
}

function isI64(value) {
  return Number.isSafeInteger(value) || (typeof value === 'bigint' && value >= -(1n << 63n) && value < (1n << 63n))
}

function keyValidAt(entry, time, skew = 0) {
  return entry.get(2) <= time + skew && (!entry.has(3) || time < entry.get(3))
}

function readSign1(coseBytes, contentType, typ, understoodExtensions = []) {
  const tag = decodeDeterministicCbor(coseBytes)
  assert(tag.__tag === 18 && Array.isArray(tag.value) && tag.value.length === 4, 'expected tagged COSE_Sign1')
  const [protBytes, unprotected, payloadBytes, sig] = tag.value
  assert(Buffer.isBuffer(protBytes) && Buffer.isBuffer(payloadBytes) && Buffer.isBuffer(sig))
  const prot = decodeDeterministicCbor(protBytes)
  assert(prot instanceof Map && unprotected instanceof Map)
  for (const label of unprotected.keys()) assert(!prot.has(label), 'overlapping COSE header labels')
  assert.equal(prot.get(3), contentType, 'wrong COSE content type')
  assert.equal(prot.get(16), typ, 'wrong COSE typ')
  assert(Buffer.isBuffer(prot.get(4)) && prot.get(4).length === 32, 'invalid signer kid')
  const crit = prot.get(2)
  assert(Array.isArray(crit) && crit.includes(15) && crit.includes(16), 'crit MUST include 15 and 16')
  assert.equal(new Set(crit).size, crit.length, 'duplicate crit label')
  const understood = new Set([1, 2, 3, 4, 15, 16, ...understoodExtensions])
  for (const label of crit) {
    assert(understood.has(label), `unknown critical COSE header: ${label}`)
    assert(prot.has(label), 'critical header missing from protected')
  }
  const claims = prot.get(15)
  assert(claims instanceof Map && typeof claims.get(1) === 'string' && isI64(claims.get(6)), 'invalid iss or iat')
  const tbs = (aad) => encodeDeterministicCbor(['Signature1', protBytes, Buffer.from(aad), payloadBytes])
  const payload = decodeDeterministicCbor(payloadBytes)
  assert.equal(payload.get(1), 1, 'unsupported payload version')
  return { prot, claims, unprotected, payloadBytes, payload, sig, tbs }
}

const NOW = 1796401800

function verifyKeyBundle(coseBytes, now = NOW, { checkExpiry = true } = {}) {
  const { prot, claims, unprotected, payloadBytes, payload, sig, tbs } = readSign1(
    coseBytes,
    'application/pqmail-key-bundle+cbor',
    'application/pqmail-key-bundle+cose;v=1',
  )
  const address = payload.get(2)
  wireIdentity(address)
  assert.equal(claims.get(1), address, 'bundle iss != address')
  const version = payload.get(3)
  assert((Number.isSafeInteger(version) || typeof version === 'bigint') && version >= 1 && version <= 0xffffffffffffffffn, 'invalid bundle version')
  const issued = payload.get(4)
  assert.equal(claims.get(6), issued, 'bundle iat != issued_at')
  assert(isI64(payload.get(5)) && payload.get(5) > issued, 'invalid bundle expires_at')
  if (checkExpiry) {
    assert(issued <= now + MAX_CLOCK_SKEW && now < payload.get(5), 'bundle outside validity')
  }
  const ids = new Set()
  function uniqueKey(key) {
    const parsed = validateAkpPublicKey(key)
    const id = parsed.kid.toString('hex')
    assert(!ids.has(id), 'duplicate bundle kid')
    ids.add(id)
    return parsed
  }
  assert(payload.get(6).length && payload.get(7).length, 'empty key list')
  for (const key of payload.get(6)) {
    const { alg, pub } = uniqueKey(key)
    validateEncryptionPublicKey(alg, pub)
  }
  const signing = payload.get(7).map((entry) => {
    const key = uniqueKey(entry.get(1))
    validateSigningKey(key.alg, key.pub)
    assert(isI64(entry.get(2)) && (!entry.has(3) || isI64(entry.get(3))), 'invalid key validity')
    return { entry, ...key }
  })
  const owner = signing.find((e) => e.kid.equals(prot.get(4)))
  assert(owner && !owner.entry.has(4), 'key bundle MUST be signed by an unrestricted signing key')
  assert(keyValidAt(owner.entry, issued, MAX_CLOCK_SKEW), 'inactive bundle signer at issuance')
  if (checkExpiry) assert(keyValidAt(owner.entry, now, MAX_CLOCK_SKEW), 'inactive bundle signer at now')
  assert.equal(prot.get(1), owner.alg, 'signer algorithm mismatch')
  assert(signatureValid(owner, tbs('pqmail/v1/key-bundle'), sig), 'bundle signature invalid')
  return {
    address,
    payloadBytes,
    payload,
    signing,
    owner,
    sig,
    tbs,
    proofs: unprotected.get(-65540),
    rollover: unprotected.get(-65541),
  }
}

function verifyRolloverChain(pin, next, now) {
  const chain = next.rollover
  assert(Array.isArray(chain) && chain.length >= 1 && chain.length <= 16, 'missing rollover chain')
  const startIdx = chain.findIndex((l) => Array.isArray(l) && l[0] === pin.version)
  assert(startIdx >= 0, 'broken bundle chain')
  const sub = chain.slice(startIdx)
  let expectedVer = pin.version
  let expectedHash = pin.hash
  let expectedSignerKid = null

  for (let idx = 0; idx < sub.length; idx++) {
    const link = sub[idx]
    assert(Array.isArray(link) && link.length === 8, 'malformed rollover link')
    const [prevVer, prevHash, nextVer, nextHash, nextSignerKid, endorsedAt, prevSignerMap, linkSig] = link
    assert(prevVer === expectedVer && Buffer.isBuffer(prevHash) && prevHash.equals(expectedHash), 'broken bundle chain')
    assert(nextVer > prevVer && Buffer.isBuffer(nextHash) && nextHash.length === 32, 'invalid rollover versions')
    assert(Buffer.isBuffer(nextSignerKid) && nextSignerKid.length === 32, 'invalid next_signer_kid')
    assert(isI64(endorsedAt) && endorsedAt <= now + MAX_CLOCK_SKEW, 'future rollover endorsement')
    const prevKey = validateAkpPublicKey(prevSignerMap)
    validateSigningKey(prevKey.alg, prevKey.pub)

    if (idx === 0) {
      const pinnedKey = pin.signing.find((k) => k.kid.equals(prevKey.kid))
      assert(pinnedKey && !pinnedKey.entry.has(4) && keyValidAt(pinnedKey.entry, endorsedAt, MAX_CLOCK_SKEW), 'unauthorized rotation signer')
    } else {
      assert(prevKey.kid.equals(expectedSignerKid), 'rollover chain signer mismatch')
    }

    const msg = encodeDeterministicCbor([
      'pqmail/v1/bundle-rollover',
      pin.address,
      prevVer,
      prevHash,
      nextVer,
      nextHash,
      nextSignerKid,
      endorsedAt,
    ])
    assert(signatureValid(prevKey, msg, linkSig), 'invalid rollover signature')

    expectedVer = nextVer
    expectedHash = nextHash
    expectedSignerKid = nextSignerKid
  }

  assert.equal(expectedVer, next.payload.get(3), 'rollover target version mismatch')
  assert(expectedHash.equals(sha256(next.payloadBytes)), 'rollover target payload mismatch')
  assert(expectedSignerKid.equals(next.owner.kid), 'rollover target signer mismatch')
}

function checkUpdate(pin, next, now, proof) {
  const p = next.payload
  assert.equal(next.address, pin.address, 'changed published mailbox spelling')
  assert(proof !== 'invalid', 'invalid directory proof')
  assert(!pin.subject || pin.subject === p.get(9), 'changed stable subject')
  assert(p.get(3) >= pin.version, 'bundle rollback')
  if (p.get(3) === pin.version) {
    assert.deepEqual(sha256(next.payloadBytes), pin.hash, 'conflicting bundle at same version')
    return
  }
  if (proof === 'verified') return
  assert(!pin.verified, 'missing required directory proof')
  if (p.has(8) && p.get(8).equals(pin.hash)) {
    const signer = pin.signing.find((key) => key.kid.equals(next.owner.kid))
    if (signer && !signer.entry.has(4) && keyValidAt(signer.entry, p.get(4), MAX_CLOCK_SKEW)) {
      return
    }
  }
  verifyRolloverChain(pin, next, now)
}

if (profile) {
  const { verifyProfileVectors } = await import('./pqmail/verify-proof-vectors.mjs')
  verifyProfileVectors(profile, vec, {
    encode: encodeDeterministicCbor,
    decode: decodeDeterministicCbor,
    verifyKeyBundle,
    wireIdentity,
    mailboxIdentity,
    signatureValid,
    checkUpdate,
  })
  process.exit(0)
}

// ============================================================================
// 4. Execute Core Conformance Suite TV-01 .. TV-13
// ============================================================================

assert.equal(vec.schema, 'pqmail-v1-test-vectors')
assert.equal(vec.spec_version, '0.5')
const nv = vec.negative_vectors

// TV-01 Address canonicalization & strict RFC 3986 percent-encoding
const discovery = vec.discovery_local_hash
const lookup = mailboxIdentity(discovery.input_address)
assert.equal(lookup.hash, discovery.local_hash_hex)
assert.equal(discovery.well_known_path, '/.well-known/pqmail/keys/' + lookup.hash)
for (const sample of discovery.address_cases) {
  const { address, hash } = mailboxIdentity(sample.smtp)
  assert.equal(address, sample.address)
  assert.equal(hash, sample.local_hash_hex)
}

// TV-02 Negative CBOR & AKP rejection
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_unsorted_map_cbor_hex)), /map key order/)
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_overlong_uint_cbor_hex)), /non-shortest/)
assert.throws(() => decodeDeterministicCbor(fromHex(nv.tv02_trailing_bytes_cbor_hex)), /trailing/)
assert.equal(decodeDeterministicCbor(fromHex('63efbbbf')), '\uFEFF')
assert.throws(() => validateAkpPublicKey(decodeDeterministicCbor(fromHex(nv.tv02_akp_with_private_key_cbor_hex))), /-2/)
assert.throws(() => validateAkpPublicKey(decodeDeterministicCbor(fromHex(nv.tv02_akp_with_kid_cbor_hex))), /exactly/)

// TV-05 Public key checks (including X25519 low-order component rejection!)
const keys = vec.keys
for (const name of ['alice_xwing', 'bob_xwing', 'charlie_xwing']) {
  validateEncryptionPublicKey(XWING_ALG, fromB64(keys[name].public_key_b64))
}
validateEncryptionPublicKey(MLKEM1024_ALG, fromB64(keys.carol_mlkem1024.public_key_b64))
assert.throws(() => validateEncryptionPublicKey(XWING_ALG, fromB64(nv.tv05_xwing_coeff_3329_b64)), /modulus/)
assert.throws(() => validateEncryptionPublicKey(XWING_ALG, fromB64(nv.tv05_xwing_low_order_x25519_b64)), /low-order X25519/)
const zeroXwing = fromB64(keys.bob_xwing.public_key_b64)
zeroXwing.fill(0, 1184)
assert.throws(() => validateEncryptionPublicKey(XWING_ALG, zeroXwing), /low-order X25519/)
const smallOrder = fromB64(keys.alice_signing.public_key_b64)
smallOrder.fill(0, 1952)
assert.throws(() => validateSigningKey(COMP_ALG, smallOrder), /small-order/)

// TV-06 & TV-07 Verify PQMailKeyBundle + tamper & wrong-typ rejection
const bundle = verifyKeyBundle(fromB64(vec.key_bundle.cose_sign1_b64))
const overlapped = decodeDeterministicCbor(fromB64(vec.key_bundle.cose_sign1_b64))
overlapped.value[1].set(1, COMP_ALG)
assert.throws(() => verifyKeyBundle(encodeDeterministicCbor(overlapped)), /overlapping/)
function wrongTyp(bytes) {
  const cose = decodeDeterministicCbor(bytes)
  const prot = decodeDeterministicCbor(cose.value[0])
  prot.set(16, prot.get(16).replace(';v=1', ';v=2'))
  cose.value[0] = encodeDeterministicCbor(prot)
  return encodeDeterministicCbor(cose)
}
assert.throws(() => verifyKeyBundle(wrongTyp(fromB64(vec.key_bundle.cose_sign1_b64))), /wrong COSE typ/)
assert.equal(bundle.payloadBytes.toString('base64'), vec.key_bundle.payload_cbor_b64)
assert.equal(sha256(bundle.payloadBytes).toString('hex'), vec.key_bundle.payload_sha256_hex)
assert.equal(bundle.address, vec.discovery_local_hash.canonical_address)
assert.equal(bundle.owner.kid.toString('hex'), keys.alice_signing.kid_hex)
assert.throws(() => verifyKeyBundle(fromB64(nv.tv04_bundle_signed_by_restricted_key_b64)), /unrestricted signing key/)

const bSigStruct = bundle.tbs('pqmail/v1/key-bundle')
const tamperedSig = Buffer.from(bundle.sig)
tamperedSig[tamperedSig.length - 1] ^= 0x01
assert.equal(verifyCompositeSignature(bundle.owner.pub, bSigStruct, tamperedSig), false, 'TV-07 Ed25519 tamper not caught')
const tamperedPqSig = Buffer.from(bundle.sig)
tamperedPqSig[0] ^= 0x01
assert.equal(verifyCompositeSignature(bundle.owner.pub, tamperedPqSig.length === 3373 ? bSigStruct : Buffer.alloc(0), tamperedPqSig), false)
assert.equal(verifyCompositeSignature(bundle.owner.pub, bundle.tbs('pqmail/v1/signed-manifest'), bundle.sig), false)

// Message verification with clock-skew & RFC 9921 LTV historical support
function verifySignedManifest(coseBytes, { supportAiExt = false, senderBundle = bundle, now = NOW, evidenceTime } = {}) {
  const { prot, claims, payloadBytes, payload: manifest, sig, tbs } = readSign1(
    coseBytes,
    'application/pqmail-manifest+cbor',
    'application/pqmail-signed+cose;v=1',
    supportAiExt ? [-65538, -65539] : [],
  )
  assert(coseBytes.length <= 2097151, 'signed manifest exceeds max padded envelope capacity')
  const iat = claims.get(6)
  const signer = senderBundle.signing.find((e) => e.kid.equals(prot.get(4)))
  assert(signer, 'unknown signer kid')
  assert.equal(prot.get(1), signer.alg, 'signer algorithm mismatch')
  const entry = signer.entry
  const bIssued = senderBundle.payload.get(4)
  const bExpires = senderBundle.payload.get(5)

  if (evidenceTime !== undefined) {
    // LTV / historical verification anchored to independent evidenceTime (Section 3.1)
    assert(isI64(evidenceTime), 'invalid evidence_time')
    assert(evidenceTime < bExpires, 'sender bundle expired before evidence_time')
    assert(keyValidAt(entry, evidenceTime, 0), 'missing valid time evidence')
    assert(entry.get(2) <= iat + MAX_CLOCK_SKEW && iat <= evidenceTime + MAX_CLOCK_SKEW, 'iat inconsistent with evidence_time')
  } else {
    // Live verification at `now`
    assert(bIssued <= now + MAX_CLOCK_SKEW && now < bExpires, 'sender bundle outside validity')
    assert(!entry.has(3) || now < entry.get(3), 'missing valid time evidence')
    assert(keyValidAt(entry, iat, MAX_CLOCK_SKEW) && iat <= now + MAX_CLOCK_SKEW, 'signature outside key validity')
  }

  if (entry.has(4)) {
    const reqExt = entry.get(4)
    assert(supportAiExt && reqExt === 'urn:pqmail:ext:ai-v1', `restricted signer key rejected: ${reqExt}`)
    assert([2, 3].includes(entry.get(65536)), 'restricted AI key without allowed_subject_kind')
  }
  if (supportAiExt) {
    assert(!prot.has(-65539) || (Buffer.isBuffer(prot.get(-65539)) && prot.get(-65539).length === 32), 'invalid delegation_ref')
    const effSubjectKind = prot.has(-65538) ? prot.get(-65538) : 1
    const allowedKind = entry.has(4) ? entry.get(65536) : 1
    assert.equal(effSubjectKind, allowedKind, 'subject_kind mismatch against allowed_subject_kind')
    if (effSubjectKind !== 1) {
      assert(prot.get(2).includes(-65538), 'non-human subject_kind MUST be listed in crit')
    }
  }
  assert.equal(claims.get(1), manifest.get(4).get(1), 'iss != Manifest.from.uri')
  assert.equal(claims.get(1), senderBundle.address, 'iss != sender bundle address')
  assert(signatureValid(signer, tbs('pqmail/v1/signed-manifest'), sig), 'manifest signature invalid')
  return manifest
}

// TV-03 & TV-04 Core-only vs PQMail-AI/1 extension verification
const agentValidRaw = fromB64(vec.ai_extension.valid_agent_signed_cose_b64)
const agentOmitRaw = fromB64(vec.ai_extension.invalid_agent_omitted_header_cose_b64)
const unknownCritRaw = fromB64(nv.tv04_unknown_crit_cose_b64)
const mainManifest = verifySignedManifest(fromB64(vec.main_message.signed_manifest_cose_b64))
assert.throws(() => verifySignedManifest(wrongTyp(fromB64(vec.main_message.signed_manifest_cose_b64))), /wrong COSE typ/)
assert(mainManifest.has(65536))
assert(decodeDeterministicCbor(fromB64(vec.main_message.signed_manifest_cose_b64)).value[1].has(999))
assert.equal(encodeDeterministicCbor(mainManifest).toString('base64'), vec.main_message.manifest_cbor_b64)
assert.throws(() => verifySignedManifest(unknownCritRaw, { supportAiExt: false }), /unknown critical COSE header: -65599/)
assert.throws(() => verifySignedManifest(unknownCritRaw, { supportAiExt: true }), /unknown critical COSE header: -65599/)
assert.throws(() => verifySignedManifest(agentValidRaw, { supportAiExt: false }), /unknown critical COSE header: -65538/)
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: false }), /restricted signer key rejected/)
verifySignedManifest(agentValidRaw, { supportAiExt: true })
assert.throws(() => verifySignedManifest(agentOmitRaw, { supportAiExt: true }), /subject_kind mismatch/)

// TV-08 .. TV-10 Envelopes
const recipients = {
  bob: { address: 'mailto:bob@provider-b.example', key: keys.bob_xwing, alg: XWING_ALG },
  carol: { address: 'mailto:carol@gov.example', key: keys.carol_mlkem1024, alg: MLKEM1024_ALG },
  charlie: { address: 'mailto:charlie@audit.example', key: keys.charlie_xwing, alg: XWING_ALG },
}
const decap = (r, enc) =>
  r.alg === XWING_ALG
    ? xwingDecapsOpenSSL(fromHex(r.key.xwing_seed_hex), enc)
    : mlkem1024DecapsOpenSSL(fromHex(r.key.mlkem1024_seed_hex), enc)

function openEnvelopeAs(envCborBytes, r, address = r.address, verifyOpts = {}) {
  const env = decodeDeterministicCbor(envCborBytes)
  assert.equal(env.get(1), 1)
  const msgId = env.get(2)
  const aeadAlg = env.get(3)
  assert(Buffer.isBuffer(msgId) && msgId.length === 16)
  assert(aeadAlg === 3 || aeadAlg === 24, 'unsupported manifest AEAD')
  assert(env.get(6).length >= 48 && env.get(6).length <= 2097168, 'encrypted manifest size')
  const kid = fromHex(r.key.kid_hex)
  const info = encodeDeterministicCbor(['pqmail/v1/recipient', address, msgId, kid])
  let mek, commitment
  for (const rec of env.get(4)) {
    if (!rec.get(1).equals(kid) || rec.get(3).length !== 48) continue
    let candidate
    try {
      candidate = hpkeOpenBase(HPKE_SUITES.get(r.alg), decap(r, rec.get(2)), info, Buffer.alloc(0), rec.get(3))
    } catch {
      continue
    }
    const expected = expandSha256(candidate, 'pqmail/v1/commitment', msgId, 32)
    if (expected.equals(env.get(5))) {
      mek = candidate
      commitment = expected
      break
    }
  }
  assert(mek, 'no recipient entry passed HPKE and commitment checks')

  const mKey = expandSha256(mek, 'pqmail/v1/manifest-key', msgId, 32)
  const mNonce = expandSha256(mek, 'pqmail/v1/manifest-nonce', msgId, 12)
  const mAad = encodeDeterministicCbor(['pqmail/v1/manifest', aeadAlg, msgId])
  const padded = aeadOpen(aeadAlg, mKey, mNonce, mAad, env.get(6))
  const signedBytes = unpadIso7816(padded)
  const manifest = verifySignedManifest(signedBytes, verifyOpts)
  assert(manifest.get(2).equals(msgId), 'Manifest.msg_id != Envelope.msg_id')

  if (manifest.has(7)) {
    assert.equal(manifest.get(7).get(1), address, 'surreptitious forwarding / Bcc recipient mismatch')
    assert.equal(env.get(4).length, 1, 'Bcc envelope must have one recipient')
  } else {
    const visible = [...manifest.get(5), ...(manifest.get(6) ?? [])].map((m) => m.get(1))
    assert(visible.includes(address), 'surreptitious forwarding / recipient intent mismatch')
  }
  return { mek, commitment, mKey, mNonce, mAad, manifest, signedBytes, paddedLen: padded.length }
}

const mainEnvRaw = fromB64(vec.main_message.envelope_cbor_b64)
const bobRes = openEnvelopeAs(mainEnvRaw, recipients.bob)
const carolRes = openEnvelopeAs(mainEnvRaw, recipients.carol)
const bobAlias = openEnvelopeAs(mainEnvRaw, recipients.bob, 'mailto:bob%2Bwork@provider-b.example')
assert.deepEqual(bobAlias.mek, bobRes.mek)
assert(bobRes.mek.equals(carolRes.mek))
assert.equal(bobRes.mek.toString('hex'), vec.main_message.mek_hex)
assert.equal(bobRes.commitment.toString('hex'), vec.main_message.commitment_hex)
assert.equal(bobRes.mKey.toString('hex'), vec.main_message.manifest_key_hex)
assert.equal(bobRes.mNonce.toString('hex'), vec.main_message.manifest_nonce_hex)
assert.equal(bobRes.mAad.toString('hex'), vec.main_message.manifest_aad_hex)
assert.equal(bobRes.signedBytes.toString('base64'), vec.main_message.signed_manifest_cose_b64)
assert.equal(bobRes.paddedLen, vec.main_message.padded_bucket_bytes)

// TV-09
assert.throws(() => openEnvelopeAs(mainEnvRaw, recipients.bob, 'mailto:mallory@evil.example'))
const transplanted = decodeDeterministicCbor(mainEnvRaw)
transplanted.set(2, fromHex(vec.bcc_message.msg_id_hex))
assert.throws(() => openEnvelopeAs(encodeDeterministicCbor(transplanted), recipients.bob))
assert.throws(() => openEnvelopeAs(fromB64(nv.tv09_bad_commitment_envelope_b64), recipients.bob), /commitment/)
assert.throws(() => openEnvelopeAs(fromB64(nv.tv09_resealed_manifest_envelope_b64), recipients.carol), /msg_id/)
assert.throws(() => unpadIso7816(Buffer.alloc(1024, 0x00)), /0x80/)
const edge999 = Buffer.concat([Buffer.alloc(999, 0xab), Buffer.from([0x80]), Buffer.alloc(24, 0x00)])
assert.equal(edge999.length, vec.padding_edge_case.bucket_len)
assert.equal(sha256(edge999).toString('hex'), vec.padding_edge_case.padded_sha256_hex)
assert.equal(unpadIso7816(edge999).length, vec.padding_edge_case.input_len)

// TV-10
const bccRes = openEnvelopeAs(fromB64(vec.bcc_message.envelope_cbor_b64), recipients.charlie)
assert.equal(bccRes.signedBytes.toString('base64'), vec.bcc_message.signed_manifest_cose_b64)
assert.equal(bccRes.manifest.get(3), mainManifest.get(3))
assert.throws(() => openEnvelopeAs(fromB64(nv.tv10_surreptitious_forward_envelope_b64), recipients.charlie), /recipient intent/)
assert.throws(() => openEnvelopeAs(fromB64(nv.tv10_bcc_forward_envelope_b64), recipients.bob), /Bcc recipient mismatch/)

// TV-11 Chunked AEAD stream with RFC 9162 binary Merkle root
function openBlob(ciphertext, ref) {
  const [streamId, aeadAlg, blobKey, chunkSize, plaintextSize, expectedMerkleRoot] = [1, 2, 3, 4, 5, 6].map((k) => ref.get(k))
  assert(Number.isInteger(chunkSize) && chunkSize >= 65536 && chunkSize <= 4194304 && (chunkSize & (chunkSize - 1)) === 0, 'invalid chunk size')
  const size = BigInt(plaintextSize)
  const count = size === 0n ? 1n : (size - 1n) / BigInt(chunkSize) + 1n
  assert(size >= 0n && count <= 0x100000000n, 'chunk index overflow')
  assert.equal(BigInt(ciphertext.length), size + 16n * count, 'blob ciphertext length mismatch')
  const n = Number(count)
  const ctChunks = []
  for (let i = 0; i < n; i++) {
    ctChunks.push(ciphertext.subarray(i * (chunkSize + 16), Math.min((i + 1) * (chunkSize + 16), ciphertext.length)))
  }
  assert(rfc9162ChunkMerkleRoot(ctChunks).equals(expectedMerkleRoot), 'blob ciphertext_merkle_root mismatch')
  const key = expandSha256(blobKey, 'pqmail/v1/chunk-key', streamId, 32)
  const noncePrefix = expandSha256(blobKey, 'pqmail/v1/chunk-nonce', streamId, 8)
  const parts = ctChunks.map((ct, i) => {
    const idx = Buffer.alloc(4)
    idx.writeUInt32BE(i, 0)
    const aad = encodeDeterministicCbor(['pqmail/v1/chunk', aeadAlg, streamId, i, i === n - 1])
    return aeadOpen(aeadAlg, key, Buffer.concat([noncePrefix, idx]), aad, ct)
  })
  return Buffer.concat(parts)
}

const cs = vec.chunk_stream
const pdfRef = mainManifest.get(17).find((p) => p.get(5) instanceof Map).get(5)
assert.equal(pdfRef.get(1).toString('hex'), cs.stream_id_hex)
assert.equal(pdfRef.get(3).toString('hex'), cs.blob_key_hex)
assert.equal(pdfRef.get(4), cs.chunk_size)
assert.equal(pdfRef.get(5), cs.plaintext_size)
assert.equal(pdfRef.get(6).toString('hex'), cs.ciphertext_merkle_root_hex)
const csCiphertext = fromB64(cs.ciphertext_b64)
const pdf = openBlob(csCiphertext, pdfRef)
assert.throws(() => openBlob(csCiphertext, new Map([...pdfRef, [4, 65537]])), /chunk size/)
assert.throws(() => openBlob(csCiphertext, new Map([...pdfRef, [5, (1n << 32n) * BigInt(cs.chunk_size) + 1n]])), /index overflow/)
assert.equal(sha256(pdf).toString('hex'), cs.plaintext_sha256_hex)
const step = cs.chunk_size + 16
const swapped = Buffer.concat([csCiphertext.subarray(step, 2 * step), csCiphertext.subarray(0, step), csCiphertext.subarray(2 * step)])
assert.throws(() => openBlob(swapped, pdfRef), /ciphertext_merkle_root/)
assert.throws(() => openBlob(csCiphertext.subarray(0, 2 * step), pdfRef), /length/)
const empty = cs.empty_chacha
assert.equal(openBlob(fromB64(empty.ciphertext_b64), decodeDeterministicCbor(fromB64(empty.ref_cbor_b64))).length, 0)
const extra = nv.tv11_extra_empty_chunk
const extraCiphertext = fromB64(extra.ciphertext_b64)
const extraRef = decodeDeterministicCbor(fromB64(extra.ref_cbor_b64))
assert.throws(() => openBlob(extraCiphertext, extraRef), /length/)

// TV-12 RFC 1847 & RFC 2387 MIME
function mimeEntity(raw) {
  const end = raw.indexOf('\r\n\r\n')
  assert(end >= 0, 'missing MIME header terminator')
  const headers = new Map()
  for (const line of raw.slice(0, end).replace(/\r\n[ \t]+/g, ' ').split('\r\n')) {
    const colon = line.indexOf(':')
    assert(colon > 0)
    const name = line.slice(0, colon).toLowerCase()
    headers.set(name, headers.has(name) ? `${headers.get(name)}\n${line.slice(colon + 1).trim()}` : line.slice(colon + 1).trim())
  }
  const contentType = headers.get('content-type')
  return { headers, contentType, type: contentType.split(';', 1)[0].trim().toLowerCase(), body: raw.slice(end + 4) }
}

function mimeParts(entity) {
  const boundary = /;\s*boundary="([^"]+)"/i.exec(entity.contentType)?.[1]
  assert(boundary, 'missing MIME boundary')
  const parts = []
  let lines
  for (const line of entity.body.split('\r\n')) {
    if (line === '--' + boundary || line === '--' + boundary + '--') {
      if (lines) parts.push(mimeEntity(lines.join('\r\n')))
      if (line === '--' + boundary + '--') return parts
      lines = []
    } else if (lines) lines.push(line)
  }
  assert.fail('missing closing MIME boundary')
}

function binaryBody(part) {
  assert.equal(part.type, 'application/octet-stream')
  assert.equal(part.headers.get('content-transfer-encoding').toLowerCase(), 'base64')
  return fromB64(part.body)
}

function parseVerifyPqmailSmtp(raw, recipient) {
  const message = mimeEntity(raw)
  const outer = message.headers
  assert.equal(outer.get('subject'), '...')
  for (const name of ['bcc', 'in-reply-to', 'references']) assert(!outer.has(name))
  let root = message, blobs = []
  if (message.type === 'multipart/related') {
    assert.match(message.contentType, /;\s*type="multipart\/encrypted"/i)
    const parts = mimeParts(message)
    root = parts[0]
    blobs = parts.slice(1)
  }
  assert.equal(root.type, 'multipart/encrypted')
  assert.match(root.contentType, /;\s*protocol="application\/pqmail-encrypted"/i)
  const parts = mimeParts(root)
  assert.equal(parts.length, 2)
  assert.equal(parts[0].type, 'application/pqmail-encrypted')
  assert.equal(parts[0].body, 'Version: 1')
  const { manifest } = openEnvelopeAs(binaryBody(parts[1]), recipient)
  const outerId = mailboxIdentity(/<([^>]+)>$/.exec(outer.get('from'))[1])
  const inner = wireIdentity(manifest.get(4).get(1))
  assert(outerId.domain === inner.domain && outerId.lookup === inner.lookup, 'outer From spoofing detected')
  for (const part of manifest.get(17) ?? []) {
    const ref = part.get(5)
    if (!(ref instanceof Map) || !ref.get(7).has(1)) continue
    const cid = '<' + ref.get(7).get(1) + '>'
    const matches = blobs.filter((blob) => blob.headers.get('content-id') === cid)
    assert.equal(matches.length, 1, 'missing or ambiguous MIME attachment')
    openBlob(binaryBody(matches[0]), ref)
  }
  return outer.get('message-id')
}

const mainOuterId = parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml, recipients.bob)
assert.throws(
  () => parseVerifyPqmailSmtp(vec.smtp_mime.raw_eml.replace('alice@provider-a.example', 'ceo@spoofed.example'), recipients.bob),
  /outer From spoofing/,
)
const fold64 = (s) => s.match(/.{1,76}/g).join('\r\n')
const relatedBcc = vec.smtp_mime.related_bcc_template
  .replace('{{envelope}}', fold64(vec.bcc_message.envelope_cbor_b64))
  .replace('{{blob}}', fold64(cs.ciphertext_b64))
assert.notEqual(parseVerifyPqmailSmtp(relatedBcc, recipients.charlie), mainOuterId)
assert.throws(() => parseVerifyPqmailSmtp(relatedBcc.replace('Content-ID:', 'X-CID:'), recipients.charlie), /MIME attachment/)

// TV-13: DNS `_pqmail` Profile 0 policy, multi-hop rollover chain & LTV historical verification
function allowFirstHeader(bundleAddress, { dnsPolicy, httpStatus, pinned, from, keyHeaders, dmarcPass, dkim }) {
  // dnsPolicy: 'absent' (NXDOMAIN/NODATA) | 'optional' | 'directory' | 'error' (SERVFAIL/timeout)
  if (pinned || dnsPolicy === 'directory' || dnsPolicy === 'error') return false
  if (dnsPolicy === 'optional' && httpStatus !== 404) return false
  if (dnsPolicy !== 'absent' && dnsPolicy !== 'optional') return false
  if (from.length !== 1 || keyHeaders !== 1 || !dmarcPass || !dkim?.valid) return false
  const outer = mailboxIdentity(from[0])
  const inner = wireIdentity(bundleAddress)
  const signed = dkim.signedHeaders.map((name) => name.toLowerCase())
  return (
    outer.domain === inner.domain &&
    outer.lookup === inner.lookup &&
    dkim.domain.toLowerCase() === outer.domain &&
    signed.includes('from') &&
    signed.includes('pqmail-key')
  )
}

const inBandBase = {
  dnsPolicy: 'absent', // e.g. gmail.com (cross-origin 301) or MX-only corp domain without :443!
  httpStatus: 301,
  pinned: false,
  from: [discovery.input_address],
  keyHeaders: 1,
  dmarcPass: true,
  dkim: { valid: true, domain: lookup.domain, signedHeaders: ['from', 'pqmail-key'] },
}
assert(allowFirstHeader(bundle.address, inBandBase), 'Gmail/MX-only domain without _pqmail MUST allow Profile 0')
assert(allowFirstHeader(bundle.address, { ...inBandBase, dnsPolicy: 'optional', httpStatus: 404 }))
for (const changed of [
  { dnsPolicy: 'directory', httpStatus: 404 },
  { dnsPolicy: 'error', httpStatus: 404 },
  { dnsPolicy: 'optional', httpStatus: 503 },
  { pinned: true },
  { dmarcPass: false },
  { keyHeaders: 2 },
  { from: [] },
  { from: ['other@provider-a.example'] },
  { dkim: undefined },
  { dkim: { ...inBandBase.dkim, signedHeaders: ['from'] } },
  { dkim: { ...inBandBase.dkim, domain: 'other.example' } },
]) assert(!allowFirstHeader(bundle.address, { ...inBandBase, ...changed }))

const pin = { address: bundle.address, version: bundle.payload.get(3), hash: sha256(bundle.payloadBytes), signing: bundle.signing }
const rotatedAt = vec.key_bundle.successor_issued_at
const v3At = vec.key_bundle.rollover_v3_issued_at
const successor = verifyKeyBundle(fromB64(vec.key_bundle.successor_cose_sign1_b64), rotatedAt)
const v3Bundle = verifyKeyBundle(fromB64(vec.key_bundle.rollover_v3_cose_sign1_b64), v3At)
checkUpdate(pin, bundle, NOW)
checkUpdate(pin, successor, rotatedAt)
// Multi-hop jump v1 -> v3 AND complete replacement of all v1/v2 keys!
checkUpdate(pin, v3Bundle, v3At)
// Single-hop jump v2 -> v3 via the tail of the same rollover_chain!
const pinV2 = { address: successor.address, version: 2, hash: sha256(successor.payloadBytes), signing: successor.signing }
checkUpdate(pinV2, v3Bundle, v3At)
// Negative rollover: restricted agent key attempting rollover endorsement MUST fail
const badRollover = verifyKeyBundle(fromB64(nv.tv13_rollover_by_restricted_key_b64), v3At)
assert.throws(() => checkUpdate(pin, badRollover, v3At), /unauthorized rotation signer/)

checkUpdate({ ...pin, verified: true }, v3Bundle, v3At, 'verified')
assert.throws(() => checkUpdate({ ...pin, version: 2 }, bundle, NOW, 'verified'), /rollback/)
assert.throws(() => checkUpdate({ ...pin, version: 2 }, successor, rotatedAt, 'verified'), /conflicting/)
assert.throws(() => checkUpdate({ ...pin, verified: true }, successor, rotatedAt), /required directory proof/)
assert.throws(() => checkUpdate({ ...pin, subject: 'urn:example:owner' }, successor, rotatedAt, 'verified'), /stable subject/)
assert.throws(() => checkUpdate({ ...pin, hash: Buffer.alloc(32) }, successor, rotatedAt), /missing rollover chain/)
assert.throws(() => checkUpdate(pin, bundle, NOW, 'invalid'), /invalid directory proof/)

// Clock skew & RFC 9921 LTV historical verification (even 10 years after bundle expires_at!)
const bundleWire = fromB64(vec.key_bundle.cose_sign1_b64)
verifyKeyBundle(bundleWire, bundle.payload.get(4) - 120) // within 300s clock skew -> accepted
assert.throws(() => verifyKeyBundle(bundleWire, bundle.payload.get(4) - 301), /bundle outside validity/)
assert.throws(() => verifyKeyBundle(bundleWire, bundle.payload.get(5)), /bundle outside validity/)

const oldMail = fromB64(vec.main_message.signed_manifest_cose_b64)
// 2-second-fast sender clock relative to TSA evidenceTime (`NOW - 2` vs `iat = NOW`) -> MUST succeed!
verifySignedManifest(oldMail, { senderBundle: v3Bundle, now: v3At, evidenceTime: NOW - 2 })
// 10 years after v3Bundle has expired (`now = expires + 10y`), historical LTV with `evidenceTime = NOW` STILL succeeds!
const expiredHistoricalBundle = verifyKeyBundle(fromB64(vec.key_bundle.rollover_v3_cose_sign1_b64), v3At, { checkExpiry: false })
const tenYearsAfterExpiry = expiredHistoricalBundle.payload.get(5) + 315360000
verifySignedManifest(oldMail, { senderBundle: expiredHistoricalBundle, now: tenYearsAfterExpiry, evidenceTime: NOW })
// Without evidenceTime, expired bundle or revoked key at `now` MUST fail!
assert.throws(() => verifySignedManifest(oldMail, { senderBundle: expiredHistoricalBundle, now: tenYearsAfterExpiry }), /bundle outside validity/)
assert.throws(() => verifySignedManifest(oldMail, { senderBundle: v3Bundle, now: v3At }), /time evidence/)
assert.throws(() => verifySignedManifest(oldMail, { senderBundle: v3Bundle, now: v3At, evidenceTime: rotatedAt }), /time evidence/)

console.log(
  `Verified 13 PQMail/1 v0.5 vector groups (Node.js ${process.versions.node}, OpenSSL ${process.versions.openssl}).`,
)
