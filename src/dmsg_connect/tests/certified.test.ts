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
  const pqKey = Uint8Array.from([0x70, 0x71, 0x2f, ...f.accountId])
  const sec = canonical({ ...policy, issuer: f.issuer, account_id: f.accountId, home_user: f.home,
    security_epoch: 7, content_root_generation: 2, devices_root: digest('dmsg/devices/v1', wire) })
  const pq = canonical({ schema: 1, account_id: f.accountId, home_user: f.home, security_epoch: 7,
    content_root_generation: 2, pq_keys_root: digest('dmsg/pq-keys/v1', new Map([[id, commitment]])) })
  const tree = [1, [2, f.accountId, [3, sec]], [2, pqKey, [3, pq]]]
  const proof = await f.certified(f.home, f.accountId, sec, [f.accountId], f.now, tree)
  const entries = [
    { key: f.accountId, value: [sec], witness: canonical(tree) },
    { key: pqKey, value: [pq], witness: canonical(tree) }
  ]
  t.mock.method(user, 'security_snapshot_with_pq_batch', async () => ({
    Ok: { ...proof, schema: 1, canister: Principal.fromUint8Array(f.home), entries }
  }))
  const keys = [{ ...commitment, device_id: id, kem_pub: pk }]
  let getKeysCalls = 0
  Object.assign(user, {
    get_device_pq_commitments: async () => {
      throw new Error("Canister has no query method 'get_device_pq_commitments'")
    },
    get_device_pq_keys: async () => {
      getKeysCalls += 1
      return { Ok: { commitments: [[id, commitment]], keys } }
    }
  })
  assert.deepEqual((await reader.account(home, f.accountId)).devices[0].pq_pub, pk)
  assert.equal(getKeysCalls, 1)

  // Prefer `get_device_pq_commitments` + public relay content-addressed blob fetch,
  // avoiding on-chain `get_device_pq_keys` completely on cache hit.
  let fetchMode: 'ok' | 'miss' | 'tamper' = 'ok'
  let fetchedUrl = ''
  const wrongPk = xwingPublic(new Uint8Array(32).fill(99))
  t.mock.method(globalThis, 'fetch', async (url: string | URL) => {
    fetchedUrl = String(url)
    if (fetchMode === 'miss') return new Response(null, { status: 404 })
    const body = new Uint8Array(fetchMode === 'ok' ? pk : wrongPk)
    return new Response(body, {
      status: 200,
      headers: { 'content-type': 'application/octet-stream', 'content-length': String(body.length) }
    })
  })
  Object.assign(user, {
    get_device_pq_commitments: async () => ({ Ok: { commitments: [[id, commitment]], keys: [] } })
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

  // Tampered relay bytes fail closed without accepting forged keys.
  fetchMode = 'tamper'
  await assert.rejects(
    () => relayReader.account(home, f.accountId),
    error => error instanceof ConnectError && error.code === 'INTEGRITY_FAILED'
  )

  // Missing from both relay and canister fails closed.
  fetchMode = 'miss'
  keys.length = 0
  await assert.rejects(() => relayReader.account(home, f.accountId), /Missing committed PQ key/)
  await assert.rejects(() => reader.account(home, f.accountId), /Missing committed PQ key/)
  entries[1].value = []
  await assert.rejects(() => reader.account(home, f.accountId), error => error instanceof Error && error.message.includes('INTEGRITY_FAILED'))
})
