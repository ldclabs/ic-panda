// Deterministic generator for optional directory proof profiles (Draft v0.5):
// - Profile B (`pqmail-kt/1`): domain-wide bitmap sparse tree anchored in a witnessed RFC 9162 epoch log
// - Profile C (`pqmail-state/1`): domain-wide bitmap sparse tree authenticated by a configurable t-of-n quorum
import { createHash } from 'node:crypto'

const domain = 'provider-a.example'
const target = 'Alice@Provider-A.Example'
const lookup = 'alice'
const hash = (...bytes) => createHash('sha256').update(Buffer.concat(bytes)).digest()
const node = (left, right) => hash(Buffer.from([1]), left, right)
const hex = (bytes) => bytes.toString('hex')
const b64 = (bytes) => bytes.toString('base64')
const pub = (signer) => signer.key.get(-1)
const keyFixture = (signer) => ({ seed_hex: hex(signer.seeds.mldsa65_seed_hex), public_key_b64: b64(pub(signer)) })
const bindingLeaf = (cbor, address, version, digest) => hash(Buffer.from([0]), cbor([address, version, digest]))

// Precompute default empty hashes for levels 0..255
const EMPTY_HASHES = (() => {
  const out = [hash(Buffer.from([2]))]
  for (let i = 1; i < 256; i++) out.push(node(out[i - 1], out[i - 1]))
  return out
})()

function flipped(bytes) {
  const changed = Buffer.from(bytes)
  changed[0] ^= 1
  return changed
}

// RFC 9162 recursive definitions of MTH, PATH(last) and SUBPROOF.
function split(leaves) {
  const k = 2 ** Math.floor(Math.log2(leaves.length - 1))
  return [leaves.slice(0, k), leaves.slice(k)]
}

function merkleRoot(leaves) {
  if (leaves.length === 1) return leaves[0]
  const [left, right] = split(leaves)
  return node(merkleRoot(left), merkleRoot(right))
}

function lastPath(leaves) {
  if (leaves.length === 1) return []
  const [left, right] = split(leaves)
  return [...lastPath(right), merkleRoot(left)]
}

function subproof(m, leaves, known) {
  if (m === leaves.length) return known ? [] : [merkleRoot(leaves)]
  const [left, right] = split(leaves)
  if (m <= left.length) return [...subproof(m, left, known), merkleRoot(right)]
  return [...subproof(m - left.length, right, false), merkleRoot(left)]
}

// 256-level bitmap-compressed sparse Merkle tree (shared by Profile B and Profile C)
function sparsePath(cbor, slotDomain, slotScope, records, wanted) {
  const slotOf = (local) => hash(cbor([slotDomain, slotScope, local]))
  const indexOf = (local) => BigInt('0x' + hex(slotOf(local)))
  let nodes = new Map(records.map((r) => [
    indexOf(r.lookup_local),
    bindingLeaf(cbor, r.address, r.version, Buffer.from(r.payload_sha256_hex, 'hex')),
  ]))
  const wantedSlot = slotOf(wanted)
  let cursor = BigInt('0x' + hex(wantedSlot))
  const bitmap = Buffer.alloc(32, 0)
  const siblings = []
  for (let depth = 0; depth < 256; depth++) {
    const empty = EMPTY_HASHES[depth]
    const sib = nodes.get(cursor ^ 1n) ?? empty
    if (!sib.equals(empty)) {
      bitmap[31 - Math.floor(depth / 8)] |= 1 << (depth % 8)
      siblings.push(sib)
    }
    const parents = new Map()
    for (const child of nodes.keys()) {
      const left = child & ~1n
      parents.set(child >> 1n, node(nodes.get(left) ?? empty, nodes.get(left + 1n) ?? empty))
    }
    nodes = parents
    cursor >>= 1n
  }
  return { root: nodes.get(0n) ?? node(EMPTY_HASHES[255], EMPTY_HASHES[255]), bitmap, siblings, slot: wantedSlot }
}

export function generateLogVectors({ cbor, first, second, authority, encryptionKey, attach }) {
  const log = authority('directory-log', 0xb1)
  const witness = authority('directory-witness', 0xb2)
  const anchor = hash(cbor(['pqmail/b/anchor/1', domain, pub(log), pub(witness)]))
  const otherSigner = authority('directory-mailbox-b', 0xb4)
  const other = new Map([...first, [2, 'mailto:Directory@provider-a.example'], [6, [encryptionKey(0xb5)]],
    [7, [new Map([[1, otherSigner.key], [2, first.get(4)]])]]])

  // Build 5 domain epochs; Alice updates across epochs while `directory` shares the same global tree!
  const aliceHistory = [first, second]
  while (aliceHistory.length < 5) {
    const prev = aliceHistory.at(-1)
    aliceHistory.push(new Map([...prev, [3, prev.get(3) + 1], [4, prev.get(4) + 60], [8, hash(cbor(prev))]]))
  }
  const record = (local, fields) => ({
    lookup_local: local,
    address: fields.get(2),
    version: fields.get(3),
    payload_sha256_hex: hex(hash(cbor(fields))),
  })
  const epochStates = aliceHistory.map((aliceFields) => {
    const recs = [record(lookup, aliceFields), record('directory', other)]
    const { root: stateRoot } = sparsePath(cbor, 'pqmail/b/slot/1', anchor, recs, lookup)
    return { recs, stateRoot, epochLeaf: hash(Buffer.from([0]), stateRoot), fields: aliceFields }
  })
  const epochLeaves = epochStates.map((e) => e.epochLeaf)

  function buildSample(size, from, local = lookup) {
    const epoch = epochStates[size - 1]
    const { root: stateRoot, bitmap, siblings, slot } = sparsePath(cbor, 'pqmail/b/slot/1', anchor, epoch.recs, local)
    const tree = epochLeaves.slice(0, size)
    const logRoot = merkleRoot(tree)
    const time = epoch.fields.get(4) + 5
    const head = cbor(['pqmail/b/head/1', anchor, size, logRoot, time])
    const incl = lastPath(tree)
    const cons = from ? subproof(from, tree, true) : []
    const proof = [size, time, bitmap, siblings, incl, cons, log.sign(head), witness.sign(head)]
    const wire = local === lookup
      ? attach(epoch.fields, 'pqmail-kt/1', proof, size === 1 ? undefined : 'mobile')
      : attach(other, 'pqmail-kt/1', proof, otherSigner)
    return {
      proof,
      sample: {
        bundle_cose_b64: b64(wire),
        target: local + '@' + domain,
        slot_hex: hex(slot),
        state_root_hex: hex(stateRoot),
        log_root_hex: hex(logRoot),
        head_cbor_hex: hex(head),
        issued_at: time,
      },
    }
  }

  const initial = buildSample(3, 0, lookup)
  const neighbor = buildSample(3, 0, 'directory')
  const updated = buildSample(5, 3, lookup)
  const [size, time, bitmap, siblings, incl, cons, logSig, witnessSig] = updated.proof
  // Non-canonical bitmap: set bit 0 (assuming bit 0 was 0) and inject EMPTY_HASHES[0]!
  let emptyLevel = 0
  while (bitmap[31 - Math.floor(emptyLevel / 8)] & (1 << (emptyLevel % 8))) emptyLevel++
  const nonCanonicalBitmap = Buffer.from(bitmap)
  nonCanonicalBitmap[31 - Math.floor(emptyLevel / 8)] |= 1 << (emptyLevel % 8)
  let insertIdx = 0
  for (let d = 0; d < emptyLevel; d++) {
    if (bitmap[31 - Math.floor(d / 8)] & (1 << (d % 8))) insertIdx++
  }
  const nonCanonicalSiblings = [...siblings.slice(0, insertIdx), EMPTY_HASHES[emptyLevel], ...siblings.slice(insertIdx)]

  return {
    schema: 'pqmail-kt/1-vectors',
    spec_version: '0.5',
    domain,
    target,
    lookup_local: lookup,
    anchor_hex: hex(anchor),
    trust_roots: [keyFixture(log), keyFixture(witness)],
    samples: { initial: initial.sample, neighbor: neighbor.sample, updated: updated.sample },
    invalid_proofs_b64: {
      consistency: b64(cbor([size, time, bitmap, siblings, incl, [flipped(cons[0]), ...cons.slice(1)], logSig, witnessSig])),
      witness: b64(cbor([size, time, bitmap, siblings, incl, cons, logSig, flipped(witnessSig)])),
      // Valid RFC 9162 inclusion for historical epoch index 2 of 5; PQMail requires index `size - 1` (4).
      historical: b64(cbor([
        size, time,
        ...(() => {
          const old = sparsePath(cbor, 'pqmail/b/slot/1', anchor, epochStates[2].recs, lookup)
          return [old.bitmap, old.siblings]
        })(),
        [epochLeaves[3], merkleRoot(epochLeaves.slice(0, 2)), epochLeaves[4]],
        cons, logSig, witnessSig,
      ])),
      redundant_empty_sibling: b64(cbor([size, time, nonCanonicalBitmap, nonCanonicalSiblings, incl, cons, logSig, witnessSig])),
    },
    cases: [
      { name: 'bootstrap', sample: 'initial', expect: 'accept' },
      { name: 'unchanged', sample: 'initial', prior: 'initial', expect: 'accept' },
      { name: 'same-epoch-other-mailbox', sample: 'neighbor', prior: 'initial', expect: 'accept' },
      { name: 'append-3-to-5', sample: 'updated', prior: 'initial', expect: 'accept' },
      { name: 'clock-skew-accepted', sample: 'initial', now: initial.sample.issued_at - 120, expect: 'accept' },
      { name: 'append-from-wrong-checkpoint', sample: 'updated', expect: 'consistency' },
      { name: 'historical-epoch', sample: 'initial', invalid_proof: 'historical', prior: 'initial', now: time, expect: 'inclusion' },
      { name: 'redundant-empty-sibling', sample: 'updated', prior: 'initial', invalid_proof: 'redundant_empty_sibling', expect: 'encoding' },
      { name: 'wrong-bundle', sample: 'initial', proof_from: 'updated', prior: 'initial', now: time, expect: 'signature' },
      { name: 'corrupt-consistency', sample: 'updated', prior: 'initial', invalid_proof: 'consistency', expect: 'consistency' },
      { name: 'corrupt-witness-signature', sample: 'updated', prior: 'initial', invalid_proof: 'witness', expect: 'signature' },
      { name: 'size-rollback', sample: 'initial', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'other-mailbox-epoch-rollback', sample: 'neighbor', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'same-size-conflict', sample: 'initial', prior: 'initial', prior_root_hex: '00'.repeat(32), expect: 'checkpoint' },
      { name: 'wrong-mailbox', sample: 'initial', target: 'other@provider-a.example', expect: 'mailbox' },
      { name: 'untrusted-log', sample: 'initial', replace_root: [0, b64(pub(authority('other-log', 0xb3)))], expect: 'signature' },
      { name: 'stripped-proof', sample: 'updated', prior: 'initial', copies: 0, expect: 'profile' },
      { name: 'duplicate-proof', sample: 'initial', copies: 2, expect: 'profile' },
      { name: 'future-beyond-skew', sample: 'initial', now: initial.sample.issued_at - 301, expect: 'freshness' },
      { name: 'expired', sample: 'updated', prior: 'initial', now: time + 3600, expect: 'freshness' },
    ],
  }
}

export function generateStateVectors({ cbor, first, second, authority, encryptionKey, attach }) {
  // Configurable 5-of-7 BFT validator committee (demonstrating flexible t-of-n quorum)
  const threshold = 5
  const validators = [0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7]
    .map((byte, i) => authority('validator-' + i, byte))
    .sort((a, b) => Buffer.compare(pub(a), pub(b)))
  const anchor = hash(cbor(['pqmail/c/anchor/1', domain, threshold, validators.map(pub)]))
  const otherSigner = authority('directory-mailbox-c', 0xd1)
  const other = new Map([...first, [2, 'mailto:Directory@provider-a.example'], [6, [encryptionKey(0xd2)]],
    [7, [new Map([[1, otherSigner.key], [2, first.get(4)]])]]])
  const record = (local, fields) => ({
    lookup_local: local,
    address: fields.get(2),
    version: fields.get(3),
    payload_sha256_hex: hex(hash(cbor(fields))),
  })

  function checkpoint(height, time, fields, indices, local = lookup) {
    const records = [record(lookup, fields), record('directory', other)]
    const { root, bitmap, siblings, slot } = sparsePath(cbor, 'pqmail/c/slot/1', domain, records, local)
    const head = cbor(['pqmail/c/head/1', anchor, height, root, time])
    const proof = [height, time, bitmap, siblings, indices.map((i) => [i, validators[i].sign(head)])]
    const wire = local === lookup
      ? attach(fields, 'pqmail-state/1', proof, fields === first ? undefined : 'mobile')
      : attach(other, 'pqmail-state/1', proof, otherSigner)
    return {
      proof,
      sample: {
        bundle_cose_b64: b64(wire),
        target: local + '@' + domain,
        slot_hex: hex(slot),
        root_hex: hex(root),
        head_cbor_hex: hex(head),
        issued_at: time,
        proof_cbor_bytes: cbor(proof).length,
        records,
      },
    }
  }

  const initial = checkpoint(40, second.get(4) - 30, first, [0, 1, 3, 4, 6])
  const updated = checkpoint(42, second.get(4) + 5, second, [0, 2, 3, 5, 6])
  const neighbor = checkpoint(40, initial.sample.issued_at, first, [0, 1, 3, 4, 6], 'directory')
  const [height, time, bitmap, siblings, sigs] = updated.proof

  let emptyLevel = 0
  while (bitmap[31 - Math.floor(emptyLevel / 8)] & (1 << (emptyLevel % 8))) emptyLevel++
  const badBitmap = Buffer.from(bitmap)
  badBitmap[31 - Math.floor(emptyLevel / 8)] |= 1 << (emptyLevel % 8)
  let insertIdx = 0
  for (let d = 0; d < emptyLevel; d++) {
    if (bitmap[31 - Math.floor(d / 8)] & (1 << (d % 8))) insertIdx++
  }
  const badSiblings = [...siblings.slice(0, insertIdx), EMPTY_HASHES[emptyLevel], ...siblings.slice(insertIdx)]

  return {
    schema: 'pqmail-state/1-vectors',
    spec_version: '0.5',
    domain,
    threshold,
    target,
    lookup_local: lookup,
    anchor_hex: hex(anchor),
    trust_roots: validators.map(keyFixture),
    samples: { initial: initial.sample, updated: updated.sample, neighbor: neighbor.sample },
    invalid_proofs_b64: {
      quorum: b64(cbor([height, time, bitmap, siblings, sigs.slice(0, threshold - 1)])),
      duplicate: b64(cbor([height, time, bitmap, siblings, [sigs[0], sigs[0], ...sigs.slice(2)]])),
      sibling: b64(cbor([height, time, bitmap, siblings.map((s, i) => (i === 0 ? flipped(s) : s)), sigs])),
      redundant_empty_sibling: b64(cbor([height, time, badBitmap, badSiblings, sigs])),
      vote: b64(cbor([height, time, bitmap, siblings, [...sigs.slice(0, -1), [sigs.at(-1)[0], flipped(sigs.at(-1)[1])]]])),
    },
    cases: [
      { name: 'bootstrap-5-of-7', sample: 'initial', expect: 'accept' },
      { name: 'same-finalized-height', sample: 'initial', prior: 'initial', expect: 'accept' },
      { name: 'same-root-other-mailbox', sample: 'neighbor', prior: 'initial', expect: 'accept' },
      { name: 'advance', sample: 'updated', prior: 'initial', expect: 'accept' },
      { name: 'clock-skew-accepted', sample: 'updated', now: time - 120, expect: 'accept' },
      { name: 'below-threshold', sample: 'updated', invalid_proof: 'quorum', expect: 'quorum' },
      { name: 'duplicate-validator', sample: 'updated', invalid_proof: 'duplicate', expect: 'quorum' },
      { name: 'wrong-state-path', sample: 'updated', invalid_proof: 'sibling', expect: 'signature' },
      { name: 'redundant-empty-sibling', sample: 'updated', invalid_proof: 'redundant_empty_sibling', expect: 'encoding' },
      { name: 'invalid-fifth-vote', sample: 'updated', invalid_proof: 'vote', expect: 'signature' },
      { name: 'wrong-bundle', sample: 'initial', proof_from: 'updated', now: time, expect: 'signature' },
      { name: 'height-rollback', sample: 'initial', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'other-mailbox-height-rollback', sample: 'neighbor', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'same-height-conflict', sample: 'updated', prior: 'updated', prior_root_hex: '00'.repeat(32), expect: 'checkpoint' },
      { name: 'wrong-domain', sample: 'updated', target: 'alice@other.example', expect: 'mailbox' },
      { name: 'different-validator-set', sample: 'initial', replace_root: [2, b64(pub(authority('other-validator', 0xc9)))], expect: 'signature' },
      { name: 'stripped-proof', sample: 'updated', prior: 'initial', copies: 0, expect: 'profile' },
      { name: 'future-beyond-skew', sample: 'updated', now: time - 301, expect: 'freshness' },
      { name: 'expired', sample: 'updated', now: time + 3600, expect: 'freshness' },
    ],
  }
}
