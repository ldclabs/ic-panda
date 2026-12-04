// Sender side of the optional directory profiles. All keys and clocks are public fixtures.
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
const bindingLeaf = (cbor, address, digest) => hash(Buffer.from([0]), cbor([address, digest]))

function example(wire, root, head, time) {
  return { bundle_cose_b64: b64(wire), root_hex: hex(root), head_cbor_hex: hex(head), issued_at: time }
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

function flipped(bytes) {
  const changed = Buffer.from(bytes)
  changed[0] ^= 1
  return changed
}

export function generateLogVectors({ cbor, first, second, authority, attach }) {
  const log = authority('directory-log', 0xb1)
  const witness = authority('directory-witness', 0xb2)
  const anchor = hash(cbor(['pqmail/b/anchor/1', domain, pub(log), pub(witness)]))
  const history = [first, second]
  while (history.length < 5) {
    const prev = history.at(-1)
    history.push(new Map([...prev, [3, prev.get(3) + 1], [4, prev.get(4) + 60], [8, hash(cbor(prev))]]))
  }
  const digests = history.map((f) => hash(cbor(f)))
  const leaves = digests.map((digest) => bindingLeaf(cbor, first.get(2), digest))

  function checkpoint(size, from) {
    const tree = leaves.slice(0, size)
    const root = merkleRoot(tree)
    const fields = history[size - 1]
    const time = fields.get(4) + 5
    const head = cbor(['pqmail/b/head/1', anchor, lookup, size, root, time])
    const proof = [size, time, lastPath(tree), from ? subproof(from, tree, true) : [], log.sign(head), witness.sign(head)]
    return { proof, sample: example(attach(fields, 'pqmail-kt/1', proof), root, head, time) }
  }
  const initial = checkpoint(3, 0)
  const updated = checkpoint(5, 3)
  const [size, time, path, consistency, logSig, witnessSig] = updated.proof
  return {
    schema: 'pqmail-kt/1-vectors', domain, target, lookup_local: lookup, anchor_hex: hex(anchor),
    trust_roots: [keyFixture(log), keyFixture(witness)],
    leaf_inputs: digests.map((digest, i) => ({ address: first.get(2), payload_sha256_hex: hex(digest), leaf_hex: hex(leaves[i]) })),
    samples: { initial: initial.sample, updated: updated.sample },
    // Complete replacement bytes for trust-proof[2]. Everything else in the named sample is unchanged.
    invalid_proofs_b64: {
      consistency: b64(cbor([size, time, path, [flipped(consistency[0]), ...consistency.slice(1)], logSig, witnessSig])),
      witness: b64(cbor([size, time, path, consistency, logSig, flipped(witnessSig)])),
      // Valid RFC 9162 inclusion for index 2 of 5; PQMail requires index 4.
      historical: b64(cbor([size, time, [leaves[3], merkleRoot(leaves.slice(0, 2)), leaves[4]], consistency, logSig, witnessSig])),
    },
    cases: [
      { name: 'bootstrap', sample: 'initial', expect: 'accept' },
      { name: 'unchanged', sample: 'initial', prior: 'initial', expect: 'accept' },
      { name: 'append-3-to-5', sample: 'updated', prior: 'initial', expect: 'accept' },
      { name: 'append-from-wrong-checkpoint', sample: 'updated', expect: 'consistency' },
      { name: 'historical-leaf', sample: 'initial', invalid_proof: 'historical', prior: 'initial', now: time, expect: 'inclusion' },
      { name: 'wrong-bundle', sample: 'initial', proof_from: 'updated', prior: 'initial', now: time, expect: 'signature' },
      { name: 'corrupt-consistency', sample: 'updated', prior: 'initial', invalid_proof: 'consistency', expect: 'consistency' },
      { name: 'corrupt-witness-signature', sample: 'updated', prior: 'initial', invalid_proof: 'witness', expect: 'signature' },
      { name: 'size-rollback', sample: 'initial', prior: 'updated', expect: 'checkpoint' },
      { name: 'same-size-conflict', sample: 'initial', prior: 'initial', prior_root_hex: '00'.repeat(32), expect: 'checkpoint' },
      { name: 'wrong-mailbox', sample: 'initial', target: 'other@provider-a.example', expect: 'mailbox' },
      { name: 'untrusted-log', sample: 'initial', replace_root: [0, b64(pub(authority('other-log', 0xb3)))], expect: 'signature' },
      { name: 'stripped-proof', sample: 'updated', prior: 'initial', copies: 0, expect: 'profile' },
      { name: 'duplicate-proof', sample: 'initial', copies: 2, expect: 'profile' },
      { name: 'future', sample: 'initial', now: initial.sample.issued_at - 1, expect: 'freshness' },
      { name: 'expired', sample: 'updated', prior: 'initial', now: time + 3600, expect: 'freshness' },
    ],
  }
}

// Materialize only the occupied nodes at each level. Collect the target's sibling
// before reducing the level, including the prescribed default for an empty side.
function statePath(cbor, records, wanted) {
  const index = (local) => BigInt('0x' + hex(hash(cbor(['pqmail/c/slot/1', domain, local]))))
  let nodes = new Map(records.map((r) => [
    index(r.lookup_local), bindingLeaf(cbor, r.address, Buffer.from(r.payload_sha256_hex, 'hex')),
  ]))
  let empty = hash(Buffer.from([2]))
  let slot = index(wanted)
  const siblings = []
  for (let depth = 0; depth < 256; depth++) {
    siblings.push(nodes.get(slot ^ 1n) ?? empty)
    const parents = new Map()
    for (const child of nodes.keys()) {
      const left = child & ~1n
      parents.set(child >> 1n, node(nodes.get(left) ?? empty, nodes.get(left + 1n) ?? empty))
    }
    nodes = parents
    empty = node(empty, empty)
    slot >>= 1n
  }
  return { root: nodes.get(0n), siblings: Buffer.concat(siblings) }
}

export function generateStateVectors({ cbor, first, second, authority, encryptionKey, attach }) {
  const validators = [0xc1, 0xc2, 0xc3, 0xc4].map((byte, i) => authority('validator-' + i, byte))
    .sort((a, b) => Buffer.compare(pub(a), pub(b)))
  const anchor = hash(cbor(['pqmail/c/anchor/1', domain, validators.map(pub)]))
  const otherSigner = authority('directory-mailbox', 0xd1)
  const other = new Map([...first, [2, 'mailto:Directory@provider-a.example'], [6, [encryptionKey(0xd2)]],
    [7, [new Map([[1, otherSigner.key], [2, first.get(4)]])]]])
  const record = (local, fields) => ({
    lookup_local: local, address: fields.get(2), payload_sha256_hex: hex(hash(cbor(fields))),
  })
  function checkpoint(height, time, fields, indices, local = lookup) {
    const records = [record(lookup, fields), record('directory', other)]
    const { root, siblings } = statePath(cbor, records, local)
    const head = cbor(['pqmail/c/head/1', anchor, height, root, time])
    const proof = [height, time, siblings, indices.map((i) => [i, validators[i].sign(head)])]
    const wire = local === lookup
      ? attach(fields, 'pqmail-state/1', proof)
      : attach(other, 'pqmail-state/1', proof, otherSigner)
    const slot = hash(cbor(['pqmail/c/slot/1', domain, local]))
    return { proof, sample: { ...example(wire, root, head, time), target: local + '@' + domain, slot_hex: hex(slot), records } }
  }
  const initial = checkpoint(40, second.get(4) - 30, first, [0, 1, 3])
  const updated = checkpoint(42, second.get(4) + 5, second, [0, 2, 3])
  const neighbor = checkpoint(40, initial.sample.issued_at, first, [0, 1, 3], 'directory')
  const [height, time, path, sigs] = updated.proof
  return {
    schema: 'pqmail-state/1-vectors', domain, target, lookup_local: lookup, anchor_hex: hex(anchor),
    trust_roots: validators.map(keyFixture),
    samples: { initial: initial.sample, updated: updated.sample, neighbor: neighbor.sample },
    invalid_proofs_b64: {
      quorum: b64(cbor([height, time, path, sigs.slice(0, 2)])),
      duplicate: b64(cbor([height, time, path, [sigs[0], sigs[0], sigs[2]]])),
      sibling: b64(cbor([height, time, flipped(path), sigs])),
      vote: b64(cbor([height, time, path, [sigs[0], sigs[1], [sigs[2][0], flipped(sigs[2][1])]]])),
    },
    cases: [
      { name: 'bootstrap', sample: 'initial', expect: 'accept' },
      { name: 'same-finalized-height', sample: 'initial', prior: 'initial', expect: 'accept' },
      { name: 'same-root-other-mailbox', sample: 'neighbor', prior: 'initial', expect: 'accept' },
      { name: 'advance', sample: 'updated', prior: 'initial', expect: 'accept' },
      { name: 'not-a-quorum', sample: 'updated', invalid_proof: 'quorum', expect: 'quorum' },
      { name: 'duplicate-validator', sample: 'updated', invalid_proof: 'duplicate', expect: 'quorum' },
      { name: 'wrong-state-path', sample: 'updated', invalid_proof: 'sibling', expect: 'signature' },
      { name: 'invalid-third-vote', sample: 'updated', invalid_proof: 'vote', expect: 'signature' },
      { name: 'wrong-bundle', sample: 'initial', proof_from: 'updated', now: time, expect: 'signature' },
      { name: 'height-rollback', sample: 'initial', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'other-mailbox-height-rollback', sample: 'neighbor', prior: 'updated', now: time, expect: 'checkpoint' },
      { name: 'same-height-conflict', sample: 'updated', prior: 'updated', prior_root_hex: '00'.repeat(32), expect: 'checkpoint' },
      { name: 'wrong-domain', sample: 'updated', target: 'alice@other.example', expect: 'mailbox' },
      { name: 'different-validator-set', sample: 'initial', replace_root: [2, b64(pub(authority('other-validator', 0xc5)))], expect: 'signature' },
      { name: 'stripped-proof', sample: 'updated', prior: 'initial', copies: 0, expect: 'profile' },
      { name: 'future', sample: 'updated', now: time - 1, expect: 'freshness' },
      { name: 'expired', sample: 'updated', now: time + 3600, expect: 'freshness' },
    ],
  }
}
