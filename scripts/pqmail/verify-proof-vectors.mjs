// Independent recipient-side verifier for optional directory profiles (Draft v0.5).
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'

const H = (...parts) => createHash('sha256').update(Buffer.concat(parts)).digest()
const parent = (l, r) => H(Buffer.from([1]), l, r)
const bytes = (v, len) => Buffer.isBuffer(v) && v.length === len
const nonNegI64 = (v) => (Number.isSafeInteger(v) || typeof v === 'bigint') && v >= 0 && v <= 0x7fffffffffffffffn
const posU64 = (v) => (Number.isSafeInteger(v) || typeof v === 'bigint') && v >= 1 && v <= 0xffffffffffffffffn
const b64 = (s) => Buffer.from(s, 'base64')
const MAX_CLOCK_SKEW = 300n

const EMPTY_HASHES = (() => {
  const out = [H(Buffer.from([2]))]
  for (let i = 1; i < 256; i++) out.push(parent(out[i - 1], out[i - 1]))
  return out
})()

function requireProof(ok, reason) {
  if (!ok) throw new Error(reason)
}

function evalSparseRoot(leaf, slot, bitmap, siblings) {
  requireProof(bytes(bitmap, 32) && Array.isArray(siblings) && siblings.every((s) => bytes(s, 32)), 'encoding')
  let root = leaf
  let sIdx = 0
  for (let i = 0; i < 256; i++) {
    const hasNonEmpty = (bitmap[31 - Math.floor(i / 8)] & (1 << (i % 8))) !== 0
    let sib = EMPTY_HASHES[i]
    if (hasNonEmpty) {
      requireProof(sIdx < siblings.length, 'encoding')
      sib = siblings[sIdx++]
      requireProof(!sib.equals(EMPTY_HASHES[i]), 'encoding') // reject redundant default empty sibling
    }
    const right = (slot[31 - Math.floor(i / 8)] & (1 << (i % 8))) !== 0
    root = right ? parent(sib, root) : parent(root, sib)
  }
  requireProof(sIdx === siblings.length, 'encoding')
  return root
}

// RFC 9162 section 2.1.4.2 consistency verification.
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
  requireProof(proof.length === 8, 'encoding')
  const [size, issued, bitmap, stateSiblings, path, consistency, logSig, witnessSig] = proof
  for (const [list, limit] of [[path, 64], [consistency, 65]]) {
    requireProof(Array.isArray(list) && list.length <= limit && list.every((b) => bytes(b, 32)), 'encoding')
  }
  const slot = H(api.encode(['pqmail/b/slot/1', cfg.anchor, local]))
  const stateRoot = evalSparseRoot(leaf, slot, bitmap, stateSiblings)
  let logRoot = H(Buffer.from([0]), stateRoot)
  let i = 0
  for (let index = BigInt(size) - 1n; index > 0n; index >>= 1n) {
    if (index & 1n) {
      requireProof(i < path.length, 'inclusion')
      logRoot = parent(path[i++], logRoot)
    }
  }
  requireProof(i === path.length, 'inclusion')
  const head = api.encode(['pqmail/b/head/1', cfg.anchor, size, logRoot, issued])
  for (const [key, signature] of [[cfg.keys[0], logSig], [cfg.keys[1], witnessSig]]) {
    requireProof(bytes(signature, 3309) && api.signatureValid({ alg: -49, pub: key }, head, signature), 'signature')
  }
  if (prior) {
    requireProof(prior.anchor.equals(cfg.anchor) && size >= prior.position && issued >= prior.issued, 'checkpoint')
    if (size === prior.position) requireProof(logRoot.equals(prior.root) && issued === prior.issued, 'checkpoint')
  }
  if (!prior || size === prior.position) requireProof(consistency.length === 0, 'consistency')
  else requireProof(consistent(BigInt(prior.position), prior.root, BigInt(size), logRoot, consistency), 'consistency')
  return { anchor: cfg.anchor, position: size, root: logRoot, stateRoot, slot, issued, head }
}

function stateHead(proof, leaf, cfg, local, prior, api) {
  requireProof(proof.length === 5, 'encoding')
  const [height, issued, bitmap, siblings, sigs] = proof
  const slot = H(api.encode(['pqmail/c/slot/1', cfg.domain, local]))
  const root = evalSparseRoot(leaf, slot, bitmap, siblings)
  const head = api.encode(['pqmail/c/head/1', cfg.anchor, height, root, issued])
  requireProof(Array.isArray(sigs) && sigs.length >= cfg.threshold && sigs.length <= cfg.keys.length, 'quorum')
  let previous = -1
  for (const vote of sigs) {
    requireProof(Array.isArray(vote) && vote.length === 2, 'encoding')
    const [i, sig] = vote
    requireProof(Number.isInteger(i) && i > previous && i < cfg.keys.length, 'quorum')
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
  requireProof(Array.isArray(proof) && posU64(proof[0]) && nonNegI64(proof[1]), 'encoding')
  const issued = proof[1]
  requireProof(
    BigInt(issued) >= BigInt(bundle.payload.get(4)) &&
      BigInt(issued) <= BigInt(now) + MAX_CLOCK_SKEW &&
      BigInt(now) - BigInt(issued) < 3600n,
    'freshness',
  )
  const digest = H(bundle.payloadBytes)
  const version = bundle.payload.get(3)
  const leaf = H(Buffer.from([0]), api.encode([bundle.address, version, digest]))
  const next = cfg.type === 'pqmail-kt/1'
    ? logHead(proof, leaf, cfg, id.lookup, checkpoint, api)
    : stateHead(proof, leaf, cfg, id.lookup, checkpoint, api)
  if (bundlePin) api.checkUpdate(bundlePin, bundle, now, 'verified')
  return {
    checkpoint: next,
    bundlePin: {
      address: bundle.address,
      version,
      subject: bundle.payload.get(9),
      hash: digest,
      signing: bundle.signing,
      verified: true,
    },
  }
}

function config(type, domain, keys, threshold, encode) {
  requireProof(keys.every((key) => bytes(key, 1952)), 'trust root')
  if (type === 'pqmail-kt/1') {
    requireProof(keys.length === 2 && !keys[0].equals(keys[1]), 'trust root')
    return { type, domain, keys, anchor: H(encode(['pqmail/b/anchor/1', domain, ...keys])) }
  }
  const sorted = [...keys].sort(Buffer.compare)
  requireProof(
    sorted.length >= 1 &&
      sorted.length <= 64 &&
      Number.isInteger(threshold) &&
      threshold >= 1 &&
      threshold <= sorted.length &&
      sorted.every((k, i) => i === 0 || !sorted[i - 1].equals(k)),
    'trust root',
  )
  return { type, domain, threshold, keys: sorted, anchor: H(encode(['pqmail/c/anchor/1', domain, threshold, sorted])) }
}

export function verifyProfileVectors(profile, v, api) {
  const type = profile === 'profile-b' ? 'pqmail-kt/1' : 'pqmail-state/1'
  assert.equal(v.schema, type + '-vectors')
  assert.equal(v.spec_version, '0.5')
  const cfg = config(type, v.domain, v.trust_roots.map((r) => b64(r.public_key_b64)), v.threshold ?? 0, api.encode)
  assert.equal(cfg.anchor.toString('hex'), v.anchor_hex)
  assert.equal(api.mailboxIdentity(v.target).lookup, v.lookup_local)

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
      trust = config(type, cfg.domain, keys, cfg.threshold ?? 0, api.encode)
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
    const expectedRootHex = sample.log_root_hex ?? sample.root_hex
    assert.equal(result.checkpoint.root.toString('hex'), expectedRootHex, test.name)
    if (sample.state_root_hex) assert.equal(result.checkpoint.stateRoot.toString('hex'), sample.state_root_hex, test.name)
    assert.equal(result.checkpoint.head.toString('hex'), sample.head_cbor_hex, test.name)
    assert.equal(result.checkpoint.issued, sample.issued_at, test.name)
    if (result.checkpoint.slot) assert.equal(result.checkpoint.slot.toString('hex'), sample.slot_hex)
    const bindings = new Map(prior?.bindings).set(mailbox, result.bundlePin)
    accepted.set(test.sample, { checkpoint: result.checkpoint, bindings })
  }
  assert.equal(accepted.size, Object.keys(v.samples).length, 'all positive samples must be opened')
  console.log(`Verified ${v.cases.length} ${type} v0.5 cases, including bitmap compression & domain-wide checkpoints.`)
}
