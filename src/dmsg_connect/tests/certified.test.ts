import assert from 'node:assert/strict'
import { test } from 'node:test'
import { Actor, HttpAgent } from '@icp-sdk/core/agent'
import { Principal } from '@icp-sdk/core/principal'
import { Certified } from '../src/certified.ts'
import { canonical, digest } from '../src/codec.ts'
import type { CertifiedBatch } from 'dmsg-sdk/ic'
import { XWING_SUITE, pqKemKeyDigest, xwingPublic } from 'dmsg-sdk/pqc'
import { ConnectError } from '../src/errors.ts'
// Reuse the SDK synthetic authority as the public profile-reader tests do.
const fixtureUrl = new URL('../../../packages/dmsg-sdk/tests/principal-fixture.ts', import.meta.url)
const f = await import(fixtureUrl.href)

test('bridge reads certified legacy and opt-in recovery policies, rejecting missing or ambiguous flags', async t => {
  t.mock.method(Date, 'now', () => Number(f.now))
  t.mock.method(HttpAgent, 'create', async () => ({}))
  const id = new Uint8Array(32).fill(4)
  const input = { device_id: id, signing_pub: id, hpke_pub: id, role: 'Administrator', capabilities: ['VaultUnlock', 'WalletApprove'] }
  const device = { input, added_at: 0n, added_by: null, revoked_at: null, next_sequence: 0n }
  const wire = new Map([[id, device]])
  const candidDevice = { ...device, input: { ...input, role: { Administrator: null }, capabilities: [{ VaultUnlock: null }, { WalletApprove: null }] }, added_by: [], revoked_at: [] }
  let policy: Record<string, unknown> = { schema: 4 }
  const user = {
    security_snapshot_with_pq_batch: async () => { throw new Error("Canister has no query method 'security_snapshot_with_pq_batch'") },
    get_device_bundle: async () => ({ Ok: [{}, [[id, candidDevice]]] }),
    security_snapshot_batch: async () => {
      const proof: CertifiedBatch = await f.certified(f.home, f.accountId, canonical({ ...policy, issuer: f.issuer, account_id: f.accountId, home_user: f.home, devices_root: digest('dmsg/devices/v1', wire) }))
      return { Ok: { ...proof, schema: Number(proof.schema), canister: Principal.fromUint8Array(proof.canister), entries: proof.entries.map(e => ({ ...e, value: e.value === null ? [] : [e.value] })) } }
    }
  }
  const home = Principal.fromUint8Array(f.home).toText()
  t.mock.method(Actor, 'createActor', (_idl: unknown, options: { canisterId: string | Principal }) => String(options.canisterId) === home ? user : { get_handle_config: async () => ({ user_homes: [Principal.fromUint8Array(f.home)] }) })
  const reader = new Certified({ host: 'http://127.0.0.1:1', rootKey: f.rootKey, handle: 'aaaaa-aa', commerce: 'aaaaa-aa' })
  for (const value of [{ schema: 4 }, { schema: 5, recovery_enabled: false }, { schema: 5, recovery_enabled: true }]) {
    policy = value
    const account = await reader.account(home, f.accountId)
    assert.equal(account.devices[0].active, true)
    assert.deepEqual(account.devices[0].capabilities, ['VaultUnlock', 'WalletApprove'])
  }
  for (const value of [{ schema: 5 }, { schema: 4, recovery_enabled: false }, { schema: 5, recovery_enabled: 'false' }]) {
    policy = value
    await assert.rejects(() => reader.account(home, f.accountId), error => error instanceof ConnectError && error.code === 'INTEGRITY_FAILED')
  }
  policy = { schema: 5, recovery_enabled: false }
  t.mock.method(user, 'security_snapshot_with_pq_batch', async () => { throw new Error('temporarily unavailable') })
  await assert.rejects(() => reader.account(home, f.accountId), /temporarily unavailable/)
  t.mock.method(user, 'security_snapshot_with_pq_batch', user.security_snapshot_batch)
  await assert.rejects(() => reader.account(home, f.accountId), /Missing PQ witness/)

  const pk = xwingPublic(new Uint8Array(32).fill(23))
  const commitment = { kem_suite: XWING_SUITE, kem_digest: pqKemKeyDigest(XWING_SUITE, pk) }
  const otherId = new Uint8Array(32).fill(5)
  const otherPk = xwingPublic(otherId)
  const otherCommitment = { kem_suite: XWING_SUITE, kem_digest: pqKemKeyDigest(XWING_SUITE, otherPk) }
  const commitments = [[id, commitment], [otherId, otherCommitment]] as const
  wire.set(otherId, { ...device, input: { ...input, device_id: otherId, capabilities: ['FormalApprove'] } })
  const otherDevice = { ...candidDevice, input: { ...candidDevice.input, device_id: otherId, capabilities: [{ FormalApprove: null }] } }
  Object.assign(user, { get_device_bundle: async () => ({ Ok: [{}, [[id, candidDevice], [otherId, otherDevice]]] }) })
  const pqKey = Uint8Array.from([0x70, 0x71, 0x2f, ...f.accountId])
  const sec = canonical({ ...policy, issuer: f.issuer, account_id: f.accountId, home_user: f.home,
    security_epoch: 7, content_root_generation: 2, devices_root: digest('dmsg/devices/v1', wire) })
  const pq = canonical({ schema: 1, account_id: f.accountId, home_user: f.home, security_epoch: 7,
    content_root_generation: 2, pq_keys_root: digest('dmsg/pq-keys/v1', new Map(commitments)) })
  const tree = [1, [2, f.accountId, [3, sec]], [2, pqKey, [3, pq]]]
  const proof = await f.certified(f.home, f.accountId, sec, [f.accountId], f.now, tree)
  const entries = [
    { key: f.accountId, value: [sec], witness: canonical(tree) },
    { key: pqKey, value: [pq], witness: canonical(tree) }
  ]
  t.mock.method(user, 'security_snapshot_with_pq_batch', async () => ({
    Ok: { ...proof, schema: 1, canister: Principal.fromUint8Array(f.home), entries }
  }))
  const keys = [
    { ...commitment, device_id: id, kem_pub: pk },
    { ...otherCommitment, device_id: otherId, kem_pub: otherPk }
  ]
  let getKeysCalls = 0
  Object.assign(user, {
    get_device_pq_commitments: async () => {
      throw new Error("Canister has no query method 'get_device_pq_commitments'")
    },
    get_device_pq_keys: async (_account: unknown, ids: Uint8Array[]) => {
      getKeysCalls += 1
      return { Ok: { commitments, keys: keys.filter(key => !ids.length || ids.some(value => Buffer.from(value).equals(key.device_id))) } }
    }
  })
  assert.deepEqual((await reader.account(home, f.accountId)).devices[0].pq_pub, pk)
  assert.equal(getKeysCalls, 1)

  // A device added, then its keys, between the queries: the account is read again.
  const bundle = { Ok: [{}, [[id, candidDevice], [otherId, otherDevice]]] }
  const bundles = [{ Ok: [{}, [[id, candidDevice]]] }, bundle, bundle]
  const heldCommitments = [[[id, commitment]], commitments]
  Object.assign(user, {
    get_device_bundle: async () => bundles.shift(),
    get_device_pq_keys: async () => ({ Ok: { commitments: heldCommitments.shift(), keys } })
  })
  assert.equal((await reader.account(home, f.accountId)).devices.length, 2)
  assert.equal(bundles.length, 0)
  assert.equal(heldCommitments.length, 0)
  Object.assign(user, {
    get_device_bundle: async () => bundle,
    get_device_pq_keys: async (_account: unknown, ids: Uint8Array[]) => {
      getKeysCalls += 1
      return { Ok: { commitments, keys: keys.filter(key => !ids.length || ids.some(value => Buffer.from(value).equals(key.device_id))) } }
    }
  })

  // Prefer `get_device_pq_commitments` + public relay content-addressed blob fetch,
  // avoiding on-chain `get_device_pq_keys` completely on cache hit.
  let fetchMode: 'ok' | 'miss' | 'tamper' | 'malformed' | 'mixed' | 'oversized' = 'ok'
  let cancelled = false
  let fetchedUrl = ''
  const wrongPk = xwingPublic(new Uint8Array(32).fill(99))
  const malformedPk = new Uint8Array(pk.length).fill(0xff)
  t.mock.method(globalThis, 'fetch', async (url: string | URL, init: RequestInit) => {
    fetchedUrl = String(url)
    assert.ok(init.signal)
    const first = fetchedUrl.endsWith(Buffer.from(commitment.kem_digest).toString('hex'))
    if (first && fetchMode === 'mixed') {
      return new Response(new ReadableStream({ start(controller) { controller.error(new TypeError('body interrupted')) } }))
    }
    if (first && fetchMode === 'oversized') {
      return new Response(new ReadableStream({
        pull(controller) { controller.enqueue(new Uint8Array(1300)) },
        cancel() { cancelled = true }
      }))
    }
    if (fetchMode === 'miss') return new Response(null, { status: 404 })
    const body = new Uint8Array(
      fetchMode === 'tamper' ? wrongPk : fetchMode === 'malformed' ? malformedPk : first ? pk : otherPk
    )
    return new Response(body, {
      status: 200,
      headers: { 'content-type': 'application/octet-stream', 'content-length': String(body.length) }
    })
  })
  Object.assign(user, {
    get_device_pq_commitments: async () => ({ Ok: { commitments, keys: [] } })
  })
  const relayReader = new Certified(
    { host: 'http://127.0.0.1:1', rootKey: f.rootKey, handle: 'aaaaa-aa', commerce: 'aaaaa-aa' },
    'https://relay.example/'
  )
  getKeysCalls = 0
  assert.deepEqual((await relayReader.account(home, f.accountId)).devices[0].pq_pub, pk)
  assert.equal(getKeysCalls, 0)
  assert.ok(fetchedUrl.startsWith('https://relay.example/public/pq-keys/kem/'))

  // Relay 404 falls back to `get_device_pq_keys(account, missingIds)`.
  fetchMode = 'miss'
  assert.deepEqual((await relayReader.account(home, f.accountId)).devices[0].pq_pub, pk)
  assert.equal(getKeysCalls, 1)

  // Tampered or syntactically invalid relay bytes fail closed as ConnectError(INTEGRITY_FAILED).
  fetchMode = 'tamper'
  await assert.rejects(
    () => relayReader.account(home, f.accountId),
    error => error instanceof ConnectError && error.code === 'INTEGRITY_FAILED'
  )
  fetchMode = 'malformed'
  await assert.rejects(
    () => relayReader.account(home, f.accountId),
    error => error instanceof ConnectError && error.code === 'INTEGRITY_FAILED'
  )

  fetchMode = 'oversized'
  await assert.rejects(() => relayReader.account(home, f.accountId), /too large/)
  assert.ok(cancelled)

  // A body read fails for the first key; the second exists only on the relay.
  fetchMode = 'mixed'
  keys.length = 1
  const mixed = await relayReader.account(home, f.accountId)
  assert.deepEqual(mixed.devices.map(device => device.pq_pub), [pk, otherPk])

  // Verifying a grant/reply needs no KEM blob. Sealing needs only the approvers' keys.
  keys.length = 0
  const previousCalls = getKeysCalls
  fetchedUrl = ''
  assert.equal((await relayReader.account(home, f.accountId, 'none')).devices.length, 2)
  assert.equal(fetchedUrl, '')
  const approvers = await relayReader.account(home, f.accountId, 'approvers')
  assert.deepEqual(approvers.devices.map(device => device.pq_pub), [undefined, otherPk])
  assert.equal(getKeysCalls, previousCalls)

  // Missing from both relay and canister fails closed.
  fetchMode = 'miss'
  keys.length = 0
  await assert.rejects(() => relayReader.account(home, f.accountId), /Missing committed PQ key/)
  await assert.rejects(() => reader.account(home, f.accountId), /Missing committed PQ key/)

  // Unknown KEM suites reject as UNSUPPORTED_PROTOCOL before fetching from the relay.
  const futureCommitment = { kem_suite: 'future-kem-v2', kem_digest: new Uint8Array(32).fill(77) }
  const futureCommitments = [[id, futureCommitment]] as const
  const futurePq = canonical({
    schema: 1,
    account_id: f.accountId,
    home_user: f.home,
    security_epoch: 7,
    content_root_generation: 2,
    pq_keys_root: digest('dmsg/pq-keys/v1', new Map(futureCommitments))
  })
  const futureTree = [1, [2, f.accountId, [3, sec]], [2, pqKey, [3, futurePq]]]
  const futureProof = await f.certified(f.home, f.accountId, sec, [f.accountId], f.now, futureTree)
  t.mock.method(user, 'security_snapshot_with_pq_batch', async () => ({
    Ok: {
      ...futureProof,
      schema: 1,
      canister: Principal.fromUint8Array(f.home),
      entries: [
        { key: f.accountId, value: [sec], witness: canonical(futureTree) },
        { key: pqKey, value: [futurePq], witness: canonical(futureTree) }
      ]
    }
  }))
  Object.assign(user, {
    get_device_pq_commitments: async () => ({ Ok: { commitments: futureCommitments, keys: [] } })
  })
  fetchedUrl = ''
  await assert.rejects(
    () => relayReader.account(home, f.accountId),
    error => error instanceof ConnectError && error.code === 'UNSUPPORTED_PROTOCOL'
  )
  assert.equal(fetchedUrl, '')

  t.mock.method(user, 'security_snapshot_with_pq_batch', async () => ({
    Ok: { ...proof, schema: 1, canister: Principal.fromUint8Array(f.home), entries }
  }))
  entries[1].value = []
  await assert.rejects(() => reader.account(home, f.accountId), error => error instanceof Error && error.message.includes('INTEGRITY_FAILED'))
})
