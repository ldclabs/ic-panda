/**
 * Certified reads the bridge page trusts instead of the relay: the handle
 * registry's user homes, an account's devices from its user home, and an
 * application's registration from commerce. Every value is checked against
 * an IC certificate no older than 60 seconds under the pinned root key.
 */
import { Actor, HttpAgent } from '@icp-sdk/core/agent'
import { IDL } from '@icp-sdk/core/candid'
import { Principal } from '@icp-sdk/core/principal'
import { decodeCanonical as decodeContract, validateApp, type AppRegistration } from 'dmsg-sdk'
import { DmsgError } from 'dmsg-sdk/errors'
import { verifyCertifiedLeaf, verifyCertifiedPath } from 'dmsg-sdk/ic'
import { XWING_PUBLIC_LEN, XWING_SUITE, pqKemKeyDigest, xwingValidatePublic } from 'dmsg-sdk/pqc'
import { decodeCanonical, digest, equal, hex } from './codec.ts'
import { ConnectError, ensure, fail } from './errors.ts'

const Error = IDL.Variant({
  NotFound: IDL.Null,
  Forbidden: IDL.Null,
  Locked: IDL.Null,
  Expired: IDL.Null,
  Unavailable: IDL.Text,
  InvalidInput: IDL.Text
})
const CertifiedBatch = IDL.Record({
  certificate: IDL.Vec(IDL.Nat8),
  schema: IDL.Nat16,
  entries: IDL.Vec(IDL.Record({ key: IDL.Vec(IDL.Nat8), value: IDL.Opt(IDL.Vec(IDL.Nat8)), witness: IDL.Vec(IDL.Nat8) })),
  canister: IDL.Principal
})
const Capability = IDL.Variant({
  FormalApprove: IDL.Null,
  ContentSign: IDL.Null,
  VaultUnlock: IDL.Null,
  RootManage: IDL.Null,
  // Deprecated: kept for decoding existing mainnet dmsg_user devices_root entries.
  PaymentOffer: IDL.Null,
  WalletApprove: IDL.Null
})
const Device = IDL.Record({
  added_at: IDL.Nat64,
  added_by: IDL.Opt(IDL.Vec(IDL.Nat8)),
  revoked_at: IDL.Opt(IDL.Nat64),
  next_sequence: IDL.Nat64,
  input: IDL.Record({
    capabilities: IDL.Vec(Capability),
    role: IDL.Variant({ Administrator: IDL.Null, Member: IDL.Null }),
    device_id: IDL.Vec(IDL.Nat8),
    hpke_pub: IDL.Vec(IDL.Nat8),
    signing_pub: IDL.Vec(IDL.Nat8)
  })
})
const VaultWriteState = IDL.Variant({ RekeyRequired: IDL.Null, Ready: IDL.Null, Uninitialized: IDL.Null })
const SecuritySnapshot = IDL.Record({
  content_root_generation: IDL.Nat64,
  account_id: IDL.Vec(IDL.Nat8),
  account_version: IDL.Nat64,
  content_root_digest: IDL.Opt(IDL.Vec(IDL.Nat8)),
  devices_root: IDL.Vec(IDL.Nat8),
  principal_updated_at: IDL.Opt(IDL.Nat64),
  schema: IDL.Nat16,
  security_epoch: IDL.Nat64,
  issuer: IDL.Text,
  home_cose: IDL.Principal,
  home_user: IDL.Principal,
  recovery_delay_ms: IDL.Nat64,
  recovery_enabled: IDL.Opt(IDL.Bool),
  vault_write_state: VaultWriteState,
  pending_recovery_digest: IDL.Opt(IDL.Vec(IDL.Nat8))
})
const DevicePqCommitment = IDL.Record({
  kem_suite: IDL.Text,
  kem_digest: IDL.Vec(IDL.Nat8),
  sig_suite: IDL.Opt(IDL.Text),
  sig_digest: IDL.Opt(IDL.Vec(IDL.Nat8))
})
const DevicePqKeyEntry = IDL.Record({
  device_id: IDL.Vec(IDL.Nat8),
  kem_suite: IDL.Text,
  kem_pub: IDL.Vec(IDL.Nat8),
  kem_digest: IDL.Vec(IDL.Nat8),
  registered_at: IDL.Nat64,
  registered_by: IDL.Vec(IDL.Nat8),
  sig_suite: IDL.Opt(IDL.Text),
  sig_pub: IDL.Opt(IDL.Vec(IDL.Nat8)),
  sig_digest: IDL.Opt(IDL.Vec(IDL.Nat8))
})
const PqSnapshot = IDL.Record({
  schema: IDL.Nat16,
  account_id: IDL.Vec(IDL.Nat8),
  home_user: IDL.Principal,
  security_epoch: IDL.Nat64,
  content_root_generation: IDL.Nat64,
  pq_keys_root: IDL.Vec(IDL.Nat8),
  pq_lock: IDL.Bool,
  pq_root_strict: IDL.Bool,
  pq_since_generation: IDL.Opt(IDL.Nat64),
  offline_recovery_digest: IDL.Opt(IDL.Vec(IDL.Nat8)),
  content_root_reset_generation: IDL.Opt(IDL.Nat64)
})
const DevicePqKeysBundle = IDL.Record({
  snapshot: IDL.Opt(PqSnapshot),
  commitments: IDL.Vec(IDL.Tuple(IDL.Vec(IDL.Nat8), DevicePqCommitment)),
  keys: IDL.Vec(DevicePqKeyEntry)
})
const userIdl: IDL.InterfaceFactory = () =>
  IDL.Service({
    security_snapshot_batch: IDL.Func(
      [IDL.Vec(IDL.Vec(IDL.Nat8))],
      [IDL.Variant({ Ok: CertifiedBatch, Err: Error })],
      ['query']
    ),
    security_snapshot_with_pq_batch: IDL.Func(
      [IDL.Vec(IDL.Vec(IDL.Nat8))],
      [IDL.Variant({ Ok: CertifiedBatch, Err: Error })],
      ['query']
    ),
    get_device_bundle: IDL.Func(
      [IDL.Vec(IDL.Nat8)],
      [IDL.Variant({ Ok: IDL.Tuple(SecuritySnapshot, IDL.Vec(IDL.Tuple(IDL.Vec(IDL.Nat8), Device))), Err: Error })],
      ['query']
    ),
    get_device_pq_commitments: IDL.Func(
      [IDL.Vec(IDL.Nat8)],
      [IDL.Variant({ Ok: DevicePqKeysBundle, Err: Error })],
      ['query']
    ),
    get_device_pq_keys: IDL.Func(
      [IDL.Vec(IDL.Nat8), IDL.Vec(IDL.Vec(IDL.Nat8))],
      [IDL.Variant({ Ok: DevicePqKeysBundle, Err: Error })],
      ['query']
    )
  })
const commerceIdl: IDL.InterfaceFactory = () =>
  IDL.Service({
    integration_configuration_certificate: IDL.Func(
      [IDL.Text, IDL.Opt(IDL.Text)],
      [IDL.Variant({ Ok: CertifiedBatch, Err: Error })],
      ['query']
    )
  })
const handleIdl: IDL.InterfaceFactory = () =>
  IDL.Service({
    get_handle_config: IDL.Func(
      [],
      [
        IDL.Record({
          max_pending: IDL.Nat32,
          issuer_namespace: IDL.Text,
          ledger: IDL.Principal,
          environment: IDL.Variant({ Local: IDL.Null, Staging: IDL.Null, Production: IDL.Null }),
          ledger_fee: IDL.Nat,
          registration_homes: IDL.Vec(IDL.Principal),
          governance: IDL.Principal,
          user_homes: IDL.Vec(IDL.Principal)
        })
      ],
      ['query']
    )
  })

type Batch = {
  certificate: Uint8Array | number[]
  schema: number
  entries: { key: Uint8Array | number[]; value: [] | [Uint8Array | number[]]; witness: Uint8Array | number[] }[]
  canister: Principal
}
type Answer<T> = { Ok: T } | { Err: Record<string, unknown> }
const bytes = (v: Uint8Array | number[]) => Uint8Array.from(v)

function ok<T>(answer: Answer<T>): T {
  if ('Ok' in answer) return answer.Ok
  const code = Object.keys(answer.Err)[0]
  fail(code === 'NotFound' ? 'NOT_FOUND' : 'UNAVAILABLE', code)
}

function view(batch: Batch) {
  return {
    schema: BigInt(batch.schema),
    canister: batch.canister.toUint8Array(),
    certificate: bytes(batch.certificate),
    entries: batch.entries.map((e) => ({
      key: bytes(e.key),
      value: e.value.length ? bytes(e.value[0]!) : null,
      witness: bytes(e.witness)
    }))
  }
}

/** An account device as the certified set describes it. */
export interface CertifiedDevice {
  device_id: Uint8Array
  signing_pub: Uint8Array
  hpke_pub: Uint8Array
  /** Certified 1,216-byte X-Wing public key when registered under `pq/<account>`. */
  pq_pub?: Uint8Array
  capabilities: string[]
  active: boolean
}

export function isApprover(device: CertifiedDevice): boolean {
  return device.active && device.capabilities.includes('FormalApprove')
}

export interface CertifiedAccount {
  issuer: string
  home: Principal
  devices: CertifiedDevice[]
  at: bigint
}

export interface IcConfig {
  host: string
  rootKey: Uint8Array
  handle: string
  commerce: string
}

export type { AppRegistration }

export type CandidPqCommitment = {
  kem_suite: string
  kem_digest: Uint8Array | number[]
  sig_suite?: [] | [string]
  sig_digest?: [] | [Uint8Array | number[]]
}

export type WirePqCommitment = {
  kem_suite: string
  kem_digest: Uint8Array
  sig_suite?: string
  sig_digest?: Uint8Array
}

export function buildPqCommitmentMap(
  commitments: [Uint8Array | number[], CandidPqCommitment][]
): Map<Uint8Array, WirePqCommitment> {
  return new Map(
    commitments.map(([id, c]) => {
      const entry: WirePqCommitment = {
        kem_suite: c.kem_suite,
        kem_digest: bytes(c.kem_digest)
      }
      if (c.sig_suite?.[0] !== undefined) entry.sig_suite = c.sig_suite[0]
      if (c.sig_digest?.[0] !== undefined) entry.sig_digest = bytes(c.sig_digest[0])
      return [bytes(id), entry]
    })
  )
}

/** Waits, in ms, before each read of an account that keeps changing between its queries. */
const CONVERGENCE_MS = [0, 250, 500, 1_000]

export class Certified {
  readonly config: IcConfig
  readonly relayOrigin?: string
  private agent: Promise<HttpAgent>

  constructor(config: IcConfig, relayOrigin?: string) {
    this.config = config
    this.relayOrigin = relayOrigin?.replace(/\/$/, '')
    this.agent = HttpAgent.create({
      host: config.host,
      rootKey: config.rootKey,
      shouldFetchRootKey: false,
      verifyQuerySignatures: true
    })
  }

  private async fetchRelayKemKey(digestBytes: Uint8Array): Promise<'missing' | 'unavailable' | Uint8Array> {
    if (!this.relayOrigin) return 'missing'
    try {
      const response = await fetch(`${this.relayOrigin}/public/pq-keys/kem/${hex(digestBytes)}`, {
        credentials: 'omit',
        redirect: 'error',
        mode: 'cors',
        signal: AbortSignal.timeout(8_000)
      })
      if (response.status === 404) return 'missing'
      if (response.status !== 200) return 'unavailable'
      ensure(response.body, 'INTEGRITY_FAILED', 'Empty PQ key response')
      const reader = response.body.getReader()
      const key = new Uint8Array(XWING_PUBLIC_LEN)
      let used = 0
      try {
        while (true) {
          const { done, value } = await reader.read()
          if (done) break
          if (value.length > key.length - used) {
            void reader.cancel().catch(() => {})
            fail('INTEGRITY_FAILED', 'PQ key response too large')
          }
          key.set(value, used)
          used += value.length
        }
      } finally {
        reader.releaseLock()
      }
      ensure(used === key.length, 'INTEGRITY_FAILED', 'Incomplete PQ key response')
      return key
    } catch (error) {
      if (error instanceof ConnectError) throw error
      return 'unavailable'
    }
  }

  private async actor(idl: IDL.InterfaceFactory, canisterId: string | Principal) {
    return Actor.createActor(idl, { agent: await this.agent, canisterId })
  }

  /** The registry's user homes. */
  async userHomes(): Promise<string[]> {
    const handle = await this.actor(handleIdl, this.config.handle)
    const config = (await handle.get_handle_config()) as { user_homes: Principal[] }
    return config.user_homes.map((p) => p.toText())
  }

  /** The certified devices of `account` at `home`, which must be a registry home. */
  async account(home: string, account: Uint8Array, kemKeys: 'all' | 'approvers' | 'none' = 'all'): Promise<CertifiedAccount> {
    ensure((await this.userHomes()).includes(home), 'INTEGRITY_FAILED', 'Unknown user home')
    // The certificate and the device map come from separate queries, which
    // disagree for a moment when a device is added or adds its keys.
    for (const wait of CONVERGENCE_MS) {
      if (wait) await new Promise((resolve) => setTimeout(resolve, wait))
      try {
        return await this.readAccount(home, account, kemKeys)
      } catch (error) {
        if (!(error instanceof ConnectError) || error.code !== 'POLICY_STALE') throw error
      }
    }
    // To a page, POLICY_STALE only ever means its application configuration.
    return fail('INTEGRITY_FAILED', 'The devices do not match their certificate')
  }

  /** One read of `account`; `POLICY_STALE` when it changed between the queries. */
  private async readAccount(home: string, account: Uint8Array, kemKeys: 'all' | 'approvers' | 'none'): Promise<CertifiedAccount> {
    const user = await this.actor(userIdl, home)
    let batch: Batch
    let legacy = false
    try {
      batch = ok((await user.security_snapshot_with_pq_batch([account])) as Answer<Batch>)
    } catch (error) {
      if (!String(error).includes("has no query method 'security_snapshot_with_pq_batch'")) throw error
      legacy = true
      batch = ok((await user.security_snapshot_batch([account])) as Answer<Batch>)
    }
    const [, devices] = ok(
      (await user.get_device_bundle(account)) as Answer<[unknown, [Uint8Array | number[], CandidDevice][]]>
    )
    const homeBytes = Principal.fromText(home).toUint8Array()
    const batchView = view(batch)
    const secEntry = batchView.entries.find((e) => equal(e.key, account))
    ensure(secEntry, 'INTEGRITY_FAILED')
    const { value, at } = await verifyCertifiedLeaf(
      { ...batchView, entries: [secEntry] },
      account,
      homeBytes,
      this.config.rootKey,
      BigInt(Date.now())
    )
    const snapshot = decodeCanonical<Record<string, unknown>>(value)
    const wire = new Map(devices.map(([id, d]) => [bytes(id), wireDevice(d)] as const))
    ensure(
      ((snapshot.schema === 4 && snapshot.recovery_enabled === undefined) ||
        (snapshot.schema === 5 && typeof snapshot.recovery_enabled === 'boolean')) &&
        snapshot.account_id instanceof Uint8Array &&
        equal(snapshot.account_id, account) &&
        snapshot.home_user instanceof Uint8Array &&
        equal(snapshot.home_user, homeBytes) &&
        snapshot.devices_root instanceof Uint8Array,
      'INTEGRITY_FAILED'
    )
    ensure(equal(snapshot.devices_root, digest('dmsg/devices/v1', wire)), 'POLICY_STALE')
    const verifiedDevices: CertifiedDevice[] = devices.map(([, d]) => ({
      device_id: bytes(d.input.device_id),
      signing_pub: bytes(d.input.signing_pub),
      hpke_pub: bytes(d.input.hpke_pub),
      capabilities: d.input.capabilities.map((c) => Object.keys(c)[0]!),
      active: d.revoked_at.length === 0
    }))
    const recipients = new Map(verifiedDevices
      .filter(device => kemKeys === 'all' || (kemKeys === 'approvers' && isApprover(device)))
      .map(device => [hex(device.device_id), device] as const))
    const pqPubByDevice = new Map<string, Uint8Array>()
    const pqKey = new Uint8Array([0x70, 0x71, 0x2f, ...account])
    const pqEntry = batchView.entries.find((e) => equal(e.key, pqKey))
    ensure(legacy || pqEntry, 'INTEGRITY_FAILED', 'Missing PQ witness')
    const pqValue = pqEntry && (await verifyCertifiedPath(
      { ...batchView, entries: [pqEntry] }, pqKey, [pqKey], homeBytes, this.config.rootKey, BigInt(Date.now())
    )).value
    if (pqValue && recipients.size) {
      const pqSnap = decodeCanonical<Record<string, unknown>>(pqValue)
      ensure(
        pqSnap.schema === 1 &&
          pqSnap.account_id instanceof Uint8Array &&
          equal(pqSnap.account_id, account) &&
          pqSnap.home_user instanceof Uint8Array &&
          equal(pqSnap.home_user, homeBytes) &&
          pqSnap.security_epoch === snapshot.security_epoch &&
          pqSnap.content_root_generation === snapshot.content_root_generation &&
          pqSnap.pq_keys_root instanceof Uint8Array,
        'INTEGRITY_FAILED'
      )
      type RawPqBundle = {
        commitments: [Uint8Array | number[], CandidPqCommitment][]
        keys: {
          device_id: Uint8Array | number[]
          kem_suite: string
          kem_pub: Uint8Array | number[]
          kem_digest: Uint8Array | number[]
        }[]
      }
      let pqBundle: RawPqBundle
      let queriedKeys = false
      if (typeof user.get_device_pq_commitments === 'function') {
        try {
          pqBundle = ok((await user.get_device_pq_commitments(account)) as Answer<RawPqBundle>)
        } catch (error) {
          if (!String(error).includes("has no query method 'get_device_pq_commitments'")) throw error
          queriedKeys = true
          pqBundle = ok((await user.get_device_pq_keys(account, [])) as Answer<RawPqBundle>)
        }
      } else {
        queriedKeys = true
        pqBundle = ok((await user.get_device_pq_keys(account, [])) as Answer<RawPqBundle>)
      }
      const commitmentMap = buildPqCommitmentMap(pqBundle.commitments)
      ensure(equal(pqSnap.pq_keys_root, digest('dmsg/pq-keys/v1', commitmentMap)), 'POLICY_STALE')
      const commitmentHex = new Map<string, { id: Uint8Array; entry: WirePqCommitment }>()
      for (const [id, entry] of commitmentMap) {
        const idHex = hex(id)
        if (recipients.has(idHex)) commitmentHex.set(idHex, { id, entry })
      }
      const validateXwingKey = (key: Uint8Array) => {
        try {
          xwingValidatePublic(key)
        } catch (error) {
          if (error instanceof DmsgError) fail('INTEGRITY_FAILED', error.code)
          throw error
        }
      }
      const acceptCanisterKeys = (keys: RawPqBundle['keys']) => {
        for (const entry of keys) {
          const idHex = hex(bytes(entry.device_id))
          if (!recipients.has(idHex)) continue
          const expected = commitmentHex.get(idHex)?.entry
          ensure(expected && !pqPubByDevice.has(idHex) && entry.kem_suite === expected.kem_suite, 'INTEGRITY_FAILED')
          const kemPub = bytes(entry.kem_pub)
          const kemDigest = bytes(entry.kem_digest)
          ensure(entry.kem_suite === XWING_SUITE, 'UNSUPPORTED_PROTOCOL')
          validateXwingKey(kemPub)
          ensure(
            equal(kemDigest, expected.kem_digest) && equal(pqKemKeyDigest(entry.kem_suite, kemPub), kemDigest),
            'INTEGRITY_FAILED'
          )
          pqPubByDevice.set(idHex, kemPub)
        }
      }
      acceptCanisterKeys(pqBundle.keys)
      // A single relay failure must not skip other devices that only have an off-chain copy.
      const missingIds: Uint8Array[] = []
      const unavailable = new Set<string>()
      await Promise.all([...commitmentHex].map(async ([idHex, { id, entry: expected }]) => {
        if (pqPubByDevice.has(idHex)) return
        ensure(expected.kem_suite === XWING_SUITE, 'UNSUPPORTED_PROTOCOL')
        const fetched = await this.fetchRelayKemKey(expected.kem_digest)
        if (fetched instanceof Uint8Array) {
          validateXwingKey(fetched)
          ensure(equal(pqKemKeyDigest(expected.kem_suite, fetched), expected.kem_digest), 'INTEGRITY_FAILED')
          pqPubByDevice.set(idHex, fetched)
        } else {
          if (fetched === 'unavailable') unavailable.add(idHex)
          missingIds.push(id)
        }
      }))
      if (missingIds.length > 0 && !queriedKeys) {
        const fallback = ok((await user.get_device_pq_keys(account, missingIds)) as Answer<RawPqBundle>)
        ensure(
          equal(pqSnap.pq_keys_root, digest('dmsg/pq-keys/v1', buildPqCommitmentMap(fallback.commitments))),
          'POLICY_STALE'
        )
        acceptCanisterKeys(fallback.keys)
      }
      if (pqPubByDevice.size !== commitmentHex.size) {
        const relayUnavailable = [...unavailable].some((id) => !pqPubByDevice.has(id))
        fail(relayUnavailable ? 'UNAVAILABLE' : 'INTEGRITY_FAILED', 'Missing committed PQ key')
      }
    }
    for (const [id, key] of pqPubByDevice) recipients.get(id)!.pq_pub = key
    return { issuer: snapshot.issuer as string, home: Principal.fromText(home), at, devices: verifiedDevices }
  }

  /** The certified registration of `appId`. */
  async application(appId: string): Promise<AppRegistration> {
    const commerce = await this.actor(commerceIdl, this.config.commerce)
    const answer = (await commerce.integration_configuration_certificate(appId, [])) as Answer<Batch>
    if ('Err' in answer && 'NotFound' in answer.Err) fail('APP_NOT_REGISTERED')
    const batch = ok(answer)
    const { value } = await verifyCertifiedLeaf(
      view(batch),
      digest('dmsg/registration/app/v1', appId),
      Principal.fromText(this.config.commerce).toUint8Array(),
      this.config.rootKey,
      BigInt(Date.now())
    )
    let app: AppRegistration
    try {
      app = decodeContract(value) as unknown as AppRegistration
      validateApp(app)
    } catch (error) {
      if (error instanceof DmsgError) fail('INTEGRITY_FAILED', `registration: ${error.code}`)
      throw error
    }
    ensure(app.app_id === appId, 'INTEGRITY_FAILED')
    return app
  }
}

type CandidDevice = {
  added_at: bigint
  added_by: [] | [Uint8Array | number[]]
  revoked_at: [] | [bigint]
  next_sequence: bigint
  input: {
    capabilities: Record<string, null>[]
    role: Record<string, null>
    device_id: Uint8Array | number[]
    hpke_pub: Uint8Array | number[]
    signing_pub: Uint8Array | number[]
  }
}

/** A device exactly as the user home's canonical device map encodes it. */
function wireDevice(d: CandidDevice) {
  return {
    input: {
      device_id: bytes(d.input.device_id),
      signing_pub: bytes(d.input.signing_pub),
      hpke_pub: bytes(d.input.hpke_pub),
      role: Object.keys(d.input.role)[0]!,
      capabilities: d.input.capabilities.map((c) => Object.keys(c)[0]!)
    },
    added_at: d.added_at,
    added_by: d.added_by.length ? bytes(d.added_by[0]!) : null,
    revoked_at: d.revoked_at.length ? d.revoked_at[0]! : null,
    next_sequence: d.next_sequence
  }
}
