// Recipient side. Only the independently configured roots may authenticate a head.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'

const H = (...parts) => createHash('sha256').update(Buffer.concat(parts)).digest()
const parent = (l, r) => H(Buffer.from([1]), l, r)
const bytes = (v, len) => Buffer.isBuffer(v) && v.length === len
const uint = (v) => (Number.isSafeInteger(v) || typeof v === 'bigint') && v >= 0 && v <= 0xffffffffffffffffn
const b64 = (s) => Buffer.from(s, 'base64')

function requireProof(ok, reason) {
  if (!ok) throw new Error(reason)
}

// RFC 9162 section 2.1.4.2. Work only with integer counters, including above 2^53.
function consistent(oldSize, oldRoot, size, root, path) {
  let fn = oldSize - 1n
  let sn = size - 1n
  const nodes = (oldSize & fn) === 0n ? [oldRoot, ...path] : path
  if (!path.length) return false
  while (fn & 1n) { fn >>= 1n; sn >>= 1n }
  let first = nodes[0], second = nodes[0]
  for (const sibling of nodes.slice(1)) {
    if (sn === 0n) return false
    if ((fn & 1n) || fn === sn) {
      first = parent(sibling, first)
      second = parent(sibling, second)
      while (fn !== 0n && !(fn & 1n)) { fn >>= 1n; sn >>= 1n }
    } else {
      second = parent(second, sibling)
    }
    fn >>= 1n
    sn >>= 1n
  }
  return sn === 0n && first.equals(oldRoot) && second.equals(root)
}

function logHead(proof, leaf, cfg, local, prior, api) {
  requireProof(proof.length === 6, 'encoding')
  const [size, issued, path, consistency, logSig, witnessSig] = proof
  for (const [list, limit] of [[path, 64], [consistency, 65]]) {
    requireProof(Array.isArray(list) && list.length <= limit && list.every((b) => bytes(b, 32)), 'encoding')
  }
  let root = leaf, i = 0
  for (let index = BigInt(size) - 1n; index > 0n; index >>= 1n) {
    if (index & 1n) {
      requireProof(i < path.length, 'inclusion')
      root = parent(path[i++], root)
    }
  }
  requireProof(i === path.length, 'inclusion')
  const head = api.encode(['pqmail/b/head/1', cfg.anchor, local, size, root, issued])
  for (const [key, signature] of [[cfg.keys[0], logSig], [cfg.keys[1], witnessSig]]) {
    requireProof(bytes(signature, 3309) && api.signatureValid({ alg: -49, pub: key }, head, signature), 'signature')
  }
  if (prior) {
    requireProof(prior.local === local && prior.anchor.equals(cfg.anchor) && size >= prior.position && issued >= prior.issued, 'checkpoint')
    if (size === prior.position) requireProof(root.equals(prior.root), 'checkpoint')
  }
  if (!prior || size === prior.position) requireProof(consistency.length === 0, 'consistency')
  else requireProof(consistent(BigInt(prior.position), prior.root, BigInt(size), root, consistency), 'consistency')
  return { anchor: cfg.anchor, local, position: size, root, issued, head }
}

function stateHead(proof, leaf, cfg, local, prior, api) {
  requireProof(proof.length === 4, 'encoding')
  const [height, issued, siblings, sigs] = proof
  requireProof(bytes(siblings, 8192), 'encoding')
  const slot = H(api.encode(['pqmail/c/slot/1', cfg.domain, local]))
  let root = leaf
  for (let i = 0; i < 256; i++) {
    const sibling = siblings.subarray(i * 32, (i + 1) * 32)
    const right = slot[31 - Math.floor(i / 8)] & (1 << (i % 8))
    root = right ? parent(sibling, root) : parent(root, sibling)
  }
  const head = api.encode(['pqmail/c/head/1', cfg.anchor, height, root, issued])
  requireProof(Array.isArray(sigs) && sigs.length === 3, 'quorum')
  let previous = -1
  for (const vote of sigs) {
    requireProof(Array.isArray(vote) && vote.length === 2, 'encoding')
    const [i, sig] = vote
    requireProof(Number.isInteger(i) && i > previous && i <= 3, 'quorum')
    requireProof(bytes(sig, 3309) && api.signatureValid({ alg: -49, pub: cfg.keys[i] }, head, sig), 'signature')
    previous = i
  }
  if (prior) {
    requireProof(prior.anchor.equals(cfg.anchor) && height >= prior.position && issued >= prior.issued, 'checkpoint')
    if (height === prior.position) requireProof(root.equals(prior.root) && issued === prior.issued, 'checkpoint')
  }
  return { anchor: cfg.anchor, position: height, root, issued, head, slot }
}

function verifyAttached(wire, cfg, target, now, checkpoint, bundlePin, api) {
  const bundle = api.verifyKeyBundle(wire, now)
  const id = api.wireIdentity(bundle.address)
  const goal = api.mailboxIdentity(target)
  requireProof(cfg.domain === goal.domain && id.domain === goal.domain && id.lookup === goal.lookup, 'mailbox')
  requireProof(Array.isArray(bundle.proofs), 'profile')
  const records = bundle.proofs.filter((p) => p instanceof Map && p.get(1) === cfg.type)
  requireProof(records.length === 1, 'profile')
  const raw = records[0].get(2)
  requireProof(Buffer.isBuffer(raw) && raw.length > 0 && raw.length <= 131072, 'encoding')
  const proof = api.decode(raw)
  requireProof(Array.isArray(proof) && uint(proof[0]) && proof[0] > 0 && uint(proof[1]), 'encoding')
  const issued = proof[1]
  requireProof(issued >= bundle.payload.get(4) && issued <= now && BigInt(now) - BigInt(issued) < 3600n, 'freshness')
  const digest = H(bundle.payloadBytes)
  const leaf = H(Buffer.from([0]), api.encode([bundle.address, digest]))
  const next = cfg.type === 'pqmail-kt/1'
    ? logHead(proof, leaf, cfg, id.lookup, checkpoint, api)
    : stateHead(proof, leaf, cfg, id.lookup, checkpoint, api)
  if (bundlePin) api.checkUpdate(bundlePin, bundle, now, 'verified')
  return { checkpoint: next, bundlePin: {
    address: bundle.address, version: bundle.payload.get(3), subject: bundle.payload.get(9),
    hash: digest, signing: bundle.signing, verified: true,
  } }
}

function config(type, domain, keys, encode) {
  requireProof(keys.every((key) => bytes(key, 1952)), 'trust root')
  if (type === 'pqmail-kt/1') {
    requireProof(keys.length === 2 && !keys[0].equals(keys[1]), 'trust root')
    return { type, domain, keys, anchor: H(encode(['pqmail/b/anchor/1', domain, ...keys])) }
  }
  const sorted = [...keys].sort(Buffer.compare)
  requireProof(sorted.length === 4 && sorted.every((k, i) => i === 0 || !sorted[i - 1].equals(k)), 'trust root')
  return { type, domain, keys: sorted, anchor: H(encode(['pqmail/c/anchor/1', domain, sorted])) }
}

export function verifyProfileVectors(profile, v, api) {
  const type = profile === 'profile-b' ? 'pqmail-kt/1' : 'pqmail-state/1'
  assert.equal(v.schema, type + '-vectors')
  // The fixture supplies the trusted configuration separately from the COSE message.
  const cfg = config(type, v.domain, v.trust_roots.map((r) => b64(r.public_key_b64)), api.encode)
  assert.equal(cfg.anchor.toString('hex'), v.anchor_hex)
  assert.equal(api.mailboxIdentity(v.target).lookup, v.lookup_local)
  for (const item of v.leaf_inputs ?? []) {
    assert.equal(H(Buffer.from([0]), api.encode([item.address, Buffer.from(item.payload_sha256_hex, 'hex')])).toString('hex'), item.leaf_hex)
  }
  const accepted = new Map()
  for (const test of v.cases) {
    const sample = v.samples[test.sample]
    const prior = accepted.get(test.prior)
    if (test.prior) assert(prior, 'missing prerequisite for ' + test.name)
    let checkpoint = prior?.checkpoint
    if (test.prior_root_hex) checkpoint = { ...checkpoint, root: Buffer.from(test.prior_root_hex, 'hex') }
    const now = test.now ?? Math.max(sample.issued_at, checkpoint?.issued ?? 0)
    let wire = b64(sample.bundle_cose_b64)
    if (test.proof_from || test.invalid_proof || test.copies !== undefined) {
      const cose = api.decode(wire)
      const record = cose.value[1].get(-65540)[0]
      if (test.invalid_proof) record.set(2, b64(v.invalid_proofs_b64[test.invalid_proof]))
      if (test.proof_from) {
        const source = api.decode(b64(v.samples[test.proof_from].bundle_cose_b64))
        record.set(2, source.value[1].get(-65540)[0].get(2))
      }
      if (test.copies === 0) cose.value[1].delete(-65540)
      if (test.copies === 2) cose.value[1].set(-65540, [record, record])
      wire = api.encode(cose)
    }
    let trust = cfg
    if (test.replace_root) {
      const keys = [...cfg.keys]
      keys[test.replace_root[0]] = b64(test.replace_root[1])
      trust = config(type, cfg.domain, keys, api.encode)
    }
    const target = test.target ?? sample.target ?? v.target
    const { domain, lookup } = api.mailboxIdentity(target)
    const mailbox = JSON.stringify([domain, lookup])
    const run = () => verifyAttached(wire, trust, target, now, checkpoint, prior?.bindings.get(mailbox), api)
    if (test.expect !== 'accept') {
      assert.throws(run, (error) => error.message === test.expect, test.name)
      continue
    }
    const result = run()
    assert.equal(result.checkpoint.root.toString('hex'), sample.root_hex, test.name)
    assert.equal(result.checkpoint.head.toString('hex'), sample.head_cbor_hex, test.name)
    assert.equal(result.checkpoint.issued, sample.issued_at, test.name)
    if (result.checkpoint.slot) assert.equal(result.checkpoint.slot.toString('hex'), sample.slot_hex)
    const bindings = new Map(prior?.bindings).set(mailbox, result.bundlePin)
    accepted.set(test.sample, { checkpoint: result.checkpoint, bindings })
  }
  assert.equal(accepted.size, Object.keys(v.samples).length, 'all positive samples must be opened')
  console.log(`Verified ${v.cases.length} ${type} cases, including the enclosing PQMail key bundle.`)
}
