// Electron smoke test: the built app against a mock daemon, in a temporary
// profile. Checks the main window, that only a person's input is activity
// for the idle lock, the approval window opened by a dmsg:// link, that
// only the approval window decides, and that it decides what it
// showed, that payments and device revocation take a hold to approve, and
// that the channel, inbox, plan and agent views reach the daemon with
// payments and grants only as approval requests; that a plan is renewed
// with PANDA, upgraded, extended with storage and refunded, and that a name
// moves only once both accounts approved; that an activation payment
// that created no wallet is refunded from the wallet view; that another account's
// workspace is selected from the sidebar, that Settings shows the app's version and
// offers no update check in a development run, that binding a login and a web
// checkout are approval requests, and that a web checkout is quoted before it
// can be approved; that a web login shows what it proves and pays nothing;
// that a kept legacy archive reads offline and transfer files never pass
// through a window; that a vault secret is shown or copied only after a
// second click and the copy never passes through a window; that an item
// with a repeated tag opens; that conflict copies resolve side by side; that
// a library file is added through the main process, which refuses a file a
// page made, and a backup under way is cancelled from its card; that a
// channel opens with its latest page and then reads only what follows; that
// an edit under way survives the reloads the daemon's events cause; that a device's capabilities change and a device is revoked
// only through the approval window; that a view the main process opened
// leaves the others a click away; that channel files, roles, history,
// archiving and transfers reach the daemon; that the Agents view runs only
// the Mail and Knowledge tools, grants services at a chosen origin (each
// capability once) and manages MCP Events endpoints; that
// a delivery notifies without its content; that application actions and
// attestation bundles enter through the main process's dialogs; and that a
// language and an appearance picked in the main window reach both windows;
// that back and forward walk the views shown, that the sidebar toggle stays
// in place when it collapses the sidebar, and that closing the main window
// hides it, after leaving macOS full screen.
// Run with `pnpm test:e2e`.
import { passkeyFlow } from './passkey-flow.mjs'
import { cacheFlow } from './cache-flow.mjs'
import { languagesFlow } from './languages-flow.mjs'
import { walletFixture } from './wallet-fixture.mjs'
import { agentFixture } from './agent-fixture.mjs'
import { notificationsFixture } from './notifications-fixture.mjs'
import { notificationBadgeFlow, notificationsFlow, remindersFlow, reminderReadFlow, reminderJourneyFlow, membershipRemindersFlow } from './notifications-flow.mjs'
import { accountsFlow } from './accounts-flow.mjs'
import { securityFlow } from './security-flow.mjs'
import { pairingFlow } from './pairing-flow.mjs'
import { settingsFlow } from './settings-flow.mjs'
import { stateTransitionsFlow } from './state-transitions-flow.mjs'
import { confirmationFlow } from './confirmation-flow.mjs'
import { windowLifecycle } from './window-flow.mjs'
import { navigationRegressions } from './navigation-regressions.mjs'
import { shortcutsFlow } from './shortcuts-flow.mjs'
import { gateRailFlow } from './gate-rail-flow.mjs'
import { uxFlow } from './ux-flow.mjs'
import { uxRegressionsFlow } from './ux-regressions-flow.mjs'
import { updatesFlow } from './updates-flow.mjs'
import { feedbackFlow } from './feedback-flow.mjs'
import { lettersFlow } from './letters-flow.mjs'
import { fileRequestsFlow } from './file-requests-flow.mjs'
import { filesFlow } from './files-flow.mjs'
import { fileTransfersFlow } from './file-transfers-flow.mjs'
import { successionFlow } from './succession-flow.mjs'
import { trayFlow } from './tray-flow.mjs'
import { WALLET_CREATION_PAUSED } from '../src/shared/wallet-availability.ts'
import { _electron as electron } from 'playwright'
import electronPath from 'electron'
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { createServer } from 'node:http'
import { mkdtemp, mkdir, readFile, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { emailContactsFixture, emailContactsFlow } from './email-contacts-flow.mjs'
import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { WebSocketServer } from 'ws'

const token = 'desktop-smoke-token'
const account = '0123456789abcdefghig'
let showController = false
const request = {
  id: 'ab'.repeat(32),
  source: 'connect:https://app.example',
  kind: 'connect',
  type: 'connect',
  state: 'awaiting_user',
  created_at: Date.now(),
  expires_at: Date.now() + 600_000,
  digest: 'cd'.repeat(32),
  execution: null,
  error: null,
  detail: {
    origin: 'https://app.example',
    app_id: 'token-list',
    app_version: 1,
    pairing_label: 'Chrome · Test',
    account,
    method: 'signDocument',
    kind: 'document',
    operation_id: 'ef'.repeat(32),
    requested_at: Date.now(),
    expires_at: Date.now() + 600_000,
    state: 'awaiting_user',
    channels: 1,
    requests: ['12'.repeat(32)],
    relayed_by: 'connect.dmsg.net',
    content: {
      statement: {
        profile: 'text',
        issuer: `https://dmsg.test/u/${account}`,
        content: { text: 'I approve release 1.0' }
      }
    }
  }
}
const peer = '0123456789abcdefghi0'
const channel = {
  id: '33'.repeat(32),
  name: 'Smoke channel',
  genesis: '44'.repeat(32),
  ledger: {
    channel_id: '33'.repeat(32),
    type: 'collaboration',
    owner: account,
    epoch: 1,
    status: 'active',
    members: {
      [account]: { account, role: 'owner', joined_epoch: 1, can_rotate: true, history: [] },
      [peer]: { account: peer, role: 'member', joined_epoch: 2, can_rotate: false, history: [] }
    }
  },
  message_cursor: 2,
  readable_epochs: [1, 2]
}
const messages = [
  { seq: 1, account: peer, device: '55'.repeat(32), message_id: '66'.repeat(32), epoch: 1, created_at: Date.now(), stored_at: Date.now(), text: 'Hello channel', file: null },
  { seq: 2, account: peer, device: '55'.repeat(32), message_id: '67'.repeat(32), epoch: 2, created_at: Date.now(), stored_at: Date.now(), text: 'The plan', file: { name: 'plan.pdf', size: 2048 } }
]
/** A vault field, as the daemon gives it: a hidden value masked. */
const fld = (id, type, value, label = '', section = '') => ({ id, type, label, section, value })
const item = (id, revision, fields) => ({
  id,
  revision,
  synced: true,
  conflict: false,
  deleted: false,
  at: Date.now(),
  item: { tags: [], notes: '', fields: [], files: [], favorite: false, createdAt: Date.now() - 3_600_000, updatedAt: Date.now(), ...fields }
})
const SECRET = 'smoke-secret-value'
/** The templates of `vault/templates`, as the daemon gives them. */
const TEMPLATES = {
  login: { fields: [{ id: 'username', type: 'text' }, { id: 'password', type: 'concealed' }, { id: 'url', type: 'url' }], secret: 'password' },
  api: { fields: [{ id: 'username', type: 'text' }, { id: 'credential', type: 'concealed' }, { id: 'url', type: 'url' }, { id: 'expires', type: 'date' }], secret: 'credential' },
  key: { fields: [{ id: 'key', type: 'concealed' }], secret: 'key' },
  ssh: { fields: [{ id: 'private_key', type: 'concealed' }, { id: 'public_key', type: 'text' }, { id: 'fingerprint', type: 'text' }], secret: 'private_key' },
  wallet: { fields: [{ id: 'phrase', type: 'concealed' }, { id: 'private_key', type: 'concealed' }, { id: 'address', type: 'text' }, { id: 'network', type: 'text' }, { id: 'password', type: 'concealed' }], secret: 'phrase' },
  card: { fields: [{ id: 'cardholder', type: 'text' }, { id: 'number', type: 'concealed' }, { id: 'expiry', type: 'month' }, { id: 'cvv', type: 'concealed' }, { id: 'pin', type: 'concealed' }], secret: 'number' },
  identity: { fields: [{ id: 'name', type: 'text' }, { id: 'email', type: 'email' }, { id: 'phone', type: 'phone' }, { id: 'address', type: 'text' }, { id: 'birthday', type: 'date' }, { id: 'id_number', type: 'concealed' }], secret: 'id_number' },
  server: { fields: [{ id: 'url', type: 'url' }, { id: 'username', type: 'text' }, { id: 'password', type: 'concealed' }], secret: 'password' },
  database: { fields: [{ id: 'engine', type: 'text' }, { id: 'host', type: 'text' }, { id: 'port', type: 'text' }, { id: 'database', type: 'text' }, { id: 'username', type: 'text' }, { id: 'password', type: 'concealed' }], secret: 'password' },
  license: { fields: [{ id: 'license_key', type: 'concealed' }, { id: 'licensed_to', type: 'text' }, { id: 'email', type: 'email' }, { id: 'purchased', type: 'date' }, { id: 'expires', type: 'date' }], secret: 'license_key' },
  note: { fields: [], secret: null }
}
const hidden = (f) => f.type === 'concealed' || f.type === 'otp'
const masked = (fields) => fields.map((f) => (hidden(f) && f.value ? { ...f, value: '********' } : f))
const vault = [
  item('22'.repeat(32), 'r1', { title: 'Smoke note', type: 'note', notes: 'hello' }),
  item('24'.repeat(32), 'r3', {
    title: 'Smoke login',
    type: 'login',
    tags: ['work'],
    fields: [fld('username', 'text', 'panda'), fld('password', 'concealed', '********'), fld('url', 'url', 'https://example.com'), fld('otp', 'otp', '********')],
    files: ['23'.repeat(32)]
  }),
  // Agents and the CLI may write a tag twice; the daemon keeps it as given.
  item('27'.repeat(32), 'r1', { title: 'Tagged twice', type: 'note', tags: ['team', 'team'], updatedAt: Date.now() - 60_000 }),
  item('29'.repeat(32), 'r1', { title: 'Agent ID smoke', type: 'key', tags: ['dmsg-agent'], fields: [fld('key', 'concealed', '********')], updatedAt: Date.now() - 120_000 })
]
let conflicts = [
  {
    copy: { ...item('22'.repeat(32), 'r9', { title: 'Smoke note', type: 'note', notes: 'hello\nfrom the laptop' }), conflict: true },
    head: vault[0],
    hidden: []
  }
]
const trash = []
/** Items `vault/create` added, for their IDs. */
let vaultCreated = 0
/** Apply `vault/create` or `vault/edit` changes as the daemon does: a field named by an ID it has keeps what the change leaves out. */
function applyChanges(target, changes) {
  for (const key of ['title', 'notes', 'tags', 'favorite', 'files']) if (key in changes) target[key] = changes[key]
  if (changes.add_tags) target.tags = [...new Set([...target.tags, ...changes.add_tags])]
  if (changes.remove_tags) target.tags = target.tags.filter((t) => !changes.remove_tags.includes(t))
  if (changes.fields)
    target.fields = changes.fields.map((c, i) => {
      const old = target.fields.find((f) => f.id === c.id) ?? fld(c.id ?? `f${i}`, c.type ?? 'text', '')
      return { ...old, ...c, id: c.id ?? old.id, value: 'value' in c ? c.value : old.value }
    })
  target.fields = masked(target.fields)
  target.updatedAt = Date.now()
}
/** The file library: files of the root folder, as `files/list` and `files/show` give them. */
const libraryFile = (id, name, size, status = 'local') => ({
  id,
  folder: 'root',
  name,
  mime: name.endsWith('.pdf') ? 'application/pdf' : 'application/octet-stream',
  size,
  sha256: 'ab'.repeat(32),
  tags: [],
  note: '',
  starred: false,
  created_at: Date.now() - 120_000,
  updated_at: Date.now() - 60_000,
  current: 'v1',
  versions: 1,
  trashed_at: null,
  status,
  backup: status === 'backed_up' ? { upload_id: '71'.repeat(32), generation: 1, backed_up_at: Date.now() - 30_000, verified: true } : null,
  path: []
})
const library = [libraryFile('23'.repeat(32), 'report.pdf', 1234, 'backed_up')]
const libraryTrash = []
/** The library's folders, as `files/tree` lists them; an imported folder joins them. */
const libraryFolders = []
/** The file settings, as the daemon reads them from the `preferences.json` the main process writes. */
function preferences() {
  let kept = {}
  try {
    kept = JSON.parse(readFileSync(join(profile, 'home', 'preferences.json'), 'utf8'))
  } catch {
    /* none yet */
  }
  return { files_mount: kept.files_mount === true, files_mount_config: false, files_trash_days: kept.files_trash_days ?? 30, supported: true }
}
/** Backups under way, as `files/backup_status` lists them. */
const backupJobs = []
const version = (file) => ({ id: file.current, size: file.size, sha256: file.sha256, created_at: file.created_at, device: '11'.repeat(32), origin: { type: 'imported' }, local: true, backup: file.backup, current: true, status: file.status })
const endpoints = []
const grants = []
const ledger = 'ryjl3-tyaaa-aaaaa-aaaba-cai'
const claude = 'did:agent:' + 'Q'.repeat(43)
const audit = [
  { seq: 3, at: Date.now(), actor: 'owner', via: 'gui', action: 'approval/approve', target: null, detail: null, outcome: 'EXECUTION_UNKNOWN' },
  { seq: 2, at: Date.now(), actor: claude, via: 'mcp', action: 'dmsg_vault_read', target: 'ab'.repeat(16), detail: null, outcome: 'ok' },
  { seq: 1, at: Date.now() - 60_000, actor: 'owner', via: 'gui', action: 'grants/add', target: 'cd'.repeat(8), detail: `${claude} vault.read:work`, outcome: 'ok' }
]
const other = '0k0g2081040g2081040g'
const login = 'rdmx6-jaaaa-aaaaa-aaadq-cai'
const checkoutRequest = {
  ...request,
  id: 'c1'.repeat(32),
  digest: 'c2'.repeat(32),
  risk: 'high',
  detail: {
    ...request.detail,
    requests: ['13'.repeat(32)],
    method: 'checkout',
    kind: 'checkout',
    content: { product_id: 'token-list', sku: 'pro', amount_usd_micros: '3000000', method: 'Cash' }
  }
}
/** A web login: the page's session proven for this account, nothing signed or paid. */
const authRequest = {
  ...request,
  id: 'a7'.repeat(32),
  digest: 'a8'.repeat(32),
  detail: {
    ...request.detail,
    requests: ['14'.repeat(32)],
    method: 'authenticate',
    kind: 'authenticate',
    content: { purpose: 'Login', receiver: 'aaaaa-aa', expires_at: Date.now() + 300_000 }
  }
}
/** A 1×1 PNG. */
const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=='
let published = {
  id: `https://id.dmsg.net/${account}`, protocol: 'agent-delegation/1.0', type: 'person',
  name: 'Smoke', description: '', avatar_url: `https://api.dmsg.net/public/accounts/${account}/avatar/${'a0'.repeat(32)}`,
  links: [], controllers: [], updated_at: 1, extra: {}
}

let pendingPrincipal = null
let principalUnknown = false
let losePrincipalReply = false
const checkouts = []
const DAY = 86_400_000
/** The plan the mock reports: free at first, then a Plus term that ends in five days. */
let membership = 'free'
let termEnds = 0
const LIMITS = {
  Free: { active_devices: 2, agent_ids: 1, storage_bytes: 100 * 1024 ** 2, active_channels: 3, monthly_execution_units: 10 },
  Plus: { active_devices: 3, agent_ids: 3, storage_bytes: 1024 ** 3, active_channels: 20, monthly_execution_units: 100 },
  Pro: { active_devices: 5, agent_ids: 5, storage_bytes: 10 * 1024 ** 3, active_channels: 50, monthly_execution_units: 500 },
  Max: { active_devices: 10, agent_ids: 10, storage_bytes: 100 * 1024 ** 3, active_channels: 200, monthly_execution_units: 2000 }
}
/** The catalog's storage pack. */
const pack = 'e7'.repeat(32)
/** `plan/status`, as the daemon gives it: the plan in force, its term and what each paid plan offers now. */
function planStatus() {
  const now = Date.now()
  if (membership === 'free') {
    return {
      plan: 'Free',
      source: 'Free',
      eligibility: null,
      limits: LIMITS.Free,
      addons: [],
      current: null,
      next: null,
      offers: ['Plus', 'Pro', 'Max'].map((plan) => ({ plan, action: 'subscribe', sku: plan.toLowerCase(), starts_at_ms: now, ends_at_ms: now + 365 * DAY, methods: ['Cash', 'Panda'] })),
      storage_available: false,
      renew_from_ms: null,
      refund: null
    }
  }
  if (membership === 'appstore') {
    const ends = now + 20 * DAY
    return {
      plan: 'Plus',
      source: 'Active',
      eligibility: 'Eligible',
      limits: LIMITS.Plus,
      addons: [],
      current: { contract: 'c8'.repeat(32), plan: 'Plus', method: 'AppStore', source: 'a5'.repeat(32), term_starts_at_ms: now - 345 * DAY, starts_at_ms: now - 345 * DAY, expires_at_ms: ends, terminated_at_ms: null, ends_at_ms: ends },
      next: null,
      offers: ['Plus', 'Pro', 'Max'].map((plan) => ({ plan, action: 'unavailable', reason: 'APP_STORE_MANAGED', available_at_ms: null })),
      storage_available: true,
      renew_from_ms: null,
      refund: null
    }
  }
  const contract = 'c7'.repeat(32)
  return {
    plan: 'Plus',
    source: 'Active',
    eligibility: 'Eligible',
    limits: LIMITS.Plus,
    addons: [],
    current: { contract, plan: 'Plus', method: 'Cash', source: 'Cash', term_starts_at_ms: now - DAY, starts_at_ms: now - DAY, expires_at_ms: termEnds, terminated_at_ms: null, ends_at_ms: termEnds },
    next: null,
    offers: [
      { plan: 'Plus', action: 'renew', sku: 'plus', starts_at_ms: termEnds, ends_at_ms: termEnds + 365 * DAY, methods: ['Cash', 'Panda'] },
      { plan: 'Pro', action: 'upgrade', sku: 'upgrade-pro', starts_at_ms: now, ends_at_ms: termEnds, methods: ['Cash'] },
      { plan: 'Max', action: 'upgrade', sku: 'upgrade-max', starts_at_ms: now, ends_at_ms: termEnds, methods: ['Cash'] }
    ],
    storage_available: true,
    renew_from_ms: termEnds - 30 * DAY,
    refund: { order: '88'.repeat(32), contract, until_ms: now + 6 * DAY }
  }
}
/** The service's view of an order, once it has one. */
const orderViews = {}
const pandaLedger = 'druyg-tyaaa-aaaaq-aactq-cai'
/** Who pays: the login, or a PEM file's key. */
let payerSource = 'login'
/** The relay's notice of an account over its plan, until it is acknowledged. */
const cloudNotice = { id: 'notice-1', detected_at: Date.now() - DAY, acknowledged_at: null, service_terminated_at: null, minimum_export_until: Date.now() + 30 * DAY }
/** Name operations, as `handle/operations` lists them. */
let nameOps = []
const transferToken = 'o2RuYW1lZXNtb2tlZnRhcmdldA'
const incomingToken = 'o2RuYW1lZGdpZnRmdGFyZ2V0cw'
let requestSeq = 0xf1
/** An approval request id the mock has not given yet. */
const nextRequest = () => (requestSeq++).toString(16).repeat(32)
// Activation payments that created no wallet: one refundable now, one once its quote expires.
const payer = 'rwlgt-iiaaa-aaaaa-aaaaa-cai'
const deposits = [
  { quote_id: 'b1'.repeat(32), state: 'failed', refundable: true, refund_e8s: '999990000', ledger_fee_e8s: '10000', expires_at: Date.now() - 60_000, reason: 'insufficient liquid cycle balance' },
  { quote_id: 'b2'.repeat(32), state: 'unused', abortable: true, refundable: false, refund_e8s: '999990000', ledger_fee_e8s: '10000', expires_at: Date.now() + 600_000, reason: null }
]
/** What the wallet view's quote preview says; the form is tested once it has room. */
let walletPreview = { plan: 'Free', remaining: 0, price_e8s: '1000000000', ledger_fee_e8s: '10000', cycles_to_wallet: '3000000000000', version: 1 }
let abortShouldFail = true
let shareLinkShouldFail = true
const calls = []
/** Whether the hosted Agent ID is paused. */
let agentPaused = false
let mailPushEnabled = false
// The checkout comes first, so a link finds its request, not the first one.
const requests = new Map([
  [checkoutRequest.id, checkoutRequest],
  [request.id, request]
])
let sockets = []
/** The session the mock reports, the login under way and whether the next one fails to start. */
let session = 'unlocked'
let setupPending = false
let failAccountSetup = false
let syncing = false
let syncInitialized = true
let syncProgress = null
let lastSync = null
let pendingSync = 2
let fastUnlock = false
/** Whether this device approves formal signatures, as the readiness check reports it. */
let formalApprove = true
/** How fast unlock asks for the person, and whether the next ask is declined. */
let fastPresence = null
let declineUnlock = false
/** Unlocked without a login, as a fast unlock without Touch ID is. */
let noLogin = false
let loginResult = null
let failLogin = false
let legacyHolderBound = false
let legacyHolderCredential = false
let legacyHolderLoggedIn = false
let legacyNameClaimed = false
const legacyHolder = '2vxsx-fae'
let sessionEpoch = 0
let notificationModel = null
function emit(type, data) {
  if (type === 'session/changed') sessionEpoch++
  if (type === 'recovery/changed') notificationModel?.recovery(recoveryWarning)
  for (const s of sockets) s.send(JSON.stringify({ jsonrpc: '2.0', method: 'event', params: { seq: 1, type, data } }))
}
const legacyAvatarUrl = 'https://aaaaa-aa.icp0.io/f/0?inline&filename=legacy.webp'
let deferPrincipal = true
/** A request created from the main window, as the daemon would show it. */
function created(id, type, detail) {
  // The daemon rates the risk: payments, adding, changing or revoking devices, control of the account and moving a name are held.
  const named = type === 'handle' && (detail.total != null || detail.action === 'Transfer')
  const risk = named || ['checkout', 'letter', 'device_pair', 'device_transfer', 'device_capabilities', 'device_revoke', 'account', 'principal', 'approval_key', 'approval_key_retire', 'hardware_policy'].includes(type) ? 'high' : 'normal'
  const r = { ...request, id, source: 'gui', state: 'awaiting_user', type, kind: type, risk, digest: 'f0'.repeat(32), detail }
  requests.set(id, r)
  return r
}
/** A plan checkout's approval request, as `plan/checkout` and `plan/advance` open it. */
function payment(id, fresh) {
  const r = {
    ...request,
    id: nextRequest(),
    source: 'gui',
    state: 'awaiting_user',
    type: 'checkout',
    kind: 'payment',
    risk: 'high',
    digest: '97'.repeat(32),
    detail: { ...checkouts.find((c) => c.id === id), fresh }
  }
  requests.set(r.id, r)
  return r
}
let recoveryWarning = null
let pendingRecovery = null
function status() {
  return {
    session: `smoke:${sessionEpoch}`,
    draft_checkpoints: process.env.DMSG_DESKTOP_SMOKE === 'offline-drafts',
    automatic_sync: process.env.DMSG_DESKTOP_SMOKE !== 'offline-drafts',
    state: session,
    setup_pending: setupPending,
    account: session === 'logged_out' ? null : account,
    recovery: recoveryWarning,
    device_id: '11'.repeat(32),
    approvals_waiting: [...requests.values()].filter((r) => r.state === 'awaiting_user').length,
    pending_sync: pendingSync,
    syncing,
    sync_initialized: syncInitialized,
    sync_progress: syncProgress,
    last_sync: lastSync,
    background_online: false,
    fast_unlock: fastUnlock,
    fast_presence: fastPresence,
    lock_at: Date.now() + 14 * 60_000,
    idle_lock_ms: 15 * 60_000
  }
}
notificationModel = notificationsFixture(account, emit)
const offer = {
  nonce: '77'.repeat(32),
  origin: 'https://dmsg.net',
  target: '11'.repeat(32),
  expires_at: Date.now() + 600_000,
  fingerprint: '88'.repeat(32),
  link: 'https://dmsg.net/legacy#pair=pmVub25jZQ',
  started: false
}
const archive = { id: '99'.repeat(32), principal: 'aaaaa-aa', mode: 'Local', objects: 7, gaps: 1, imported_at: Date.now(), parts: 1, synced: false }
const legacyChannels = [
  { archive: archive.id, source: 'c/channel/1', name: 'Old friends', messages: 1, unreadable: 0, synced: false },
  { archive: archive.id, source: 'c/channel/2', name: 'Missing old key', messages: 0, unreadable: 1, synced: false }
]
let legacyDrafts = []
const wallets = walletFixture(account, created)

const methods = {
  ...wallets.methods,
  'legacy/pair': () => {
    assert.equal(session, 'unlocked')
    return offer
  },
  'legacy/pairs': () => [offer],
  'legacy/list': () => [archive],
  'legacy/channels': () => ({ channels: legacyChannels, errors: [] }),
  'legacy/delete_channel': (p) => {
    const index = legacyChannels.findIndex((c) => c.archive === p.id && c.source === p.channel)
    assert.ok(index >= 0)
    legacyChannels.splice(index, 1)
    return { deleted: true }
  },
  'legacy/report': (p) => ({
    ...archive,
    id: p.id,
    snapshot: 'pre_migration',
    stage: 'partial',
    gaps: [{ source: 'c/channel/2', code: 'missing_key', detail: 'Historical channel key missing' }],
    checks: 5,
    profile: { name: 'Old Panda', bio: 'Legacy bio', image: legacyAvatarUrl, links: [{ name: 'Legacy link', url: 'https://example.test/', rel: 'related' }], extra: { 'dmsg.link_images': { 'https://example.test/': 'https://example.test/logo.png' } } },
    files: [{ source: 'b/file/7', kind: 'file', name: 'notes.txt', verified: true, mime: null }],
    resources: [],
    entitlements: [],
    messages: p.channel === 'c/channel/2' ? [] : [{ source: 'c/channel/1/message/2', text: 'Hello from the old app', deleted: false, system: false, author: 'aaaaa-aa', time: '1700000000002', file: null }],
    total_messages: p.channel === 'c/channel/2' ? 0 : 1,
    channels: legacyChannels,
    channel: legacyChannels.find((c) => c.source === p.channel) ?? null,
    frozen: { checked_channels: 0, matched: false, total_changes: 1, changes: [] }
  }),
  ...notificationModel.methods,
  'app/initialize': () => ({ protocol: 'dmsg-app/1', status: status() }),
  'app/activity': () => null,
  'daemon/status': status,
  'device/moved_list': () => [],
  'account/create': () => {
    session = 'root_required'
    setupPending = true
    if (failAccountSetup) {
      failAccountSetup = false
      throw { code: 'UNAVAILABLE', message: 'Initial root upload interrupted' }
    }
    session = 'unlocked'
    setupPending = false
    return { account, root_generation: 1 }
  },
  'vault/list': (p) => {
    if (session !== 'unlocked') throw { code: 'LOCKED', message: 'Locked' }
    return p?.trash ? trash : vault
  },
  'search/global': ({ query, scopes }) => ({
    query, channels: [], messages: [], letters: [], files: [],
    vault: scopes.includes('vault') || !scopes.length
      ? vault.filter(v => v.item.title.toLowerCase().includes(query.toLowerCase())).map(v => ({ id: v.id, kind: v.item.type, title: v.item.title }))
      : []
  }),
  'session/login': () => {
    if (failLogin) {
      failLogin = false
      throw { code: 'UNAVAILABLE', message: 'Unavailable: the registry did not answer' }
    }
    loginResult = { pending: true, checking: false, done: false, error: null, approval: null }
    return { url: 'https://dmsg.net/_/login#smoke', expires_at: Date.now() + 600_000 }
  },
  'session/login_result': () => ({ ...loginResult, status: status() }),
  'vault/templates': () => ({ types: Object.keys(TEMPLATES), templates: TEMPLATES }),
  'vault/show': (p) => {
    const entry = vault.find((e) => e.id === p.id) ?? trash.find((e) => e.id === p.id)
    const shown = p.revision && p.revision !== entry.revision ? { ...entry, revision: p.revision, item: { ...entry.item, title: `${entry.item.title} (old)` } } : entry
    return p.reveal ? { ...shown, item: { ...shown.item, fields: shown.item.fields.map((f) => (hidden(f) ? { ...f, value: SECRET } : f)) } } : shown
  },
  'vault/reveal': (p) => {
    const entry = vault.find((e) => e.id === p.id)
    const field = entry.item.fields.find((f) => f.id === (p.field ?? TEMPLATES[entry.item.type].secret))
    return { field: field.id, type: field.type, value: field.type === 'otp' ? 'otpauth://totp/x?secret=JBSWY3DPEHPK3PXP' : SECRET }
  },
  'vault/otp': (p) => ({ field: p.field ?? 'otp', code: '123456', period_ms: 30_000, remaining_ms: 20_000 }),
  'vault/history': (p) => {
    const entry = vault.find((e) => e.id === p.id)
    return [
      { revision: entry.revision, parent: 'r0', at: Date.now(), device: '11'.repeat(32), deleted: false, conflict: false, synced: true, current: true },
      { revision: 'r0', parent: null, at: Date.now() - 86_400_000, device: '12'.repeat(32), deleted: false, conflict: false, synced: true, current: false }
    ]
  },
  'vault/revert': (p) => {
    const entry = vault.find((e) => e.id === p.id)
    entry.revision = `${entry.revision}+`
    return entry
  },
  'vault/health': () => [{ id: '24'.repeat(32), field: 'password', issue: 'weak' }],
  'vault/create': (p) => {
    const entry = item(`c${vaultCreated++}`.repeat(32), 'r5', { type: p.type, fields: TEMPLATES[p.type].fields.map((f) => fld(f.id, f.type, '')) })
    applyChanges(entry.item, p.changes)
    vault.push(entry)
    return entry
  },
  'vault/edit': (p) => {
    const entry = vault.find((e) => e.id === p.id)
    if (p.base) assert.equal(p.base, entry.revision)
    applyChanges(entry.item, p.changes)
    entry.revision = `${entry.revision}+`
    return entry
  },
  'vault/duplicate': (p) => {
    const source = vault.find((e) => e.id === p.id)
    const entry = item('26'.repeat(32), 'r1', { ...structuredClone(source.item), title: p.title })
    vault.push(entry)
    return entry
  },
  'vault/tags': (p) => p.ids.map((id) => {
    const entry = vault.find((e) => e.id === id)
    applyChanges(entry.item, { add_tags: p.add, remove_tags: p.remove })
    return entry
  }),
  'vault/delete': (p) =>
    (p.ids ?? [p.id]).map((id) => {
      const at = vault.findIndex((e) => e.id === id)
      const [entry] = vault.splice(at, 1)
      trash.push({ ...entry, deleted: true, at: Date.now() })
      return entry
    }),
  'vault/restore': (p) => {
    const at = trash.findIndex((e) => e.id === p.id)
    const [entry] = trash.splice(at, 1)
    vault.push({ ...entry, deleted: false })
    return entry
  },
  'vault/import_preview': () => ({
    format: 'csv',
    attachments: [
      { entry_id: 'attachment-supported', item_index: 0, name: 'attachment.txt', size: 32, supported: true },
      { entry_id: 'attachment-unavailable', item_index: 0, name: 'unsupported.bin', size: 64, supported: false, reason: 'Unsupported attachment' },
      { entry_id: 'attachment-unselected', item_index: 1, name: 'other.txt', size: 16, supported: true }
    ],
    digest: 'd1',
    skipped: 1,
    incomplete: 1,
    items: [
      { index: 0, type: 'login', title: 'Imported mail', username: 'mira', url: 'https://mail.example', tags: [], fields: 3, duplicate: false },
      { index: 1, type: 'login', title: 'Smoke login', username: 'panda', url: 'https://example.com', tags: [], fields: 3, duplicate: true }
    ]
  }),
  'vault/import': (p) => {
    assert.equal(p.digest, 'd1')
    const ids = p.picks.map((i) => {
      const entry = item(`3${i}`.repeat(32), 'r1', { title: i === 0 ? 'Imported mail' : 'Smoke login', type: 'login', fields: [fld('username', 'text', 'mira')] })
      vault.push(entry)
      return entry.id
    })
    return { ids }
  },
  'vault/otp_scan': () => ({ uri: 'otpauth://totp/dMsg:smoke?secret=JBSWY3DPEHPK3PXP' }),
  'vault/ssh_keygen': () => ({ private_key: '-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----\n', public_key: 'ssh-ed25519 AAAA smoke', fingerprint: 'SHA256:smoke' }),
  'files/tree': () => libraryFolders,
  'files/list': (p) => (p?.trash ? { folder: null, folders: [], files: libraryTrash } : { folder: null, folders: libraryFolders, files: library }),
  'files/search': () => library,
  'files/search_listing': ({ query, folder, starred, tag, trash }) => {
    const term = query.trim().toLowerCase()
    const parent = libraryFolders.find(f => f.id === folder)
    const prefix = parent ? [...parent.path, parent.name] : []
    const inScope = entry => prefix.every((name, i) => entry.path[i] === name)
    const matches = entry => [entry.name, ...entry.path, ...(entry.tags ?? []), entry.note ?? '']
      .some(value => value.toLowerCase().includes(term))
    return {
      folders: trash || starred || tag ? [] : libraryFolders.filter(f => inScope(f) && matches(f)),
      files: (trash ? libraryTrash : library).filter(f => inScope(f) && matches(f) && (!starred || f.starred) && (!tag || f.tags.includes(tag)))
    }
  },
  'files/show': (p) => {
    const file = library.find((f) => f.id === p.id) ?? libraryTrash.find((f) => f.id === p.id)
    return { file, versions: [version(file)] }
  },
  'files/import': (p) => {
    assert.equal(p.folder, 'root')
    // A folder becomes a folder of the library holding its files, which the
    // answer lists by their own names; a taken name takes a new version, or
    // with keep_both stands beside it as `name (2)`.
    return p.paths.flatMap((path) => {
      if (!statSync(path).isDirectory()) {
        const taken = library.find((f) => f.name === basename(path))
        if (taken && !p.keep_both) return [Object.assign(taken, { versions: taken.versions + 1 })]
        return [taken ? libraryFile('2a'.repeat(32), basename(path).replace(/(\.\w+)$/, ' (2)$1'), 4096) : libraryFile('26'.repeat(32), basename(path), 4096)]
      }
      const folder = { id: '29'.repeat(32), parent: 'root', name: basename(path), path: [], created_at: Date.now(), updated_at: Date.now() }
      libraryFolders.push(folder)
      return readdirSync(path).map((name, i) => ({ ...libraryFile(`3${i}`.repeat(32), name, 64), folder: folder.id, path: [folder.name] }))
    }).map((file) => {
      if (!library.includes(file)) library.push(file)
      return { file, version: 'v1', resumed: false, duplicate_of: [] }
    })
  },
  'files/import_cancel': () => ({ cancelled: true }),
  'files/tags': () => [],
  'files/open_list': () => [],
  'files/restore': (p) => {
    for (const id of p.ids) {
      const at = libraryTrash.findIndex((f) => f.id === id)
      const [file] = libraryTrash.splice(at, 1)
      library.push({ ...file, trashed_at: null })
    }
    return { restored: p.ids.length }
  },
  'files/purge': (p) => {
    const ids = p.ids ?? libraryTrash.map((f) => f.id)
    for (const id of ids) libraryTrash.splice(libraryTrash.findIndex((f) => f.id === id), 1)
    return { removed: ids.length }
  },
  'files/preferences': () => preferences(),
  'files/preferences_reload': () => preferences(),
  'files/move': (p) => {
    for (const file of library) if (p.ids.includes(file.id)) file.folder = p.folder
    return { moved: p.ids.length }
  },
  'files/preview': () => ({ kind: 'none', mime: 'application/pdf', size: 1234, content_base64url: null, thumbnail: false }),
  'files/update': (p) => {
    const file = library.find((f) => f.id === p.id)
    if (p.starred !== undefined) file.starred = p.starred
    if (p.tags) file.tags = p.tags
    if (p.note !== undefined) file.note = p.note
    return file
  },
  'files/trash': (p) => {
    for (const id of p.ids) {
      const at = library.findIndex((f) => f.id === id)
      const [file] = library.splice(at, 1)
      libraryTrash.push({ ...file, trashed_at: Date.now() })
    }
    return { trashed: p.ids.length }
  },
  'files/local_only': () => ({ versions: library.length, bytes: 5330, unbacked_versions: 0, unbacked_bytes: 0, pending_sync: 0, last_sync_ok_at: Date.now() }),
  'device/successions': () => [],
  'transfer/status': () => null,
  'files/usage': () => ({ files: library.length, trashed: libraryTrash.length, versions: library.length, local_versions: library.length, blobs: 2, blob_bytes: 5330, open_copies: 0, max_file_bytes: 4294967296, trash_days: 30, last_check: null }),
  'files/backup_status': () => backupJobs,
  'files/download_status': () => [],
  'files/backup_cancel': (p) => {
    backupJobs.splice(backupJobs.findIndex((j) => j.file === p.id && j.version === p.version), 1)
    return null
  },
  'files/share_quote': () => ({ payer: account, estimated_bytes: 20000, existing: [] }),
  'files/share_links': () => [],
  'files/share_link': (p) => {
    if (shareLinkShouldFail) { shareLinkShouldFail = false; throw { code: 'UNAVAILABLE', message: 'retry link' } }
    return { share_id: 'd9'.repeat(32), url: 'https://example.test/#fixture-link', password: !!p.password }
  },
  'files/mount_status': () => ({ mounted: false, enabled: false, os: 'macos', supported: true, note: '' }),
  'files/cloud_list': () => [],
  'files/cloud_status': () => ({ complete: true, observed_at_ms: Date.now() }),
  'files/cloud_refresh': () => ({ cached: true }),
  'files/cloud_usage': () => ({
    reserved: 0,
    committed: 1300,
    storage_limit: LIMITS.Free.storage_bytes,
    backup_max_file_bytes: 100 * 1024 * 1024,
    status: 'within_limit',
    channel_limit: LIMITS.Free.active_channels,
    active_channels: 2,
    notice: cloudNotice,
    backups: 1,
    backup_bytes: 1300
  }),
  'files/cloud_breakdown': () => ({
    reserved: 0,
    committed: 1300,
    storage_limit: LIMITS.Free.storage_bytes,
    available: LIMITS.Free.storage_bytes - 1300,
    status: 'within_limit',
    backups: { reserved: 0, committed: 1300, items: 1 },
    links: { reserved: 0, committed: 0, items: 0 },
    vault: { reserved: 0, committed: 0, items: 0 },
    email: { reserved: 0, committed: 0, items: 0 },
    channels: { reserved: 0, committed: 0, items: 0 },
    file_requests: { reserved: 0, committed: 0, items: 0 },
    pending_release: { reserved: 0, committed: 0, items: 0 },
    other: { reserved: 0, committed: 0, items: 0 },
    cleanup_errors: 0,
    reconciled: true
  }),
  'files/save_shared': (p) => {
    const file = libraryFile('28'.repeat(32), 'plan.pdf', 2048)
    library.push(file)
    return { file, version: 'v1', resumed: false, duplicate_of: [] }
  },
  'sync/run': () => {
    for (const entry of vault) entry.synced = true
    return { pushed: 1 }
  },
  'vault/conflicts': () => conflicts,
  'vault/resolve': (p) => {
    conflicts = []
    return vault[0]
  },
  'approval/list': (p) => p?.ids_only ? [...requests.values()].filter((r) => r.state === 'awaiting_user').map((r) => r.id) : [...requests.values()],
  'approval/show': (p) => requests.get(p.id),
  'approval/respond': (p) => {
    const r = requests.get(p.id)
    assert.equal(p.digest, r.digest)
    r.state = p.approve ? 'done' : 'rejected'
    emit('approval/changed')
    return r
  },
  'approval/cancel': (p) => {
    const r = requests.get(p.id)
    assert.equal(r.state, 'awaiting_user')
    r.state = 'cancelled'
    return r
  },
  'approval/reconcile': () => [...requests.values()].filter((r) => ['awaiting_user', 'executing', 'unknown'].includes(r.state)),
  // The main process hashes nothing itself: it passes the picked path.
  'approval/check_file': (p) => {
    const r = requests.get(p.id)
    r.file_check = { name: basename(p.path), size: 12, matches: true, checked_at: Date.now() }
    return r
  },
  'attest/usage': () => ({ charged: 3, allowed: 100, remaining: 97, valid_until_ms: Date.now() + 86_400_000, history: [{ month: 202609, allowed: 100, charged: 12 }] }),
  'attest/readiness': (p) => ({
    ready: formalApprove,
    blockers: formalApprove ? [] : ['FORMAL_APPROVE'],
    warnings: [],
    login: true,
    formal_approve: formalApprove,
    purpose: p?.id ? 'Statement' : null,
    policy: { frozen: false, allowed_purposes: ['FileAttestation', 'Statement', 'AppAction'], daily_executions: 20 },
    usage: { allowed: 100, charged: 3, remaining: 97, read_at: Date.now() }
  }),
  'attest/history': () => [
    { execution: 'e1'.repeat(32), approval: null, stage: 'complete', statement: { profile: 'text', content: { text: 'Signed before' } }, origin: 'https://dmsg.net', created_at: Date.now(), device_id: '11'.repeat(32), this_device: true },
    { execution: 'e2'.repeat(32), approval: 'ff'.repeat(32), stage: 'complete', statement: { profile: 'text', content: { text: 'Signed on the laptop' } }, origin: 'https://dmsg.net', created_at: Date.now() - 60_000, device_id: '22'.repeat(32), this_device: false }
  ],
  'attest/export': (p) => ({ format: 'dmsg-attestation/1', account, home: 'aaaaa-aa', request_id: p.execution, cose_sign1: 'x', cose_key: 'y', receipt: 'z' }),
  'attest/verify': (p) => {
    assert.equal(p.bundle.format, 'dmsg-attestation/1')
    // A bundle checked against a changed file: the signature stands, the content does not.
    const mismatch = !!p.file
    return {
      valid: !mismatch,
      statement: { profile: 'text', issuer: 'x', content: { text: 'Signed before' } },
      content: mismatch ? 'mismatch' : 'text',
      signature: true,
      evidence: true,
      binding: true,
      key_fingerprint: 'ab'.repeat(32),
      account,
      home: 'aaaaa-aa',
      device_id: '11'.repeat(32),
      security_epoch: 3,
      approved_at: Date.now(),
      origin: 'https://dmsg.net',
      certified_at: Date.now(),
      current: 'active'
    }
  },
  'attest/action': (p) => {
    assert.equal(p.source, 'gui')
    assert.equal(Buffer.from(p.action, 'base64url').toString(), 'prepared action')
    return created('a1'.repeat(32), 'attest', {
      origin: 'https://app.example',
      file: null,
      purpose: 'AppAction',
      statement: {
        profile: 'app_action',
        issuer: 'x',
        content: { app_id: 'token-list', origin: 'https://app.example', command: 'review', args: [{ name: 'score', value: '5' }], operation_id: 'cd'.repeat(32), expires_at: Date.now() + 300_000 }
      },
      // As the registered schema renders it: the application's wording, by locale.
      action: {
        title: { en: 'Review the listing', zh: '审核上架' },
        fields: [
          { name: 'score', label: { en: 'Score', zh: '评分' }, value: { type: 'nat', text: '5' } },
          { name: 'public', label: { en: 'Publish now' }, value: { type: 'bool', label: { en: 'Yes, publish' } } }
        ],
        files: []
      }
    })
  },
  'device/key': () => ({
    available: true,
    device_bound: false,
    biometry: true,
    hardware_tier: 'secure_enclave',
    bound_tier: null,
    binding_upgrade_available: false,
    key: null,
    waiting: [],
    policy: [],
    devices: [
      { device_id: '11'.repeat(32), this_device: true, key_id: null },
      { device_id: '12'.repeat(32), this_device: false, key_id: null }
    ]
  }),
  'device/key_request': () => ({ device_id: '11'.repeat(32), token: 'fixture-device-key-request' }),
  'device/key_register': (p) => created('5b'.repeat(32), 'approval_key', { device_id: '11'.repeat(32), this_device: true, key_id: '5a'.repeat(32) }),
  'device/approve': (p) => {
    assert.equal(p.source, 'gui')
    assert.equal(p.token, 'pairing-token')
    return created('d3'.repeat(32), 'device_pair', { device_id: p.device, role: 'Administrator', capabilities: ['ContentSign', 'VaultUnlock', 'RootManage'] })
  },
  'device/revoke': (p) => {
    assert.equal(p.source, 'gui')
    const ticket = created(randomBytes(32).toString('hex'), 'device_revoke', { device_id: p.device, this_device: false })
    ticket.created_at = Date.now()
    ticket.expires_at = ticket.created_at + 600_000
    return ticket
  },
  'device/capabilities': (p) => {
    assert.equal(p.source, 'gui')
    return created('d2'.repeat(32), 'device_capabilities', { device_id: p.device, capabilities: p.capabilities, this_device: false })
  },
  'attest/request': (p) => {
    assert.equal(p.source, 'gui')
    const { profile, text, subject } = p.statement
    const sha256 = profile === 'text' ? undefined : (p.statement.sha256 ?? '5a'.repeat(32))
    const file = p.file
      ? { name: basename(p.file), size: 12, path: p.file, library: null }
      : p.library
        ? { name: 'report.pdf', size: 2048, path: null, library: p.library }
        : null
    const created = {
      ...request,
      id: { text: '99', file_statement: '9a', digest: '9b' }[profile].repeat(32),
      source: 'gui',
      state: 'awaiting_user',
      expires_at: Date.now() + 600_000,
      type: 'attest',
      kind: 'attest',
      risk: 'normal',
      digest: '88'.repeat(32),
      detail: {
        origin: 'https://dmsg.net',
        purpose: profile === 'digest' ? 'FileAttestation' : 'Statement',
        statement: { profile, issuer: 'x', subject: subject ?? null, content: { text, sha256 } },
        file,
        file_checked: file ? true : null
      }
    }
    requests.set(created.id, created)
    return created
  },
  'account/show': () => ({
    account,
    account_version: 7,
    security_epoch: 3,
    root_generation: 2,
    devices: [
      { device_id: '11'.repeat(32), role: 'Administrator', capabilities: ['ContentSign', 'VaultUnlock', 'RootManage', 'FormalApprove'], added_at: Date.now(), added_by: null, revoked_at: null, current: true },
      { device_id: '12'.repeat(32), role: 'Administrator', capabilities: ['ContentSign', 'VaultUnlock'], added_at: Date.now(), added_by: '11'.repeat(32), revoked_at: null, current: false }
    ]
  }),
  'session/accounts': () => [
    { account, device_id: '11'.repeat(32), bound: true, fast_unlock: false, login_unlocked_at: Date.now(), current: true },
    { account: other, device_id: '12'.repeat(32), bound: true, fast_unlock: false, login_unlocked_at: Date.now() - 1, current: false }
  ],
  'session/switch': (p) => ({ ...status(), state: 'locked', account: p.account }),
  'session/logout': () => {
    session = 'logged_out'
    fastUnlock = false
    fastPresence = null
    loginResult = { pending: false, checking: false, done: false, error: null, approval: null }
    return status()
  },
  'session/fast_unlock': (p) => {
    fastUnlock = p.enable === true
    return status()
  },
  'session/unlock': (p) => {
    if (!(p?.fast && fastUnlock)) throw { code: 'AUTH_REQUIRED', message: 'Log in' }
    if (declineUnlock) throw { code: 'FORBIDDEN', message: 'Declined' }
    session = 'unlocked'
    return status()
  },
  'account/security': () => {
    if (noLogin) throw { code: 'AUTH_REQUIRED', message: 'Log in' }
    return {
      logins: [{ principal: login, current: !legacyHolderLoggedIn }, ...(legacyHolderBound ? [{ principal: legacyHolder, current: legacyHolderLoggedIn }] : [])],
      policy: { frozen: false, allowed_purposes: ['FileAttestation', 'Statement', 'AppAction'], daily_executions: 20 },
      recovery_delay_ms: 3 * 86_400_000,
      recovery_enabled: true,
      recovery_updating: false,
      pq: {
        root_suite: 'dmsg-root-v3',
        pq_root_strict: false,
        pq_since_generation: null,
        pq_lock: false,
        content_recovery: 'vetkd_classic',
        offline_kit_id: null,
        offline_rk_pub: null,
        offline_recovery_ready: false,
        all_vault_devices_pq: true,
        devices_without_pq: 0
      },
      pending_recovery: pendingRecovery,
      notification: recoveryWarning?.pending ? notificationModel.ref({kind:'recovery',id:recoveryWarning.digest}) : null,
      recovered_device: null
    }
  },
  'account/bind_approve': (p) => {
    assert.equal(p.source, 'gui')
    assert.equal(p.token, 'binding-token')
    const created = {
      ...request,
      id: 'b1'.repeat(32),
      source: 'gui',
      state: 'awaiting_user',
      type: 'account',
      kind: 'account',
      risk: 'high',
      digest: 'b2'.repeat(32),
      detail: { change: 'bind_login', principal: p.principal, nonce: 'b3'.repeat(32) }
    }
    requests.set(created.id, created)
    return created
  },
  'approval/quote': (p) => {
    assert.deepEqual(p, { id: checkoutRequest.id, selection: ledger })
    const quoted = {
      ...checkoutRequest,
      digest: 'c3'.repeat(32),
      detail: {
        ...checkoutRequest.detail,
        checkout: {
          id: 'c4'.repeat(32),
          actor: login,
          sku: 'pro',
          terms: { method: 'Cash', ledger, asset: 'ICP', amount: '300000000', fee_reserve: '20000', decimals: 8, funding_deadline_ms: Date.now() + 600_000 }
        }
      }
    }
    requests.set(quoted.id, quoted)
    return quoted
  },
  'handle/operations': () => structuredClone(nameOps),
  'handle/mine': () => [{ name: 'smoke', display_handle: 'Smoke', version: 1 }],
  'handle/price': (p) => {
    const canonical = p.name.toLowerCase()
    const quote = { name: canonical, display_handle: p.name, price: '10000000000', fee: '10000', most: '10000020000', ledger: pandaLedger, owner: null, reserved: false, system_reserved: false }
    if (p.name === 'smoke') return { ...quote, owner: account }
    if (p.name === 'taken') return { ...quote, owner: peer }
    if (canonical === 'postmaster' || canonical.startsWith('dmsg')) return { ...quote, display_handle: canonical, system_reserved: true }
    if (p.name === 'oldpanda' || p.name === 'heldpanda') return {
      ...quote,
      owner: p.name === 'oldpanda' && legacyNameClaimed ? account : null,
      reserved: true,
      claim: { claimable: p.name === 'oldpanda' && (legacyHolderLoggedIn || legacyHolderCredential), quarantined: p.name === 'heldpanda', login: legacyHolderLoggedIn ? legacyHolder : login, holders: [legacyHolder] }
    }
    return quote
  },
  'handle/claim': (p) => {
    assert.equal(legacyHolderLoggedIn || legacyHolderCredential, true)
    return created(nextRequest(), 'handle', { id: 'b6'.repeat(32), name: p.name, action: 'ClaimLegacy', caller: legacyHolder, caller_role: 'holder', phase: 'prepared' })
  },
  'handle/register': (p) =>
    created(nextRequest(), 'handle', {
      id: 'b7'.repeat(32),
      name: p.name,
      action: 'Register',
      caller: account,
      caller_role: 'login',
      total: '10000000000',
      fee: '10000',
      most: '10000020000',
      from: null,
      to: account,
      phase: 'prepared'
    }),
  'handle/transfer': (p) => {
    const op = {
      id: 'b8'.repeat(32),
      name: p.name,
      action: 'Transfer',
      caller: account,
      caller_role: 'login',
      total: null,
      fee: null,
      most: null,
      from: account,
      to: p.target,
      phase: 'prepared',
      expired: false,
      until_ms: null,
      created_at_ms: Date.now(),
      token: transferToken,
      accepted_until_ms: null
    }
    nameOps = [op]
    return { operation: op.id, token: transferToken }
  },
  'handle/transfer_commit': (p) => {
    const { token: _token, accepted_until_ms: _until, ...op } = nameOps.find((o) => o.id === p.id)
    return created(nextRequest(), 'handle', op)
  },
  'handle/accept': () =>
    created(nextRequest(), 'handle', {
      id: 'b9'.repeat(32),
      name: 'gift',
      action: 'AcceptTransfer',
      caller: account,
      caller_role: 'login',
      total: null,
      fee: null,
      most: null,
      from: peer,
      to: account,
      phase: 'prepared'
    }),
  'handle/forget': (p) => {
    nameOps = nameOps.filter((op) => op.id !== p.id)
    return { forgotten: true }
  },
  'profile/show': () => published,
  'profile/display': () => ({ state: 'present', name: published.name, avatar: published.avatar_url ? methods['profile/avatar_image']({ avatar_url: published.avatar_url }) : null, updated_at: published.updated_at, observed_at_ms: Date.now(), stale: false, refreshing: false }),
  'cache/status': () => ({domains:[]}),
  'cache/clear': () => null,
  'profile/pending': () => principalUnknown,
  'profile/publish': (p) => {
    if (principalUnknown) throw { code: 'PENDING', message: 'Account journal awaiting confirmation' }
    pendingPrincipal = { ...p, updated_at: published.updated_at + 1 }
    if (losePrincipalReply) {
      losePrincipalReply = false
      published = pendingPrincipal
      pendingPrincipal = null
      principalUnknown = true
      throw { code: 'EXECUTION_UNKNOWN', message: 'Update reply lost after publication' }
    }
    if (!deferPrincipal) {
      published = pendingPrincipal
      pendingPrincipal = null
      return { published: true, version: published.updated_at, published_version: published.updated_at }
    }
    return { published: false, version: pendingPrincipal.updated_at, published_version: published.updated_at }
  },
  'profile/retry': () => {
    if (pendingPrincipal) published = pendingPrincipal
    pendingPrincipal = null
    principalUnknown = false
    return { published: true, version: published.updated_at, published_version: published.updated_at }
  },
  'profile/avatar': (p) => p.remove ? null : `https://api.dmsg.net/public/accounts/${account}/avatar/${'a1'.repeat(32)}`,
  'profile/avatar_image': (p) => {
    assert.deepEqual(Object.keys(p), ['avatar_url'])
    assert.ok(p.avatar_url.startsWith('https://'))
    return { mime: 'image/png', url: `data:image/png;base64,${PIXEL}` }
  },
  'connect/invite': () => ({ invite_id: 'ac'.repeat(32), url: 'https://connect.dmsg.net/v1/pair#smoke', expires_at: Date.now() + 600_000 }),
  'connect/candidates': () => ({ candidates: [{ pairing_id: 'bd'.repeat(32), label: 'Smoke browser' }], rejected: 0 }),
  'connect/grant': (p) => { assert.equal(p.human, true); return { pairing_id: p.pairing, label: 'Smoke browser' } },
  'connect/revoke': () => ({}),
  'connect/pairings': () => {
    // Signed with the device key, which a lock drops.
    if (session !== 'unlocked') throw { code: 'LOCKED', message: 'Locked' }
    return []
  },
  'connect/sync': () => ({ fetched: 0 }),
  'channel/list': () => [channel, ...legacyDrafts],
  'channel/show': (p) => legacyDrafts.find((d) => d.id === p.id) ?? channel,
  'channel/pq_status': () => ({ effective: true, total_recipients: 2, pq_recipients: 2 }),
  'qr/png': () => ({ qr: 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=' }),
  'channel/sync': () => ({ through: channel.message_cursor, received: 0 }),
  'channel/queue': p => ({ message_id: p.message_id }),
  'channel/delete_legacy_draft': (p) => {
    assert.ok(legacyDrafts.some((d) => d.id === p.id))
    legacyDrafts = legacyDrafts.filter((d) => d.id !== p.id)
    return { deleted: true }
  },
  'channel/messages': (p) =>
    legacyDrafts.some((d) => d.id === p.id) ? [] : p.before !== undefined
      ? messages.filter((m) => m.seq < p.before).slice(-(p.limit ?? 200))
      : messages.filter((m) => m.seq > (p.after ?? 0)).slice(0, p.limit ?? 200),
  'channel/message_page': (p) => {
    const rows = legacyDrafts.some((d) => d.id === p.id) ? [] : messages.filter((m) => m.seq < (p.before ?? Number.MAX_SAFE_INTEGER))
    const items = rows.slice(-(p.limit ?? 200)), has_more = rows.length > items.length
    return { items, has_more, next_before: has_more ? items[0].seq : null }
  },
  'channel/earlier': (p) => methods['channel/message_page'](p),
  'channel/send': (p) => {
    // An edit changes the message it names, as the daemon applies it.
    const edited = p.edit_of && messages.find((m) => m.seq === p.edit_of.seq)
    if (edited) Object.assign(edited, { text: p.text, edited_at: Date.now() })
    else messages.push({ ...messages[0], seq: messages.length + 1, account, message_id: p.message_id, text: p.text, digest: 'dd'.repeat(32) })
    return { message_id: p.message_id, receipt: { seq: messages.length }, message: edited ?? messages.at(-1) }
  },
  'channel/outbox': () => [],
  'channel/receipts': () => ({ latest_seq: messages.length, cursors: { [peer]: { delivered: messages.length, read: 1 } } }),
  'channel/names': (p) => Object.fromEntries(p.accounts.map((a) => [a, { name: a === peer ? 'Peer Person' : a === account ? published.name : a === other ? 'Work account' : null, stale: false }])),
  'channel/mark': (p) => ({ ...channel, read: p.through, unread: 0 }),
  'channel/draft': () => ({ saved: true }),
  'channel/settings': (p) => {
    if (p.name) channel.name = p.name
    if (p.muted !== undefined) channel.muted = p.muted
    if (p.muted_until !== undefined) { channel.muted = true; channel.muted_until = p.muted_until; channel.notification_pending = true }
    return channel
  },
  'channel/search_rich': (p) => ({
    hits: messages.filter(m => m.text?.includes(p.query)).map(message => ({ channel: p.id, message })),
    has_more: false
  }),
  'channel/hide': (p) => ({ ...messages.find((m) => m.seq === p.seq), hidden: p.hidden }),
  'channel/send_file': (p) => {
    const file = library.find((f) => f.id === p.file)
    messages.push({ ...messages[0], seq: messages.length + 1, account, message_id: p.message_id, text: p.text, file: { name: file.name, size: file.size } })
    return { receipt: { seq: messages.length }, message: messages.at(-1) }
  },
  'channel/download': (p) => ({ name: 'plan.pdf', size: 2048, sha256: 'aa'.repeat(32), path: p.path }),
  'channel/control': (p) => {
    if (p.action.type === 'role') Object.assign(channel.ledger.members[p.action.account], { role: p.action.role, can_rotate: p.action.can_rotate })
    if (p.action.type === 'archive') channel.ledger.status = 'archived'
    return channel
  },
  'channel/history': (p) => {
    channel.ledger.members[p.account].history.push([p.from, p.to])
    return channel.ledger
  },
  'channel/reactivate': () => {
    channel.ledger.status = 'active'
    return channel
  },
  'channel/rekey': () => {
    channel.ledger.epoch += 1
    return channel
  },
  'channel/owner_propose': (p) => ({ format: 'dmsg-channel-owner-transfer/1', channel: channel.id, payload: { to: p.account }, acceptance: null }),
  'inbox/list': () => [
    { order_id: '77'.repeat(32), sender: peer, state: 'visible', text: 'A private letter', created_at: Date.now(), read: false, archived: false }
  ],
  'inbox/outgoing': () => [{ order_id: 'a1'.repeat(32), recipient: peer, text: 'A letter I sent\nwith a second line', sent_at: Date.now() - 60_000 }],
  'inbox/order': () => ({ state: 'visible' }),
  'inbox/status': () => ({ complete: true, observed_at_ms: Date.now() }),
  'inbox/policy': () => ({ mode: 'contacts', version: 1 }),
  'inbox/configure': (p) => ({ ...p, version: 2 }),
  'inbox/mark': (p) => ({ order_id: p.order, read: p.read, archived: p.archived }),
  'inbox/send': (p) => ({ order_id: p.order, state: 'visible' }),
  'wallet/readiness': () => {
    if (wallets.state.readinessError) throw { code: 'UNAVAILABLE', message: 'temporary wallet service outage' }
    return {blockers:wallets.state.blockers,payer:{principal:'xkbqi-2qaaa-aaaah-qbpqq-cai'},balance:{balance:'50000000000'}}
  },
  'wallet/list': wallets.list,
  'wallet/principal': () => ({ principal: 'xkbqi-2qaaa-aaaah-qbpqq-cai' }),
  'wallet/cosigners': () => wallets.state.localKeys,
  // This Mac has no Secure Enclave: only an explicit software key is made.
  'wallet/cosigner_new': (p) => {
    if (p.hardware) throw { code: 'UNAVAILABLE', message: 'no hardware cosigner key on this device' }
    const key = { label: p.label, public_key: '03' + '22'.repeat(32), hardware: false, backend: 'software' }
    wallets.state.localKeys.push(key)
    return { key, intent: { kind: 'add_cosigner' } }
  },
  'wallet/quote_preview': () => walletPreview,
  'wallet/quote': () => ({ ...walletPreview, quote_id: 'b3'.repeat(32) }),
  'wallet/deposits': () => deposits,
  'wallet/activation_abort': (p) => {
    if (abortShouldFail) { abortShouldFail = false; throw { code: 'UNAVAILABLE', message: 'retry abort' } }
    const deposit = deposits.find((d) => d.quote_id === p.quote)
    assert.ok(deposit?.abortable)
    deposit.abortable = false
    return { quote_id: p.quote }
  },
  'wallet/refund': (p) => {
    const i = deposits.findIndex((d) => d.quote_id === p.quote && d.refundable)
    assert.ok(i >= 0, 'a refundable deposit')
    deposits.splice(i, 1)
    return { quote_id: p.quote, to: payer, block: 42 }
  },
  'plan/status': () => planStatus(),
  'plan/catalog': () => ({
    version: 1,
    effective_at_ms: Date.now() - 30 * DAY,
    plans: [
      { plan_id: 'Free', price_cents: 0, limits: LIMITS.Free, terms_version: 1 },
      { plan_id: 'Plus', price_cents: 500, limits: LIMITS.Plus, terms_version: 1 },
      { plan_id: 'Pro', price_cents: 1500, limits: LIMITS.Pro, terms_version: 1 },
      { plan_id: 'Max', price_cents: 5000, limits: LIMITS.Max, terms_version: 1 }
    ],
    storage_products: [{ product_id: pack, storage_bytes: 100_000_000_000, price_cents: 1000 }]
  }),
  'plan/assets': () => [{ ledger, asset: 'ICP', decimals: 8, network_fee: '10000' }],
  'plan/checkouts': () => checkouts,
  'plan/quote': (p) => {
    const now = Date.now()
    // A renewal starts when the term ends; an upgrade and a storage pack last until then.
    const renewal = membership !== 'free' && p.sku === 'plus'
    const partial = p.sku.startsWith('upgrade-') || p.sku === pack
    const job = {
      id: ['88', '89', '8a', '8b', '8c', '8d'][checkouts.length].repeat(32),
      actor: 'aaaaa-aa',
      origin: 'https://dmsg.net',
      accept_by_ms: now + 300_000,
      sku: p.sku,
      amount_usd_micros: '5000000',
      starts_at_ms: renewal ? termEnds : now,
      expires_at_ms: renewal ? termEnds + 365 * DAY : partial ? termEnds : now + 365 * DAY,
      terms:
        p.method === 'cash'
          ? {
              method: 'Cash',
              ledger,
              asset: 'ICP',
              amount: '500000000',
              fee_reserve: '20000',
              network_fee: '10000',
              decimals: 8,
              funding_deadline_ms: now + 600_000,
              activation_deadline_ms: now + 1_200_000
            }
          : { method: 'Panda', neuron: p.selection, required_stake_e8s: '2000000000000', application_deadline_ms: now + DAY, committed_until_ms: termEnds + 365 * DAY },
      stage: 'review',
      created_at_ms: now + checkouts.length,
      digest: 'de'.repeat(32)
    }
    checkouts.push(job)
    return job
  },
  'plan/order': (p) => {
    if (!orderViews[p.id]) throw { code: 'NOT_FOUND', message: 'Not found' }
    return orderViews[p.id]
  },
  'plan/panda': () => ({
    governance: 'dwv6s-6aaaa-aaaaq-aacta-cai',
    ledger: pandaLedger,
    paused: false,
    rate: { policy_version: 1, r_num: '1', r_den: '1', effective_at_ms: Date.now() - DAY },
    plans: [
      { plan_id: 'Plus', required_stake_e8s: '2000000000000' },
      { plan_id: 'Pro', required_stake_e8s: '6000000000000' },
      { plan_id: 'Max', required_stake_e8s: null }
    ],
    payer,
    neurons: [
      { id: '6b'.repeat(32), stake_e8s: '2500000000000', dissolving: false, unlock_at_ms: Date.now() + 400 * DAY },
      { id: '6c'.repeat(32), stake_e8s: '2500000000000', dissolving: true, unlock_at_ms: Date.now() + 400 * DAY },
      { id: '6d'.repeat(32), stake_e8s: '2500000000000', dissolving: false, unlock_at_ms: Date.now() + 10 * DAY }
    ]
  }),
  'plan/refund_quote': (p) => ({ order: p.id, refund: '450000000', received: '449990000', fee: '10000', asset: 'ICP', decimals: 8, stops_at_ms: Date.now(), until_ms: Date.now() + 6 * DAY }),
  'plan/cancel': (p) => {
    membership = 'free'
    orderViews[p.id] = { ...orderViews[p.id], id: p.id, method: 'Cash', status: 'Cancelled', expires_at_ms: Date.now() }
    return { ...orderViews[p.id], refunds: [{ to: payer, amount: '449990000', status: 'Succeeded' }] }
  },
  'plan/discard': (p) => {
    checkouts.splice(
      checkouts.findIndex((job) => job.id === p.id),
      1
    )
    return { discarded: true }
  },
  'plan/notice_ack': (p) => {
    assert.equal(p.id, cloudNotice.id)
    cloudNotice.acknowledged_at = Date.now()
    return { acknowledged: true }
  },
  'payer/status': () => ({
    principal: payerSource === 'pem' ? '2vxsx-fae' : payer,
    source: payerSource,
    balances: [
      { ledger, asset: 'ICP', decimals: 8, balance: '1200000000' },
      { ledger: pandaLedger, asset: 'PANDA', decimals: 8, balance: '50000000000' }
    ]
  }),
  'payer/use': (p) => {
    payerSource = p.pem ? 'pem' : 'login'
    return { principal: payerSource === 'pem' ? '2vxsx-fae' : payer, source: payerSource }
  },
  'agent/quota': () => ({ used: 2, limit: 3 }),
  'agent/ids': () => ({
    active: claude,
    agents: [
      {
        label: 'claude',
        agent_id: claude,
        resident: false,
        credential: true,
        credential_at: Date.now() - 3_600_000,
        paused: agentPaused,
        created_at: Date.now(),
        sessions: [{ session: 'mcp-1', updated_at: Date.now() - 60_000 }]
      }
    ],
    hosts: [{ host: 'https://api.al.ink', label: 'alink', allowed: true }],
    blocked_senders: [],
    vocabulary: ['account.read', 'vault.list', 'vault.read:<tag>', 'vault.secret:<item>', 'files.read:<folder>', 'discourse.read:<origin>', 'mail.write:<origin>']
  }),
  'agent/mail_push': (p) => ({agent:p.agent, enabled:mailPushEnabled, subscriptions:[]}),
  'agent/mail_push_set': (p) => { mailPushEnabled=p.enabled; return {agent:p.agent,enabled:mailPushEnabled,subscriptions:[]} },
  'agent/credential': (p) => ({ agent_id: p.agent, credential: 'dmsg-agent-smoke' }),
  'agent/pause': (p) => {
    agentPaused = p.on
    return { label: 'claude', agent_id: claude, paused: p.on }
  },
  'agent/remove': (p) => ({ label: 'claude', agent_id: p.agent }),
  'agent/profile': (p) => ({
    agent_id: p.agent,
    profiles: [{ service: 'https://api.dmsg.net', profile: { id: claude, name: 'Claude', description: 'Research agent', updated_at: Date.now(), event_id: 'e1' } }]
  }),
  'agent/delegations': () => [
    { id: '91'.repeat(32), generation: 1, kind: { type: 'grant', id: `${account}.c1`, subject: claude }, stage: 'accepted', created_at: Date.now() - 86_400_000 }
  ],
  'ap/read': (p) => {
    const reads = {
      'agent-protocols://rooms': { rooms: [{ room_id: 'r1', host: 'https://api.al.ink', topic: 'Planning', status: 'active', unread_count: 2, pending_inbox_count: 0 }] },
      'agent-protocols://drafts/held': { drafts: [] },
      'agent-protocols://inbox/pending': { items: [] },
      'agent-protocols://rooms/r1': { room: { host: 'https://api.al.ink', room_id: 'r1', status: 'active', topic: 'Planning' } },
      'agent-protocols://rooms/r1/members': { members: [{ agent_id: claude, role: 'owner', status: 'active', is_creator: true }] },
      'agent-protocols://rooms/r1/timeline': { items: [{ room_id: 'r1', seq: 1, type: 'message.create', kind: 'durable', actor: claude, accepted_at: Date.now(), summary: 'Kickoff notes' }] }
    }
    return { uri: p.uri, value: reads[p.uri] }
  },
  'agent/principal': () => ({
    principal_id: `https://id.dmsg.net/${account}`,
    type: 'Person',
    published: true,
    version: 2,
    published_version: 2,
    next_generation: 2,
    controllers: showController ? [
      { generation: 1, agent_id: 'did:agent:' + 'C'.repeat(43), name: 'desktop', delegation: '*', valid_from: Date.now(), retired_at: null }
    ] : []
  }),
  'agent/register': (p) => {
    assert.equal(p.source, 'gui')
    const created = {
      ...request, id: '97'.repeat(32), source: 'gui', type: 'principal', kind: 'agent',
      state: 'awaiting_user',
      detail: { change: 'register', generation: 2, name: p.name, delegation: p.unrestricted ? 'Unrestricted' : { Restricted: { scopes: p.scopes, audiences: p.audiences } } }
    }
    requests.set(created.id, created)
    return created
  },
  'agent/credentials': () => [
    {
      id: `${account}.c1`,
      subject: claude,
      scopes: ['message.draft'],
      audiences: ['https://dmsg.net'],
      status: 'active',
      controller: 'did:agent:' + 'C'.repeat(43),
      expires_at: Date.now() + 86_400_000,
      accepted_at: Date.now() - 86_400_000
    }
  ],
  'ap/call': agentFixture(claude),
  'mcp-events/status': () => ({ state: 'unlocked', fetching: true, last_fetch: null, rejected: 0 }),
  'mcp-events/list': () => ({ endpoints }),
  'mcp-events/create': (p) => {
    const endpoint = { endpoint_id: 'ee'.repeat(16), url: `https://api.dmsg.net/mcp-events/${'ee'.repeat(16)}`, state: 'active', agent: null, context: p.context, created_at: Date.now(), binding: {} }
    endpoints.push(endpoint)
    return { ...endpoint, secret: 'whsec_smoke' }
  },
  'grants/list': () => grants,
  'grants/add': (p) => {
    const grant = { id: `ab${grants.length}`.padEnd(16, '0'), grantee: p.agent, capabilities: p.capabilities, created_at: Date.now(), expires_at: p.days ? Date.now() + p.days * 86_400_000 : null, revoked_at: null }
    grants.push(grant)
    return grant
  },
  'audit/list': (p) => ({
    entries: p.agent === 'owner' ? audit.filter((e) => e.actor === 'owner') : audit
  }),
  'agent/grant': (p) => {
    assert.equal(p.source, 'gui')
    assert.deepEqual(p.scopes, ['message.draft'])
    const created = {
      ...request,
      id: '96'.repeat(32),
      source: 'gui',
      state: 'awaiting_user',
      type: 'delegation',
      kind: 'agent',
      digest: '95'.repeat(32),
      detail: {
        id: '94'.repeat(32),
        generation: 1,
        stage: 'prepared',
        kind: { type: 'grant', id: `${account}.x`, subject: claude, scopes: p.scopes, audiences: p.audiences, expires_at: Date.now() + p.days * 86_400_000 }
      }
    }
    requests.set(created.id, created)
    return created
  },
  'plan/checkout': (p) => {
    assert.equal(p.source, 'gui')
    return payment(p.id, false)
  },
  // A qualified PANDA application is applied immediately.
  'plan/advance': (p) => {
    assert.equal(p.source, 'gui')
    return payment(p.id, true)
  }
}
// The daemon answers every pass with the counts after it.
const noticeNext = methods['notifications/next']
methods['notifications/next'] = (p) => ({ ...noticeNext(p), status: methods['notifications/status']() })
/** The events a method's success announces before its reply, as the daemon's `events_of` names them. */
emailContactsFixture(methods, peer)

const announced = {
  'vault/create': ['vault/changed'],
  'vault/edit': ['vault/changed'],
  'vault/duplicate': ['vault/changed'],
  'vault/delete': ['vault/changed'],
  'vault/restore': ['vault/changed'],
  'vault/tags': ['vault/changed'],
  'vault/revert': ['vault/changed'],
  'vault/resolve': ['vault/changed'],
  'vault/import': ['vault/changed'],
  'sync/run': ['sync/changed', 'vault/changed'],
  'files/import': ['files/changed'],
  'files/restore': ['files/changed'],
  'files/purge': ['files/changed'],
  'files/preferences_reload': ['files/changed', 'files/mount_changed'],
  'files/move': ['files/changed'],
  'files/update': ['files/changed'],
  'files/trash': ['files/changed'],
  'files/save_shared': ['files/changed'],
  'files/backup_cancel': ['files/changed'],
  'channel/send': ['channel/changed'],
  'channel/earlier': ['channel/changed'],
  'channel/settings': ['channel/changed'],
  'channel/delete_legacy_draft': ['channel/changed'],
  'legacy/delete_channel': ['legacy/changed', 'sync/changed'],
  'channel/send_file': ['channel/changed'],
  'channel/control': ['channel/changed'],
  'channel/history': ['channel/changed'],
  'channel/reactivate': ['channel/changed'],
  'channel/rekey': ['channel/changed'],
  'channel/owner_propose': ['channel/changed'],
  'inbox/configure': ['inbox/changed'],
  'session/switch': ['session/changed', 'approval/changed'],
  'session/logout': ['session/changed', 'approval/changed', 'login/changed'],
  'session/unlock': ['session/changed', 'approval/changed'],
  'account/create': ['session/changed'],
  'legacy/pair': ['legacy/changed'],
  'session/fast_unlock': ['session/changed'],
  'attest/request': ['approval/changed'],
  'attest/action': ['approval/changed'],
  'approval/cancel': ['approval/changed'],
  'approval/reconcile': ['approval/changed'],
  'approval/check_file': ['approval/changed'],
  'device/capabilities': ['approval/changed'],
  'device/approve': ['approval/changed'],
  'device/key_register': ['approval/changed'],
  'device/revoke': ['approval/changed'],
  'account/bind_approve': ['approval/changed'],
  'approval/quote': ['approval/changed'],
  'plan/checkout': ['approval/changed'],
  'plan/advance': ['approval/changed'],
  'handle/claim': ['approval/changed'],
  'handle/register': ['approval/changed'],
  'handle/accept': ['approval/changed'],
  'handle/transfer_commit': ['approval/changed'],
  'agent/grant': ['approval/changed'],
  'connect/grant': ['connect/changed'],
  'connect/revoke': ['connect/changed'],
  'grants/add': ['agent/changed'],
  'agent/credential': ['agent/changed'],
  'agent/pause': ['agent/changed'],
  'agent/remove': ['agent/changed']
}
/** Methods whose next reply waits for the test (`hold`), to see a click's work under way. */
const held = new Map()
const heldFilters = new Map()
const displayStates = new Map()
const server = createServer((_req, res) => res.writeHead(404).end())
const wss = new WebSocketServer({ noServer: true })
let unavailable = false
server.on('upgrade', (req, socket, head) => {
  if (unavailable) return socket.end('HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n')
  if (req.url !== '/ws/app/v1' || req.headers.authorization !== `Bearer ${token}`) {
    socket.write('HTTP/1.1 401 Unauthorized\r\n\r\n')
    return socket.destroy()
  }
  wss.handleUpgrade(req, socket, head, (ws) => {
    sockets.push(ws)
    ws.on('message', (data) => {
      const message = JSON.parse(String(data))
      calls.push(message)
      const handler = methods[message.method]
      let reply
      try {
        reply = handler
          ? { jsonrpc: '2.0', id: message.id, result: handler(message.params ?? {}) }
          : { jsonrpc: '2.0', id: message.id, error: { code: -32601, message: 'method not found', data: { code: 'NOT_FOUND' } } }
      } catch (failure) {
        // A handler throws `{code, message}` for a daemon error.
        reply = { jsonrpc: '2.0', id: message.id, error: { code: -32000, message: failure.message, data: { code: failure.code } } }
      }
      if (handler && !reply.error && ['local','swr','fresh'].includes(message.params?.mode)) {
        reply.result = {state:reply.result === null ? 'absent':'present',data:reply.result,observed_at_ms:Date.now(),stale:false,refreshing:false,error:null,...displayStates.get(message.method)}
      }
      const send = () => {
        if (['profile/publish', 'profile/retry'].includes(message.method) && reply.result?.published) emit('profile/changed')
        if (handler && !reply.error && !(message.method === 'session/unlock' && message.params?.pairing_poll === true)) {
          for (const type of announced[message.method] ?? []) emit(type, { method: message.method })
        }
        ws.send(JSON.stringify(reply))
      }
      if (held.has(message.method) && (!heldFilters.has(message.method) || heldFilters.get(message.method)(message.params))) held.set(message.method, send)
      else send()
    })
    ws.on('close', () => (sockets = sockets.filter((s) => s !== ws)))
  })
})
async function waitFor(check) {
  for (let i = 0; i < 100 && !await check(); i++) await new Promise((r) => setTimeout(r, 100))
  assert.ok(await check())
}
/** Hold `method`'s next reply; the returned function sends it once it arrived. */
function hold(method, matches) {
  if (matches) heldFilters.set(method, matches)
  held.set(method, null)
  return async () => {
    await waitFor(() => held.get(method))
    const send = held.get(method)
    held.delete(method)
    heldFilters.delete(method)
    send()
  }
}
/** Capture language, theme and window-size combinations, checking for overflow. */
async function formMatrix(app, page, shots, name, selector, matrix = [
  ['zh', 'light', 1180, 760], ['zh', 'dark', 760, 540],
  ['fr', 'light', 760, 540], ['ar', 'dark', 760, 540]
]) {
  const window = await app.browserWindow(page)
  for (const [locale, theme, width, height] of matrix) {
    await window.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
    await page.evaluate(async ({ locale, theme }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(theme) }, { locale, theme })
    await page.waitForSelector(`html[lang|="${locale}"]`)
    await page.waitForFunction((dark) => matchMedia('(prefers-color-scheme: dark)').matches === dark, theme === 'dark')
    // A refresh can replace a status notice while Playwright waits for it to stop moving.
    if (!selector.includes('popover')) await page.locator(selector).evaluate(el => el.scrollIntoView({ block: 'nearest', inline: 'nearest' }))
    if (name === 'channel-retry') await page.getByTestId('outgoing-retry').scrollIntoViewIfNeeded()
    if (name === 'channel-queued') await page.getByTestId('message-outgoing').last().scrollIntoViewIfNeeded()
    if (name === 'vault-tag-dialog') {
      await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h, [width, height])
      await page.locator(selector).getByRole('textbox').click({ trial: true })
      assert.ok(await page.getByTestId('vault-new-dialog').evaluate(dialog => {
        const bounds = dialog.getBoundingClientRect()
        return dialog.querySelector('header').getBoundingClientRect().top >= bounds.top &&
          dialog.querySelector('footer').getBoundingClientRect().bottom <= bounds.bottom
      }), 'focusing the tags keeps the dialog title and actions visible')
    }
    if (selector.includes('popover') || selector.includes('dialog') || selector.includes('generator') || name.startsWith('transfer-')) {
      await page.waitForFunction((selector) => {
        const r = document.querySelector(selector)?.getBoundingClientRect()
        return r && r.x >= 0 && r.y >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1
      }, selector)
    }
    assert.ok(await page.locator(selector).evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `${name} fits ${locale} ${width}`)
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} no window overflow`)
    await page.screenshot({ path: join(shots, `controls-${name}-${locale}-${theme}-${width}.png`), animations: 'disabled' })
  }
  await window.evaluate((window) => window.setContentSize(1180, 760))
  await page.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
  await page.waitForSelector('html[lang="en"]')
  await page.waitForFunction(() => !matchMedia('(prefers-color-scheme: dark)').matches)
}

async function accountSetupFlow(main) {
  // A device without a ready account sees only the welcome, whatever the route said.
  for (const [state, pending, shown] of [
    ['pairing_required', false, 'pair-request'],
    ['no_account', true, 'retry-account-setup'],
    ['locked', true, 'retry-account-setup'],
    ['root_required', true, 'retry-account-setup'],
    ['root_required', false, 'retry-account-setup']
  ]) {
    session = state
    setupPending = pending
    emit('session/changed')
    await main.getByTestId(shown).waitFor()
    await main.getByTestId('welcome').waitFor()
    assert.equal(await main.getByTestId('sidebar').count(), 0)
  }
  await main.keyboard.press(`${process.platform === 'darwin' ? 'Meta' : 'Control'}+k`)
  assert.equal(await main.locator('[data-testid="palette"]').count(), 0, 'the palette waits for an account')
  // A failed create has already bound the account. The same page switches
  // to finishing setup, and its retry reaches the same account/create API.
  session = 'no_account'
  setupPending = false
  emit('session/changed')
  await main.waitForSelector('[data-testid="create-account"]')
  // Before binding is confirmed, keep the saved setup actionable. A late
  // reply from this login must not attach itself to a subsequent session.
  const register = methods['account/create']
  methods['account/create'] = () => { throw { code: 'EXECUTION_UNKNOWN', message: 'Lost registration reply' } }
  await main.getByTestId('create-account').click()
  await main.getByTestId('setup-interrupted').waitFor()
  assert.equal(await main.getByTestId('retry-account-setup').count(), 0)
  const late = hold('account/create')
  await main.getByTestId('create-account').click()
  await main.getByTestId('account-setup-progress').waitFor()
  session = 'pairing_required'
  emit('session/changed')
  await main.getByTestId('pair-request').waitFor()
  await late()
  await main.getByTestId('pair-request').waitFor()
  assert.equal(await main.getByTestId('setup-interrupted').count(), 0)
  methods['account/create'] = register
  session = 'no_account'
  emit('session/changed')
  await main.getByTestId('create-account').waitFor()
  await main.getByTestId('join-account').getByRole('button').click()
  assert.equal(await main.getByTestId('bind-account').evaluate((el) => el.labels.length), 1)
  await formMatrix(app, main, shots, 'settings-account', '[data-testid="onboarding"]')
  const submissions = () => calls.filter((c) => c.method === 'account/create').length
  const before = submissions()
  const finish = hold('account/create')
  failAccountSetup = true
  await main.getByTestId('create-account').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('account-setup-progress').waitFor()
  assert.equal(await main.getByTestId('welcome-logout').isDisabled(), true)
  assert.equal(await main.getByTestId('open-account-invite').count(), 0)
  assert.equal(await main.getByTestId('retry-account-setup').count(), 0)
  await main.getByText('Still waiting for confirmation.', { exact: false }).waitFor({ timeout: 25_000 })
  await formMatrix(app, main, shots, 'account-setup-progress', '[data-testid="account-setup-progress"]')
  assert.equal(submissions(), before + 1)
  await finish()
  await main.waitForSelector('[data-testid="retry-account-setup"]')
  assert.ok((await main.textContent('[data-testid="account-setup"]')).includes('Your account has been created.'))
  assert.equal(await main.getByTestId('retry-account-setup').innerText(), 'Continue setup')
  assert.equal(await main.locator('[data-testid="create-account"]').count(), 0)
  assert.equal(await main.locator('button:has-text("Complete recovery")').count(), 0)
  assert.ok(await main.locator('[data-testid="retry-account-setup"]').evaluate((el) => {
    const r = el.getBoundingClientRect()
    return r.top >= 0 && r.bottom <= innerHeight
  }), 'the setup retry is visible without scrolling past account details')
  assert.equal(await main.getByTestId('setup-interrupted').count(), 0)
  assert.equal(await main.getByTestId('onboarding-error').count(), 0)
  assert.equal(await main.getByTestId('welcome').getByRole('alert').count(), 0)
  assert.equal(await main.getByTestId('open-account-invite').count(), 0)
  await formMatrix(app, main, shots, 'account-setup-retry', '[data-testid="account-setup"]')
  await main.screenshot({ path: join(shots, 'account-setup-retry.png') })
  await main.getByTestId('welcome-logout').focus()
  await main.keyboard.press('Tab')
  assert.equal(await main.getByTestId('retry-account-setup').evaluate(el => el === document.activeElement), true)
  await main.keyboard.press('Enter')
  await main.getByTestId('welcome-finish').waitFor()
  assert.equal(session, 'unlocked')
  assert.equal(submissions(), before + 2)
  // The account opens on the choices worth making at the start, then on the app.
  await formMatrix(app, main, shots, 'welcome-finish', '[data-testid="welcome-finish"]')
  await main.getByTestId('welcome-done').click()
  await main.getByTestId('welcome').waitFor({ state: 'detached' })
  await main.getByTestId('sidebar').waitFor()
}

async function choose(page, testid, value) {
  await page.click(`[data-testid="${testid}"]`)
  await page.click(`[data-testid="${testid}-menu"] [data-value="${value}"]`)
}
await new Promise((r) => server.listen(0, '127.0.0.1', r))
const port = server.address().port
const profile = await mkdtemp(join(tmpdir(), 'dmsg-desktop-smoke-'))
const shots = resolve('test-results')
/** Closes the main window's notices until none is left; a closed one fades out before it leaves. */
const dismissNotices = (page) =>
  page.waitForFunction(() => {
    const closes = document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]')
    closes.forEach((button) => button.click())
    return closes.length === 0
  })
await mkdir(shots, { recursive: true })
// The windows start in English and light, whatever the system's languages and appearance.
await writeFile(join(profile, 'locale'), 'en')
await writeFile(join(profile, 'appearance'), 'light')

// A slow first initialization ends in a transient error. The next attempt succeeds.
let releaseStartup
let statusUnavailable = process.env.DMSG_DESKTOP_SMOKE === 'startup-status'
let listUnavailable = true
if (statusUnavailable) {
  session = 'logged_out'
  methods['session/accounts'] = () => {
    if (listUnavailable) {
      listUnavailable = false
      throw { code: 'UNAVAILABLE', message: 'Account list is opening' }
    }
    return []
  }
  methods['daemon/status'] = () => {
    if (statusUnavailable) throw { code: 'UNAVAILABLE', message: 'The first session status is not ready' }
    return status()
  }
}
if (process.env.DMSG_DESKTOP_SMOKE === 'startup') {
  const initialize = methods['app/initialize']
  releaseStartup = hold('app/initialize')
  methods['app/initialize'] = () => {
    methods['app/initialize'] = initialize
    throw { code: 'UNAVAILABLE', message: 'Local service starting' }
  }
}

const app = await electron.launch({
  executablePath: electronPath,
  // The appearance comes from the profile through nativeTheme, not from emulation.
  colorScheme: null,
  args: [resolve('.')],
  env: {
    ...process.env,
    DMSG_DESKTOP_TEST: '1',
    DMSG_DESKTOP_USER_DATA: profile,
    DMSG_DESKTOP_DAEMON: `http://127.0.0.1:${port}`,
    DMSG_DESKTOP_TOKEN: token,
    DMSG_HOME: join(profile, 'home'),
    ...(process.env.DMSG_DESKTOP_SMOKE === 'navigation' ? { DMSG_DESKTOP_TEST_STATE: '1' } : {}),
    ...(process.env.DMSG_DESKTOP_SMOKE === 'shortcuts' ? { DMSG_DESKTOP_TEST_SHORTCUTS: '1' } : {}),
    ...(process.env.DMSG_DESKTOP_SMOKE === 'ux' ? { DMSG_DESKTOP_TEST_APPROVAL_CLOSE: '1' } : {})
  }
})
// An interrupted run must also close its isolated Electron process before
// the runner's output pipes disappear. Bound cleanup if a native dialog hangs.
let closing
function closeTest() {
  return closing ??= (async () => {
    const kill = setTimeout(() => app.process().kill('SIGKILL'), 5_000)
    try { await app.close() } finally { clearTimeout(kill); server.close() }
  })()
}
process.once('SIGINT', () => { void closeTest().finally(() => process.exit(130)) })
process.once('SIGTERM', () => { void closeTest().finally(() => process.exit(143)) })
// Dialogs, the clipboard and notifications are the main process's; the test
// answers the dialogs and watches the other two instead of the system's.
const picks = join(profile, 'picks')
await mkdir(picks, { recursive: true })
await writeFile(join(picks, 'action.cbor'), 'prepared action')
await writeFile(join(picks, 'bundle.json'), JSON.stringify({ format: 'dmsg-attestation/1' }))
await writeFile(join(picks, 'release.tar'), 'release bytes')
await writeFile(join(picks, 'export.csv'), 'name,url,username,password')
await mkdir(join(picks, 'develop'))
await writeFile(join(picks, 'develop', 'deploy.pem'), 'pem bytes')
await writeFile(join(picks, 'develop', 'notes.txt'), 'notes')
await app.evaluate(({ dialog, clipboard, Notification, shell }) => {
  Object.assign(globalThis, { __open: [], __save: [], __box: [], __clip: '', __notes: [], __opened: [] })
  // A message box answers its first button unless the test queued another.
  dialog.showMessageBox = async () => ({ response: globalThis.__box.shift() ?? 0 })
  shell.openExternal = async (url) => void globalThis.__opened.push(url)
  dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [globalThis.__open.shift()] })
  dialog.showSaveDialog = async () => ({ canceled: false, filePath: globalThis.__save.shift() })
  clipboard.writeText = async (text) => void (globalThis.__clip = text)
  // A secret is copied with markers that keep it out of clipboard histories.
  clipboard.write = async (items) => {
    globalThis.__clipTypes = items[0].types
    globalThis.__clip = await (await items[0].getType('text/plain')).text()
  }
  clipboard.readText = async () => globalThis.__clip
  clipboard.clear = () => void (globalThis.__clip = '')
  Notification.getHistory = async () => []
  Notification.remove = () => {}
  Notification.isSupported = () => true
  Notification.prototype.show = function () {
    globalThis.__notes.push(this.body)
    globalThis.__lastNotification = this
  }
})
const answer = (kind, path) => app.evaluate((_electron, [kind, path]) => globalThis[kind].push(path), [kind, path])
const latest = (method) => calls.filter((c) => c.method === method).at(-1)
/** Wait for an element's animations, such as a dialog fading in, to end before a screenshot; a cancelled one has ended too. */
const settled = (page, selector) =>
  page.locator(selector).evaluate((el) => Promise.all(el.getAnimations({ subtree: true }).map((a) => a.finished.catch(() => null))))
smoke: try {
  const main = await app.firstWindow()
  main.setDefaultTimeout(20000)
  // An uncaught error in a window fails the run, such as an effect that
  // writes what it reads and so runs until Svelte gives up on it.
  const pageErrors = []
  main.on('pageerror', (error) => pageErrors.push(error.message))
  if (process.env.DMSG_DESKTOP_SMOKE === 'startup-status') {
    const cover = main.getByTestId('daemon-disconnected')
    await main.getByTestId('daemon-connecting').waitFor()
    assert.equal(await main.evaluate(async () => (await window.dmsg.connection()).connected), true)
    await waitFor(() => latest('daemon/status'))
    assert.equal(await main.getByTestId('sidebar').count(), 0)
    // The socket stays connected. No daemon event or window activation will
    // announce that the next status read can succeed.
    statusUnavailable = false
    await main.getByTestId('welcome-login').waitFor({ timeout: 8_000 })
    assert.equal(await cover.count(), 0)
    assert.equal(listUnavailable, false)
    statusUnavailable = true
    emit('session/changed')
    await main.getByTestId('daemon-failed').waitFor()
    assert.equal(await main.getByTestId('welcome-login').count(), 0)
    statusUnavailable = false
    await main.getByTestId('daemon-retry').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('welcome-login').waitFor()
    assert.equal(calls.filter(c => c.method === 'app/initialize').length, 1)
    assert.deepEqual(pageErrors, [])
    console.log('Original cold-start window verified the session and recovered a later failed status read')
    break smoke
  }
  if (releaseStartup) {
    const cover = main.getByTestId('daemon-disconnected'), failed = main.getByTestId('daemon-failed')
    const starting = cover.getByRole('progressbar', { name: 'Starting up…' })
    await starting.waitFor()
    await main.emulateMedia({ reducedMotion: 'reduce' })
    assert.equal(await cover.locator('.progress-run').evaluate(el => getComputedStyle(el).animationName), 'none')
    await main.emulateMedia({ reducedMotion: 'no-preference' })
    assert.equal(await cover.locator('.progress-run').evaluate(el => getComputedStyle(el).animationName), 'progress-run')
    await main.evaluate(() => window.dmsg.setLocale('zh'))
    await cover.getByRole('progressbar', { name: '正在启动…' }).waitFor()
    const panel = await main.getByTestId('daemon-connecting').boundingBox()
    await main.screenshot({ path: join(shots, 'startup-zh.png'), scale: 'css',
      clip: { x: panel.x - 140, y: panel.y - 60, width: panel.width + 280, height: panel.height + 120 } })
    await Promise.all([
      formMatrix(app, main, shots, 'startup', '[data-testid="daemon-connecting"]'),
      new Promise(resolve => setTimeout(resolve, 10_100))
    ])
    await releaseStartup()
    await main.waitForFunction(async () => (await window.dmsg.connection()).error === 'Local service starting')
    assert.equal(await Promise.race([
      failed.waitFor().then(() => 'failed'),
      cover.waitFor({ state: 'detached' }).then(() => 'ready')
    ]), 'ready', 'a late first failure still has time to recover')
    await main.getByTestId('channel-list').waitFor()

    const opened = app.waitForEvent('window')
    await main.evaluate(id => window.dmsg.openApproval(id), request.id)
    const approval = await opened
    approval.on('pageerror', error => pageErrors.push(error.message))
    await approval.getByTestId('approval-origin').waitFor()
    const approvalWindow = await app.browserWindow(approval)
    await approvalWindow.evaluate(w => w.setContentSize(400, 560))
    unavailable = true
    for (const socket of sockets) socket.terminate()
    await cover.getByRole('progressbar', { name: 'Connecting to the local dMsg service…' }).waitFor()
    assert.equal(await main.getByTestId('channel-list').evaluate(el => !!el.closest('[inert]')), true)
    await approval.getByTestId('daemon-connecting').waitFor()
    assert.equal(await approval.getByTestId('approval-origin').evaluate(el => !!el.closest('[inert]')), true)
    assert.equal(await failed.count(), 0)
    // Start a slow retry after the 7-second poll and before the 10-second failure deadline.
    await new Promise(resolve => setTimeout(resolve, 8200))
    const releaseRetry = hold('app/initialize')
    unavailable = false
    await main.evaluate(() => { void window.dmsg.reconnect() })
    await waitFor(() => held.get('app/initialize'))
    await new Promise(resolve => setTimeout(resolve, 2300))
    assert.equal(await failed.count(), 0, 'an active retry still shows progress at the failure deadline')
    await releaseRetry()
    await cover.waitFor({ state: 'detached' })
    unavailable = true
    for (const socket of sockets) socket.terminate()
    await failed.waitFor()
    await formMatrix(app, main, shots, 'connection-failure', '[data-testid="daemon-failed"]')
    await approval.getByTestId('daemon-failed').waitFor()
    await approval.screenshot({ path: join(shots, 'approval-connection-failure-400.png'), scale: 'css' })
    await main.keyboard.press('Tab')
    assert.equal(await main.getByTestId('daemon-retry').evaluate(el => el === document.activeElement), true)
    await main.keyboard.press('Tab')
    assert.equal(await main.getByTestId('daemon-quit').evaluate(el => el === document.activeElement), true)
    await main.keyboard.press('Tab')
    await main.keyboard.press('Enter')
    await main.getByTestId('daemon-details').getByText(/503/).waitFor()
    await main.keyboard.press('Shift+Tab')
    await main.keyboard.press('Shift+Tab')
    unavailable = false
    await main.keyboard.press('Enter')
    await cover.waitFor({ state: 'detached' })
    await approval.getByTestId('daemon-disconnected').waitFor({ state: 'detached' })
    await main.getByTestId('channel-list').waitFor()
    assert.deepEqual(pageErrors, [])
    console.log('Startup, automatic reconnect, persistent failure, keyboard retry and locale/theme screenshots passed')
    break smoke
  }
  await main.getByTestId('channel-list').waitFor()
  if (process.env.DMSG_DESKTOP_SMOKE === 'wallet-navigation') {
    const mod = process.platform === 'darwin' ? 'Meta' : 'Control'
    const sidebar = main.getByTestId('sidebar-wallet')
    const options = main.getByTestId('grant-options')
    const read = options.getByText('wallet.read', { exact: true })
    const ids = methods['agent/ids']
    methods['agent/ids'] = () => ({ ...ids(), vocabulary: ['account.read', 'wallet.read', 'wallet.propose:<wallet>'] })

    // The fixture starts with historical deposits but no wallet.
    await sidebar.waitFor()
    await main.evaluate(() => { location.hash = '/agents/capabilities' })
    await options.waitFor()
    assert.equal(await read.count(), 0, 'a deposit does not enable wallet grants')
    const depositsRead = methods['wallet/deposits']
    methods['wallet/deposits'] = () => { throw { code: 'UNAVAILABLE', message: 'Ledger offline' } }
    const start = calls.length
    emit('wallet/changed')
    await waitFor(() => calls.slice(start).some(c => c.method === 'wallet/deposits'))
    methods['wallet/deposits'] = depositsRead
    assert.equal(await sidebar.count(), 1, 'a ledger outage does not clear a known deposit')
    deposits.length = 0
    emit('wallet/changed')
    await sidebar.waitFor({ state: 'detached' })

    const grant = { id: 'last', grantee: claude, capabilities: ['wallet.read'] }
    grants.push(grant)
    emit('agent/changed')
    await read.waitFor()
    await read.click()
    grant.revoked_at = Date.now()
    grants.push({ ...grant, id: 'expired', revoked_at: null, expires_at: Date.now() - 1000 })
    emit('agent/changed')
    await main.getByTestId('grant-revoked').waitFor()
    assert.equal(await read.count(), 0, 'inactive grants stay in history only')
    assert.equal(await main.getByTestId('grant-chosen').innerText(), '')
    await main.keyboard.press(mod + '+9')
    assert.equal(await options.count(), 1)
    await main.keyboard.press(mod + '+k')
    const palette = main.getByTestId('palette')
    await palette.waitFor()
    const wallet = palette.getByText('Multisig wallets', { exact: true })
    assert.equal(await wallet.count(), 0)
    await main.getByTestId('palette-input').fill('>multisig')
    await wallet.waitFor()
    await main.keyboard.press('Enter')
    await main.getByTestId('wallet-view').waitFor()

    wallets.state.enabled = true
    emit('cache/changed', { kind: 'wallets' })
    await sidebar.waitFor()
    await main.getByTestId('wallet-identity').waitFor()
    await main.evaluate(() => { location.hash = '/agents/capabilities' })
    await read.waitFor()
    await formMatrix(app, main, shots, 'wallet-options', '[data-testid="grant-options"]')
    await sidebar.press('Enter')
    await main.getByTestId('wallet-identity').waitFor()
    const before = calls.length
    const finishDeposits = hold('wallet/deposits')
    methods['daemon/status'] = () => ({ ...status(), account: peer })
    wallets.state.enabled = false
    emit('session/changed')
    await main.getByTestId('channel-list').waitFor()
    await sidebar.waitFor({ state: 'detached' })
    await waitFor(() => held.get('wallet/deposits'))
    assert.ok(!calls.slice(before).some(c => c.method === 'wallet/show'), 'the new account never opens the previous wallet')
    assert.ok(await main.getByTestId('nav-back').isDisabled(), 'Back cannot reopen a wallet from another account')

    // Switching back must not wait for the other account's ledger.
    methods['daemon/status'] = status
    wallets.state.enabled = true
    emit('session/changed')
    await sidebar.waitFor()
    await finishDeposits()
    assert.deepEqual(pageErrors, [])
    console.log('Wallet navigation, grant visibility, account switching and keyboard search passed')
    break smoke
  }
  const checkEmailContacts = () => emailContactsFlow({ app, main, methods, calls, hold, waitFor, shots, formMatrix, answer, picks, emit, setSession: value => { session = value } })
  if (process.env.DMSG_DESKTOP_SMOKE === 'offline-drafts') {
    const id = name => main.getByTestId(name)
    const go = route => main.evaluate(route => { location.hash = route }, route)
    const check = p => assert.equal(p.session, status().session)
    // The channel list is already mounted. Announce a new session after installing the fixtures.
    let editor = null, vault = null, composer = null
    let sentOnline = 0, eligibilityChecks = 0, cleanupFailed = false, syncs = 0
    let submitted = 0
    const deliveries = []
    let flags = { send: false, replay: true, evict: false }
    let clearable = 4096
    let jobs = [
      { id: 'mark:in:1', email_id: 'ad'.repeat(32), kind: 'mark', subject: 'Move · 本机归档', state: 'conflict', attention: true, folder: 'archive', remote_folder: 'trash', error: 'VERSION_CONFLICT' },
      { id: 'ab'.repeat(32), kind: 'mail', subject: 'No answer yet · 等待结果', state: 'outcome_unknown', attention: true, error: 'EXECUTION_UNKNOWN', can_pause: true, can_dismiss: true, can_settle: true },
      { id: 'ac'.repeat(32), kind: 'channel', channel: channel.id, subject: 'Team', state: 'unsent', attention: true, error: 'DEVICE_NOT_APPROVED' },
      { id: 'ef'.repeat(32), kind: 'mail', subject: 'Review delivery', state: 'action_required', attention: true, error: 'EMAIL_RECIPIENT_HANDLE_CHANGED', can_resume: true, can_edit: true, can_pause: true }
    ]
    Object.assign(methods, {
      'cache/status': () => ({ automation: flags, domains: [{ kind: 'email-bodies', sealed_bytes: 8192 + clearable, clearable_bytes: clearable }] }),
      'cache/clear': () => { clearable = 0 },
      'email/automation': p => { check(p); flags = { ...flags, [p.feature]: p.enabled }; return flags },
      'email/job_action': p => {
        check(p)
        const job = jobs.find(j => j.id === p.id)
        assert.ok(job)
        if (p.action === 'keep_remote' || p.action === 'dismiss') jobs = jobs.filter(j => j !== job)
        else job.state = p.action === 'pause' ? 'paused' : 'retry_wait'
      },
      'channel/deliver': p => { check(p); deliveries.push(p.message_id) },
      'channel/composers': p => { check(p); return composer ? [{ channel: composer.id }] : [] },
      'channel/composer_get': p => { check(p); assert.equal(p.id, composer.id); return composer.draft },
      'channel/composer_save': p => { check(p); composer = p; return 'saved' },
      'channel/composer_queue': p => {
        check(p)
        assert.deepEqual(p.stamp, composer.stamp)
        assert.deepEqual(p.draft, composer.draft)
        composer = null
        submitted++
        return ['aa'.repeat(32), 'bb'.repeat(32)]
      },
      'email/editor_checkpoint_get': p => { check(p); return editor },
      'email/editor_checkpoint_save': p => {
        check(p)
        if (sentOnline && !cleanupFailed && !JSON.parse(p.state).active) {
          cleanupFailed = true
          throw { code: 'VERSION_CONFLICT', message: 'fixture' }
        }
        editor = [p.revision, p.state]
        return 'saved'
      },
      'email/job_draft': p => {
        check(p)
        assert.equal(p.id, jobs[0].id)
        return { to: peer, subject: 'Review delivery', text: 'Return this text', body_format: 'plain', attachments: [] }
      },
      'email/return_draft': p => {
        check(p)
        assert.equal(p.revision, 0)
        editor = [1, JSON.stringify({ version: 1, active: p.draft.active, drafts: { [p.draft.key]: p.draft.value } })]
        jobs = []
      },
      'email/counts': () => ({ automation: flags, inbox: 0, inbox_unread: 0, sent: 0, screener: 0, archive: 0, trash: 0 }),
      'email/plan_send': () => ({ delivery_plan_id: 'test', requires_plaintext_confirmation: false }),
      'email/sync': () => { syncs++; return {} },
      'email/can_queue': p => { check(p); eligibilityChecks++; return false },
      'email/send': p => { assert.equal(p.input.text, 'Return this text'); sentOnline++; return {} },
      'pending/list': p => { check(p); return jobs },
      'vault/draft_list': p => { check(p); return vault ? [{ id: vault.id, item_id: vault.item_id, active: vault.active, revision: vault.revision }] : [] },
      'vault/draft_get': p => { check(p); assert.equal(p.id, vault.id); return vault },
      'vault/draft_save': p => { check(p); vault = p.draft; return 'saved' },
      'vault/draft_discard': p => { check(p); assert.equal(p.id, vault.id); vault = null },
    })
    await go('/settings/files')
    await id('mail-auto-evict').waitFor()
    assert.equal(await id('mail-auto-send').count(), 0, 'sending is a mail setting')
    await formMatrix(app, main, shots, 'mail-cache', '[data-testid="mail-auto-evict"]')
    await id('mail-auto-evict').click()
    await waitFor(() => flags.evict)
    await id('cache-clear').click()
    await waitFor(async () => await id('cache-clear').isDisabled() && clearable === 0)
    await go('/settings/email')
    await id('mail-auto-send').waitFor()
    await formMatrix(app, main, shots, 'mail-automation', '[data-testid="mail-automation"]')
    await id('mail-auto-send').press('Space')
    await waitFor(() => flags.send)
    assert.deepEqual(flags, { send: true, replay: true, evict: true })
    await id('mail-auto-replay').click()
    await waitFor(() => !flags.replay)
    await go('/reminders')
    await id('pending-work').waitFor()
    assert.equal(await id('pending-channel').count(), 1)
    await formMatrix(app, main, shots, 'pending-work', '[data-testid="pending-work"]')
    await go('/inbox')
    await id('mail-keep-remote').waitFor()
    await formMatrix(app, main, shots, 'mail-queue', '[data-testid="mail-queue"]')
    assert.equal(await id('pending-channel').count(), 0, 'Mail lists its own work only')
    await id('mail-keep-remote').click()
    await id('mail-keep-remote').waitFor({ state: 'hidden' })
    await id('mail-dismiss').click()
    await id('mail-dismiss-confirm').getByRole('button').last().click()
    await id('mail-dismiss').waitFor({ state: 'hidden' })
    jobs = jobs.filter(j => j.kind === 'mail')
    await id('mail-pause').click()
    await id('mail-show-paused').click()
    await id('mail-resume').click()
    await waitFor(() => jobs[0].state === 'retry_wait')
    await id('mail-edit').click()
    await id('email-compose-body').waitFor()
    assert.equal(await id('email-compose-body').inputValue(), 'Return this text')
    assert.equal(await id('email-compose-to').inputValue(), peer)
    await id('email-compose-send').click()
    await waitFor(() => cleanupFailed)
    await id('email-compose-send').waitFor({ state: 'hidden' })
    assert.equal(sentOnline, 1)
    assert.equal(eligibilityChecks, 1)
    assert.equal(syncs, 0, 'mount and explicit job actions must respect automatic sync off')
    assert.equal(JSON.parse(editor[1]).drafts['email.to.' + peer].input.uncertain, true)
    await id('email-compose-btn').click()
    await id('email-compose-body').fill('Encrypted draft · 离线草稿')
    await waitFor(() => editor?.[1].includes('离线草稿'))
    await go('/vault')
    await id('vault-new').click()
    await id('vault-title').fill('Local item')
    await waitFor(() => vault?.form.includes('Local item'))
    await go('/channels')
    await id('channel-item').first().click()
    await id('channel-text').fill('Keep one stable intent')
    await waitFor(() => composer?.draft.text === 'Keep one stable intent')
    await main.keyboard.press('Enter')
    await waitFor(() => submitted === 1 && deliveries.length === 2)
    assert.deepEqual(deliveries, ['aa'.repeat(32), 'bb'.repeat(32)])
    await go('/vault')
    await id('vault-title').waitFor()
    assert.equal(await id('vault-title').inputValue(), 'Local item')
    await main.screenshot({ path: join(shots, 'offline-draft-vault.png'), animations: 'disabled' })
    await go('/inbox')
    await id('email-compose-body').waitFor()
    assert.equal(await id('email-compose-body').inputValue(), 'Encrypted draft · 离线草稿')
    await main.screenshot({ path: join(shots, 'offline-draft-email.png'), animations: 'disabled' })
    assert.equal(submitted, 1)
    assert.deepEqual(pageErrors, [])
    console.log('Desktop encrypted editor protocol and queue submission passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'email-contacts') {
    await checkEmailContacts()
    assert.deepEqual(pageErrors, [])
    console.log('Desktop email and contacts checks passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'account-setup') {
    await accountSetupFlow(main)
    assert.deepEqual(pageErrors, [])
    console.log('account setup smoke passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'vault-backup') {
    const { vaultBackupFlow } = await import('./vault-backup-smoke.mjs')
    await vaultBackupFlow({ app, main, methods, requests, request, account, emit, formMatrix, shots, answer, picks, latest })
    assert.deepEqual(pageErrors, [])
    console.log('vault backup export and import smoke passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'windows') {
    const native = await windowLifecycle(app, main, shots, { checkControls: true })
    assert.deepEqual(pageErrors, [])
    console.log(native ? 'Window lifecycle passed, including native fullscreen' : 'Windowed hide and reopen passed')
    break smoke
  }
  const checkTransitions = () => stateTransitionsFlow({ app, main, shots, formMatrix, methods, hold, waitFor, emit, channel, peer, file: libraryFile })
  const checkConfirmations = () => confirmationFlow({ app, main, methods, hold, waitFor, formMatrix, shots })
  if (process.env.DMSG_DESKTOP_SMOKE === 'confirmations') {
    await checkConfirmations()
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  const checkNavigation = () => navigationRegressions({ app, main, shots, profile, formMatrix, methods, emit, hold, waitFor, channel, peer, wallets, file: libraryFile })
  if (process.env.DMSG_DESKTOP_SMOKE === 'navigation') {
    await checkNavigation()
    assert.deepEqual(pageErrors, [])
    for (const enabled of [false, true]) {
      await main.evaluate(lock_on_screen_lock => window.dmsg.setDesktopSettings({ lock_on_screen_lock }), enabled)
      assert.equal(JSON.parse(readFileSync(join(profile, 'desktop.json'), 'utf8')).lockOnScreenLock, enabled)
    }
    const savedRoute = async () => JSON.parse(await readFile(join(profile, 'desktop.json'), 'utf8')).route
    await main.evaluate(() => { location.hash = '/reminders' })
    await main.getByTestId('reminders-page').waitFor()
    await main.evaluate(() => { location.hash = '/plan?tab=payments' })
    await main.getByTestId('plan-orders').waitFor()
    await waitFor(async () => await savedRoute() === '/plan')
    await main.evaluate(() => { location.hash = '/reminders' })
    await main.getByTestId('reminders-page').waitFor()
    await waitFor(async () => await savedRoute() === '/reminders')
    // Open a fresh document on Payments, as when the main window starts from an approval.
    await (await app.browserWindow(main)).evaluate(window => {
      const url = new URL(window.webContents.getURL())
      url.search = '?fresh'
      url.hash = '/plan?tab=payments'
      return window.loadURL(url.href)
    })
    await main.getByTestId('plan-orders').waitFor()
    await closeTest()
    assert.equal(await savedRoute(), '/plan', 'quitting keeps the last view without its query')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'state-transitions') {
    await checkTransitions()
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'feedback') {
    await feedbackFlow({ app, main, shots, methods, calls, account, hold, waitFor })
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'letters') {
    await lettersFlow({ main, shots, methods, calls, peer, hold })
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'passkey') {
    await passkeyFlow({ app, main, shots, methods, emit, calls, waitFor, setState: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'unlock-recovery') {
    const unlock = methods['session/unlock']
    let failure = 'UNAVAILABLE'
    methods['session/unlock'] = () => { throw { code: failure, message: 'fixture' } }
    fastUnlock = true
    fastPresence = 'biometrics'
    session = 'locked'
    emit('session/changed')
    await main.evaluate(() => location.hash = '/vault')
    const step = main.getByTestId('locked-step')
    const recovery = main.getByTestId('unlock-recovery')
    await step.click()
    await main.getByText('This service is temporarily unavailable. Please try again later.').waitFor()
    assert.equal(await recovery.count(), 0)
    await dismissNotices(main)
    failure = 'KEYCHAIN_UNAVAILABLE'
    await step.click()
    await recovery.waitFor()
    await formMatrix(app, main, shots, 'unlock-recovery', '[data-testid="unlock-recovery"]')
    const opened = app.waitForEvent('window')
    await main.evaluate(id => window.dmsg.openApproval(id), request.id)
    const approval = await opened
    await approval.getByTestId('unlock-recovery').waitFor()
    const approvalWindow = await app.browserWindow(approval)
    await approvalWindow.evaluate(win => win.setContentSize(400, 560))
    await main.evaluate(async () => { await window.dmsg.setLocale('ar'); await window.dmsg.setAppearance('dark') })
    await approval.waitForSelector('html[dir="rtl"]')
    await approval.getByTestId('restart-local-service').focus()
    await approval.screenshot({ path: join(shots, 'unlock-recovery-approval-ar-dark.png'), animations: 'disabled' })
    await approval.close()
    await main.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
    assert.ok(!calls.some(c => c.method === 'daemon/stop'), 'a failed unlock never restarts automatically')
    let busy = true
    methods['daemon/stop'] = p => {
      assert.deepEqual(p, { if_idle: true, locked_session: status().session })
      return { stopped: !busy }
    }
    const restart = main.getByTestId('restart-local-service')
    await restart.focus()
    await main.keyboard.press('Enter')
    await recovery.getByRole('alert').getByText(/finishing another task/).waitFor()
    busy = false
    const release = hold('daemon/stop')
    await restart.click()
    await waitFor(() => typeof held.get('daemon/stop') === 'function')
    assert.ok(await restart.isDisabled())
    release()
    methods['session/unlock'] = unlock
    sessionEpoch++
    for (const socket of sockets) socket.close()
    await recovery.waitFor({ state: 'detached' })
    await step.click()
    await step.waitFor({ state: 'detached' })
    assert.equal(session, 'unlocked')

    const other = '0123456789abcdefghjg'
    const accounts = methods['session/accounts']
    methods['session/accounts'] = () => [...accounts(), { account: other, bound: true, fast_unlock: true }]
    let selected = account
    let switchEvent = false
    methods['session/unlock'] = params => {
      assert.deepEqual(params, { fast: true, account: other })
      selected = other
      session = 'locked'
      sessionEpoch++
      switchEvent = true
      throw { code: 'KEYCHAIN_UNAVAILABLE', message: 'fixture' }
    }
    methods['daemon/status'] = () => {
      if (switchEvent) {
        switchEvent = false
        emit('session/changed')
      }
      return { ...status(), account: selected }
    }
    await main.getByTestId('account-switcher').click()
    await main.getByTestId('account-menu').locator(`[data-value="${other}"]`).click()
    await recovery.waitFor()

    methods['daemon/status'] = () => ({ ...status(), account_kind: 'local', local_unlock_method: 'hardware' })
    methods['session/local_unlock'] = () => { throw { code: 'KEYCHAIN_UNAVAILABLE', message: 'fixture' } }
    session = 'locked'
    sessionEpoch++
    emit('session/changed')
    await main.getByTestId('local-unlock').click()
    await main.getByTestId('local-submit').click()
    await main.getByTestId('local-account-dialog').waitFor({ state: 'hidden' })
    await recovery.waitFor()
    await restart.focus()
    assert.equal(await restart.getAttribute('aria-describedby'), await recovery.locator('p').first().getAttribute('id'))
    assert.equal(calls.filter(c => c.method === 'daemon/stop').length, 2)
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'unfunded-order') {
    const created = Date.now() - 2 * DAY
    const id = '88'.repeat(32)
    checkouts.push({
      id, sku: 'max', stage: 'accepted', created_at_ms: created,
      starts_at_ms: created, expires_at_ms: created + 365 * DAY,
      terms: { method: 'Cash', asset: 'ckUSDC', amount: '200000000', decimals: 6,
        funding_deadline_ms: created + 30 * 60_000, activation_deadline_ms: created + DAY }
    })
    orderViews[id] = {
      id, method: 'Cash', status: 'RefundCommitted', receipt: false,
      service_reserve: '0', starts_at_ms: created, expires_at_ms: created + 365 * DAY
    }
    await main.evaluate(() => location.hash = '/plan')
    await main.getByTestId('plan-tab-payments').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('order-state').getByText('Ended', { exact: true }).waitFor()
    assert.equal(await main.getByTestId('order').locator('button').count(), 0)
    assert.equal(await main.getByTestId('order-amount').innerText(), '200 ckUSDC')
    const reads = calls.filter(c => c.method === 'plan/order').length
    await main.getByTestId('orders-refresh').focus()
    await main.keyboard.press('Enter')
    await waitFor(() => calls.filter(c => c.method === 'plan/order').length > reads)
    assert.equal(await main.getByTestId('order-state').innerText(), 'Ended')
    await formMatrix(app, main, shots, 'unfunded-order', '[data-testid="plan-orders"]')
    assert.deepEqual(pageErrors, [])
    console.log('Unfunded order passed: terminal state without refund promise, keyboard refresh, zh/fr/ar, light/dark, narrow-window screenshots')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'attachment-limits') {
    const limit = 100 * 1024 * 1024
    const allowed = [
      libraryFile('91'.repeat(32), '100-MiB-boundary.bin', limit),
      libraryFile('92'.repeat(32), '已备份 · Rapport de collaboration avec un nom de fichier très long.pdf', 2048, 'backed_up'),
      libraryFile('93'.repeat(32), 'empty-local-file.bin', 0, 'failed')
    ]
    library.splice(0, library.length,
      libraryFile('94'.repeat(32), 'one-byte-over.bin', limit + 1),
      libraryFile('95'.repeat(32), 'max-local-backup.bin', limit * 10),
      libraryFile('96'.repeat(32), 'max-backed-up.bin', limit * 10, 'backed_up'),
      libraryFile('97'.repeat(32), 'cloud-only.bin', 1, 'cloud_only'),
      ...allowed)
    await main.getByTestId('channel-list').getByText('Smoke channel', { exact: true }).click()
    const attachment = main.getByTestId('channel-attachment')
    await attachment.focus()
    await main.keyboard.press('Enter')
    const menu = main.getByTestId('channel-attachment-menu')
    const editions = allowed.map(file => `${file.id}@${file.current}`)
    await menu.locator(`[data-value="${editions[0]}"]`).waitFor()
    assert.deepEqual(await menu.locator('[data-value]').evaluateAll((items) => items.map((item) => item.dataset.value)), editions)
    await main.keyboard.press('Escape')
    assert.ok(await attachment.evaluate((element) => element === document.activeElement))
    await attachment.click()
    await main.getByTestId('channel-browse').click()
    const results = main.getByTestId('library-results')
    await results.getByText(allowed[0].name, { exact: true }).waitFor()
    assert.deepEqual(await results.locator('li .truncate').allTextContents(), allowed.map((file) => file.name))
    await formMatrix(app, main, shots, 'attachment-limits-dialog', '[data-testid="library-picker"]')
    assert.ok(await results.locator('li').evaluateAll((rows) => rows.every((row) => {
      const name = row.querySelector('.truncate').getBoundingClientRect()
      const size = row.lastElementChild.getBoundingClientRect()
      return getComputedStyle(row).direction === 'rtl' ? name.left >= size.right : name.right <= size.left
    })), 'long file names leave the size column readable')
    await results.getByRole('checkbox').first().focus()
    await main.keyboard.press('Space')
    await main.getByTestId('library-pick').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('channel-attached').getByText(allowed[0].name, { exact: true }).waitFor()
    assert.deepEqual(pageErrors, [])
    console.log('Attachment limits passed: recent files, library picker, 100 MiB boundary, cloud-only exclusion, keyboard and locale/theme/width matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'stripe') {
    membership = 'cash'
    termEnds = Date.now() + 7 * DAY
    const link = 'https://checkout.stripe.com/c/pay/cs_test'
    const originalPlan = methods['plan/status']
    methods['plan/status'] = () => {
      const plan = originalPlan()
      for (const offer of plan.offers) {
        offer.methods.unshift('Stripe')
        offer.stripe_mode = offer.action === 'renew' ? 'scheduled' : 'immediate'
      }
      return plan
    }
    methods['plan/stripe_status'] = () => ({
      enabled: true, has_customer: true, annual_plans: ['Plus', 'Pro'],
      subscription: { status: 'canceled', plan: 'Plus', expires_at_ms: termEnds }
    })
    methods['plan/stripe_checkout'] = () => ({ url: link, session_id: 'cs_test', expires_at_ms: Date.now() + 60_000 })
    methods['plan/stripe_sync'] = () => ({ synced: true, updated_commerce: false })
    await main.evaluate(() => location.hash = '/plan')
    await main.getByTestId('plan-stripe-portal').waitFor()
    const press = async id => {
      await main.getByTestId(id).focus()
      await main.keyboard.press('Enter')
    }
    await press('plan-plus-renew')
    await main.getByTestId('checkout-stripe-scheduled').waitFor()
    await formMatrix(app, main, shots, 'stripe-scheduled', '[data-testid="checkout"]')
    await main.keyboard.press('Escape')
    await main.getByTestId('checkout').waitFor({state: 'hidden'})
    let assetReads = 0
    methods['plan/assets'] = () => { assetReads++; return [] }
    await press('plan-max-upgrade')
    await main.getByTestId('checkout-assets-error').waitFor()
    assert.equal(await main.getByTestId('checkout-stripe').count(), 0)
    await main.keyboard.press('Escape')
    await main.getByTestId('checkout').waitFor({state: 'hidden'})
    assert.equal(assetReads, 1)
    await press('plan-pro-upgrade')
    await main.getByTestId('checkout-stripe-immediate-switch').waitFor()
    assert.equal(await main.getByTestId('checkout-pay').isDisabled(), true)
    await formMatrix(app, main, shots, 'stripe-switch', '[data-testid="checkout"]')
    await main.getByTestId('checkout-stripe-confirm-switch').focus()
    await main.keyboard.press('Space')
    await press('checkout-pay')
    await main.getByTestId('checkout-stripe-waiting').waitFor()
    assert.equal(latest('plan/stripe_checkout').params.mode, 'immediate')
    assert.equal(await app.evaluate(() => globalThis.__opened.at(-1)), link)
    await app.evaluate(({ app }) => app.emit('open-url', { preventDefault() {} }, 'dmsg://billing/success'))
    await main.getByTestId('plan-billing-return').waitFor()
    await waitFor(() => latest('plan/stripe_sync'))
    assert.doesNotMatch(await main.getByTestId('plan-billing-return').innerText(), /payment received/i)
    await press('plan-tab-payments')
    const billing = main.getByTestId('plan-stripe-payments')
    await billing.waitFor()
    assert.doesNotMatch(await billing.innerText(), /renews automatically/i)
    await formMatrix(app, main, shots, 'stripe-payments', '[data-testid="plan-stripe-payments"]')
    assert.deepEqual(pageErrors, [])
    console.log('Stripe checkout, keyboard confirmation, billing return and payment history passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'membership-status') {
    membership = 'appstore'
    let membershipNotice = null
    const originalPlan = methods['plan/status']
    const originalUsage = methods['attest/usage']
    const originalCloud = methods['files/cloud_usage']
    const now = Date.now()
    let state = 'pending'
    let usageFailure = 'MEMBERSHIP_STALE'
    let cloudFailure = null
    methods['plan/status'] = () => {
      const plan = originalPlan()
      plan.current.store_environment = 'Sandbox'
      plan.current.starts_at_ms = plan.current.term_starts_at_ms = now - 60_000
      plan.current.ends_at_ms = plan.current.expires_at_ms = now + DAY
      plan.service_terminated_at_ms = now - 60_000
      plan.storage_available = false
      plan.offers = ['Plus', 'Pro', 'Max'].map(plan => ({ plan, action: 'subscribe', sku: plan.toLowerCase(), starts_at_ms: now, ends_at_ms: now + 365 * DAY, methods: ['Cash', 'Panda'] }))
      if (state === 'pending') return { ...plan, plan: 'Free', source: 'Unverifiable', eligibility: 'Unverifiable', limits: LIMITS.Free, lease_until_ms: now }
      if (state === 'expired') return { ...plan, plan: 'Free', source: 'Expired', current: null, limits: LIMITS.Free, lease_until_ms: now + DAY }
      return { ...plan, lease_until_ms: now + DAY }
    }
    methods['attest/usage'] = () => {
      if (usageFailure) throw { code: usageFailure, message: 'Usage unavailable' }
      return originalUsage()
    }
    methods['files/cloud_usage'] = () => {
      if (cloudFailure) throw { code: cloudFailure, message: 'Usage unavailable' }
      return { ...originalCloud(), notice: membershipNotice }
    }
    await main.evaluate(() => location.hash = '/plan')
    await main.getByTestId('plan-status-pending').waitFor()
    assert.equal(await main.getByTestId('plan-source').innerText(), 'Status needs updating')
    assert.equal(await main.getByTestId('plan-name').innerText(), '—')
    assert.equal(await main.getByTestId('plan-ends').count(), 0)
    assert.equal(await main.getByTestId('plan-ended').count(), 0)
    assert.equal(await main.getByTestId('plan-usage-error').count(), 0)
    assert.equal(await main.getByTestId('plan-benefits').count(), 0)
    assert.equal(await main.getByTestId('plan-plus').getByText('Current', { exact: true }).count(), 0)
    assert.match(await main.getByTestId('plan-sandbox').innerText(), /TestFlight/)
    assert.match(await main.getByTestId('plan-status-pending').innerText(), /restore purchases/)
    assert.equal(await main.getByTestId('membership').getByRole('alert').count(), 0)
    await formMatrix(app, main, shots, 'membership-pending', '[data-testid="plan-hero"]')

    // Both usage readers can report the same underlying state; show it once.
    cloudFailure = 'MEMBERSHIP_STALE'
    await main.getByTestId('plan-refresh').click()
    await waitFor(async () => await main.getByTestId('plan-refresh').isEnabled())
    assert.equal(await main.getByTestId('plan-status-pending').count(), 1)
    assert.equal(await main.getByTestId('membership').getByText('MEMBERSHIP_STALE', { exact: false }).count(), 0)
    assert.equal(await main.getByTestId('membership').getByRole('alert').count(), 0)

    // Retry updates the entitlement before its usage. Keyboard activation
    // retains the pending button until the new usage has settled.
    state = 'active'
    usageFailure = cloudFailure = null
    const finishPlan = hold('plan/status', p => p.refresh === true)
    const usageReads = calls.filter(c => c.method === 'attest/usage').length
    await main.getByTestId('plan-refresh').focus()
    await main.keyboard.press('Enter')
    await waitFor(() => held.get('plan/status'))
    assert.equal(await main.getByTestId('plan-refresh').isDisabled(), true)
    assert.equal(calls.filter(c => c.method === 'attest/usage').length, usageReads)
    await finishPlan()
    await main.getByTestId('plan-status-pending').waitFor({ state: 'detached' })
    assert.equal(await main.getByTestId('plan-name').innerText(), 'Plus')
    assert.equal(await main.getByTestId('plan-ends').count(), 1)
    assert.equal(await main.getByTestId('plan-ended').count(), 0, 'a previous term ending does not end the active service')
    assert.equal(await main.getByTestId('plan-plus').getByText('Current', { exact: true }).count(), 1)

    state = 'expired'
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('plan-ended').waitFor()
    assert.equal(await main.getByTestId('plan-ended').getAttribute('role'), 'status')
    assert.equal(await main.getByTestId('plan-name').innerText(), 'Free')
    assert.equal(await main.getByTestId('plan-plus').getByText('Current', { exact: true }).count(), 0)
    assert.doesNotMatch(await main.getByTestId('plan-ended').innerText(), /export/i)
    await formMatrix(app, main, shots, 'membership-expired', '[data-testid="plan-hero"]')

    usageFailure = 'MEMBERSHIP_STALE'
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('plan-status-pending').waitFor()
    assert.equal(await main.getByTestId('plan-name').innerText(), 'Free', 'a stale usage ledger does not erase a confirmed Free plan')
    assert.equal(await main.getByTestId('plan-usage-error').count(), 0)
    assert.equal(await main.getByTestId('membership').getByRole('alert').count(), 0)

    // Real failures and actual over-limit notices retain their own guidance.
    usageFailure = 'INTEGRITY_FAILED'
    membershipNotice = { id: 'expired-over-limit', minimum_export_until: now + 30 * DAY, acknowledged_at: null }
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('plan-usage-error').waitFor()
    assert.equal(await main.getByTestId('plan-usage-error').getAttribute('role'), 'alert')
    await main.getByTestId('plan-notice').waitFor()
    assert.match(await main.getByTestId('plan-notice').innerText(), /Export stays available/)

    // Leaving during refresh cannot put its late usage into another view.
    usageFailure = null
    const finishUsage = hold('attest/usage')
    await main.getByTestId('plan-refresh').click()
    await waitFor(() => held.get('attest/usage'))
    await main.getByTestId('plan-tab-payments').click()
    await main.getByTestId('membership').waitFor({ state: 'detached' })
    await finishUsage()
    assert.equal(await main.getByTestId('usage-signatures').count(), 0)
    assert.deepEqual(pageErrors, [])
    console.log('Membership status passed: stale Apple rights, deduplication, ordered refresh, recovery, expiry, over-limit and integrity failures, late replies, keyboard and locale/theme/window matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'membership-auth') {
    const usage = methods['attest/usage']
    let usageFailure = null
    methods['attest/usage'] = () => {
      if (noLogin) throw { code: 'AUTH_REQUIRED', message: 'Log in' }
      if (usageFailure) throw { code: usageFailure, message: 'Usage unavailable' }
      return usage()
    }
    // Hardware unlock can open local content with no online login.
    noLogin = true
    fastUnlock = true
    session = 'locked'
    emit('session/changed')
    await main.evaluate(() => location.hash = '/plan')
    await main.getByTestId('plan-locked').waitFor()
    await main.getByTestId('plan-locked').getByTestId('locked-step').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('plan-usage-login').waitFor()
    assert.equal(latest('session/unlock').params.fast, true)
    assert.equal(calls.filter(c => c.method === 'session/login').length, 0, 'membership never opens login automatically')
    assert.equal(await main.getByTestId('plan-name').innerText(), 'Free')
    assert.match(await main.getByTestId('usage-channels').innerText(), /2\s*\/\s*3/)
    assert.equal(await main.getByTestId('plan-usage-error').count(), 0)
    assert.equal(await main.getByText('AUTH_REQUIRED', { exact: false }).count(), 0)
    await formMatrix(app, main, shots, 'membership-login', '[data-testid="plan-usage-login"]')

    // The existing login flow is explicit and keyboard accessible. Its
    // completion remounts the view and reads the authenticated ledger.
    await main.getByTestId('plan-usage-login-button').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('login-dialog').waitFor()
    await waitFor(() => latest('session/login'))
    noLogin = false
    loginResult = { pending: false, checking: false, done: true, error: null, approval: null }
    emit('session/changed')
    await main.getByTestId('login-dialog').waitFor({ state: 'detached' })
    await waitFor(async () => /3\s*\/\s*100/.test(await main.getByTestId('usage-signatures').innerText()))
    assert.equal(await main.getByTestId('plan-usage-login').count(), 0)
    await main.getByText('Logged in', { exact: true }).waitFor({ state: 'hidden' })
    await formMatrix(app, main, shots, 'membership-usage', '[data-testid="plan-usage"]')

    // Real failures stay visible and recover on refresh; a failed read
    // does not leave old usage looking current or hide the rest of the plan.
    usageFailure = 'INTEGRITY_FAILED'
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('plan-usage-error').waitFor()
    assert.equal(await main.getByTestId('plan-usage-error').getAttribute('role'), 'alert')
    assert.match(await main.getByTestId('plan-usage-error').innerText(), /INTEGRITY_FAILED/)
    assert.match(await main.getByTestId('usage-signatures').innerText(), /—\s*\/\s*—/)
    assert.equal(await main.getByTestId('plan-name').innerText(), 'Free')
    usageFailure = null
    await main.getByTestId('plan-refresh').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('plan-usage-error').waitFor({ state: 'detached' })
    await waitFor(async () => /3\s*\/\s*100/.test(await main.getByTestId('usage-signatures').innerText()))

    noLogin = true
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('plan-usage-login').waitFor()
    assert.match(await main.getByTestId('usage-signatures').innerText(), /—\s*\/\s*—/)
    // A late authenticated read cannot reappear after locking the device.
    noLogin = false
    const finishUsage = hold('attest/usage')
    await main.getByTestId('plan-refresh').click()
    await waitFor(() => held.get('attest/usage'))
    session = 'locked'
    emit('session/changed')
    await main.getByTestId('plan-locked').waitFor()
    await finishUsage()
    assert.equal(await main.getByTestId('usage-signatures').count(), 0)
    assert.deepEqual(pageErrors, [])
    console.log('Membership authentication passed: fast unlock, explicit login, usage reload, refresh recovery, late replies, keyboard and locale/theme/window matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'promotions') {
    let delivered = false
    const receipt = {
      grant_id: 'e2'.repeat(32),
      plan: 'Plus',
      expires_at_ms: Date.now() + 30 * DAY,
      synced: true,
      status: 'applied'
    }
    let guestPasses = []
    let guestRequestIds = new Set()
    let guestSeq = 0
    let loseGuestReply = true
    const previous = { ...receipt, grant_id: 'e1'.repeat(32), status: 'revoked' }
    methods['plan/promo_history'] = (request) => {
      assert.equal(request.account, account)
      return {
        redemptions: delivered ? [receipt, previous] : [previous],
        guest_passes: guestPasses,
        guest_remaining: Math.max(0, 2 - guestPasses.length)
      }
    }
    methods['plan/promo_preview'] = (request) => {
      assert.equal(request.account, account)
      return {
        account,
        eligible: request.code === 'PH-PLUS',
        plan: 'Plus',
        duration_days: 30,
        expires_at_ms: receipt.expires_at_ms
      }
    }
    methods['plan/redeem'] = (request) => {
      assert.equal(request.account, account)
      assert.equal(request.code, 'PH-PLUS')
      delivered = true
      return receipt
    }
    methods['plan/guest_pass'] = (request) => {
      if (guestRequestIds.has(request.request_id)) {
        return { code: null, slot: request.replace_slot ?? 1, replayed: true }
      }
      guestRequestIds.add(request.request_id)
      guestSeq += 1
      const slot = request.replace_slot ?? (guestPasses.length + 1)
      if (!guestPasses.some((item) => item.slot === slot)) guestPasses.push({ slot, available: true })
      if (loseGuestReply) {
        loseGuestReply = false
        throw { code: 'EXECUTION_UNKNOWN', message: 'Guest pass response lost' }
      }
      return {
        code: `DMSG-K7P4-9X2M-3Q8${guestSeq}`,
        slot,
        remaining: Math.max(0, 2 - guestPasses.length),
        ends_at_ms: receipt.expires_at_ms
      }
    }
    membership = 'free'
    methods['plan/status'] = () => {
      if (!delivered || membership === 'cash') return planStatus()
      return {
        ...planStatus(),
        plan: 'Plus',
        source: 'Active',
        limits: LIMITS.Plus,
        current: {
          contract: receipt.grant_id,
          method: 'Promo',
          plan: 'Plus',
          starts_at_ms: Date.now(),
          ends_at_ms: receipt.expires_at_ms,
          expires_at_ms: receipt.expires_at_ms
        }
      }
    }
    session = 'locked'
    emit('session/changed')
    await main.evaluate(() => { location.hash = '/plan?redeem=PH-PLUS' })
    await main.getByTestId('plan-locked').waitFor()
    const dialog = main.getByTestId('promo-dialog')
    assert.equal(await dialog.count(), 0)

    const finishHistory = hold('plan/promo_history')
    session = 'unlocked'
    emit('session/changed')
    await dialog.waitFor()
    const input = main.getByTestId('promo-input')
    const button = main.getByTestId('promo-submit')
    assert.equal(await input.inputValue(), 'PH-PLUS')
    assert.equal(delivered, false)
    await button.focus()
    await main.keyboard.press('Enter')
    await dialog.getByText(/No automatic charge/).waitFor()
    await input.fill('WRONG')
    await finishHistory()
    await dialog.getByText('History', { exact: true }).waitFor()
    assert.equal(await dialog.getByText(/No automatic charge/).count(), 0)
    await button.click()
    await dialog.getByText(/unavailable for this account/).waitFor()
    await input.fill('PH-PLUS')
    await button.click()
    await dialog.getByText(/No automatic charge/).waitFor()
    await formMatrix(app, main, shots, 'promo-redeem', '[data-testid="promo-dialog"]')
    await button.focus()
    await main.keyboard.press('Enter')
    await dialog.getByText('Membership activated', { exact: false }).first().waitFor()
    assert.equal(delivered, true)
    await main.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
    assert.equal(await main.getByTestId('guest-open').count(), 0)

    membership = 'cash'
    await main.getByTestId('plan-refresh').click()
    await main.getByTestId('guest-open').click()
    const createGuest = dialog.getByRole('button', { name: 'Create guest pass', exact: true })
    const finishIssue = hold('plan/guest_pass')
    await createGuest.click()
    await main.keyboard.press('Escape')
    assert.equal(await dialog.isVisible(), true)
    await finishIssue()
    await createGuest.click()
    await dialog.getByTestId('guest-code-unavailable').waitFor()
    assert.equal(await createGuest.isDisabled(), true)
    assert.equal(guestPasses.length, 1)
    await formMatrix(app, main, shots, 'promo-guest-replay', '[data-testid="promo-dialog"]')
    const replaceButton = dialog.getByRole('button', { name: /Replace unused pass #1/ })
    await replaceButton.click()
    await waitFor(async () => (await dialog.locator('input[readonly]').inputValue()) === 'DMSG-K7P4-9X2M-3Q82')
    await replaceButton.click()
    await waitFor(async () => (await dialog.locator('input[readonly]').inputValue()) === 'DMSG-K7P4-9X2M-3Q83')
    await main.keyboard.press('Escape')
    assert.deepEqual(pageErrors, [])
    console.log('Promotion prefill, invalidation, confirmation, guest pass and locale/theme/window matrix passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'plan-benefits') {
    await main.evaluate(() => location.hash = '/plan')
    await main.getByTestId('plan-cards').waitFor()
    await waitFor(async () => /100\s+MiB/.test(await main.getByTestId('usage-storage').innerText()))
    await main.getByTestId('plan-cards').getByText('20 active channels', { exact: true }).waitFor()
    // A refresh after the new catalog takes effect must use the returned limits.
    LIMITS.Free.storage_bytes = 256 * 1024 ** 2
    for (const [tier, limit] of Object.entries({ Free: 10, Plus: 100, Pro: 1000, Max: 10_000 })) {
      LIMITS[tier].active_channels = limit
      LIMITS[tier].monthly_execution_units = limit
    }
    await main.getByTestId('plan-refresh').focus()
    await main.keyboard.press('Enter')
    await waitFor(async () => /256\s+MiB/.test(await main.getByTestId('usage-storage').innerText()))
    await main.getByTestId('plan-cards').getByText('100 active channels', { exact: true }).waitFor()
    await main.getByTestId('plan-cards').getByText('100 signature units a month', { exact: true }).waitFor()
    for (const [tier, gib] of [['plus', 1], ['pro', 10], ['max', 100]]) {
      assert.equal(await main.getByTestId(`plan-${tier}-storage`).innerText(), `${gib}\u00a0GiB`)
      assert.match(await main.getByTestId(`plan-${tier}-agents`).innerText(), new RegExp(String({ plus: 3, pro: 5, max: 10 }[tier]) + '$'))
      assert.match(await main.getByTestId(`plan-${tier}-backup-limit`).innerText(), tier === 'max' ? /1000 MiB/ : /100 MiB/)
    }
    await waitFor(async () => (await main.getByTestId('plan-backup-limit').innerText()).includes('100 MiB'))
    await formMatrix(app, main, shots, 'plan-backup-limits', '[data-testid="plan-cards"]')
    assert.deepEqual(pageErrors, [])
    assert.match(await main.getByTestId('plan-agent-limit').innerText(), /1$/)
    await main.getByTestId('plan-refresh').focus()
    await main.keyboard.press('Enter')
    await formMatrix(app, main, shots, 'agent-id-limits', '[data-testid="plan-benefits"]')

    await main.evaluate(() => { location.hash = '/agents/ids' })
    const quota = main.getByTestId('agent-account-quota')
    await quota.waitFor()
    assert.match(await quota.innerText(), /2\s*\/\s*3/)
    await formMatrix(app, main, shots, 'agent-account-quota', '[data-testid="agent-account-quota"]')
    assert.deepEqual(pageErrors, [])
    console.log('Plan benefits and account-wide Agent ID usage passed in all four layouts')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'sync') {
    const matrix = [
      ['zh', 'light', 1180, 760], ['zh', 'light', 760, 540], ['zh', 'dark', 760, 540],
      ['fr', 'light', 760, 540], ['fr', 'dark', 760, 540], ['ar', 'light', 760, 540], ['ar', 'dark', 760, 540]
    ]
    const originalLists = Object.fromEntries(['vault/list', 'channel/list', 'legacy/channels'].map(key => [key, methods[key]]))
    methods['vault/list'] = methods['channel/list'] = () => []
    methods['legacy/channels'] = () => ({ channels: [], errors: [] })
    pendingSync = 0
    syncInitialized = false
    emit('sync/changed')
    await main.evaluate(() => location.hash = '/vault')
    await main.getByTestId('vault-initial-sync').waitFor()
    assert.match(await main.getByTestId('vault-empty').innerText(), /Waiting for first sync/)
    syncing = true
    syncProgress = { stage: 'export_start', entries: 0, total: 0, downloaded_bytes: 0 }
    emit('sync/progress')
    await main.getByTestId('gate-sync-progress').waitFor()
    assert.equal(await main.getByTestId('gate-sync').isDisabled(), true)
    syncProgress = { stage: 'download', entries: 17, total: 240, downloaded_bytes: 262144 }
    emit('sync/progress')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync-initial"]')?.textContent.includes('17 / 240'))
    await formMatrix(app, main, shots, 'sync-initial-vault', '[data-testid="gate-rail"]', matrix)
    // Navigation cannot turn an account that is still receiving into an empty account.
    await main.evaluate(() => location.hash = '/channels')
    await main.getByTestId('channels-initial-sync').waitFor()
    await formMatrix(app, main, shots, 'sync-initial-channels', '[data-testid="channel-list"]', matrix)
    syncProgress = { ...syncProgress, stage: 'apply', entries: 240 }
    emit('sync/progress')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync-progress"]')?.textContent.includes('Verifying'))
    assert.equal(calls.filter(c => c.method === 'sync/run').length, 0, 'view changes do not restart first sync')
    syncing = false
    syncInitialized = true
    syncProgress = null
    Object.assign(methods, originalLists)
    const okAt = Date.now() - 60000
    pendingSync = 0
    lastSync = { at: okAt, ok_at: okAt, error: null }
    const localOnly = { versions: 22, bytes: 111300000, unbacked_versions: 19, unbacked_bytes: 53900, pending_sync: 0, last_sync_ok_at: okAt }
    methods['files/local_only'] = () => localOnly
    emit('sync/changed')
    await main.evaluate(() => location.hash = '/files')
    await main.getByTestId('files-list').waitFor()
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('Account synced'))
    assert.equal(await main.getByTestId('gate-sync-detail').count(), 0)
    assert.equal(await main.getByTestId('files-local-only').count(), 0)
    assert.equal(calls.filter(c => c.method === 'files/local_only').length, 0, 'opening Files does not query a removed notice')
    await main.getByTestId('gate-sync').focus()
    await main.locator('[data-tooltip-content]').filter({ hasText: 'Last cloud sync' }).waitFor()
    assert.doesNotMatch(await main.locator('[data-tooltip-content]').innerText(), /0 versions to sync/)
    await main.keyboard.press('Escape')
    await main.getByTestId('files-search').focus()
    await formMatrix(app, main, shots, 'sync-healthy', '[data-testid="gate-rail"]', matrix)

    // A mailbox key that has not reached this device stays actionable while local changes reload an empty list.
    const originalMail = methods['email/list'], originalMailSync = methods['email/sync']
    methods['email/list'] = () => []
    methods['email/sync'] = () => { throw { code: 'RECOVERY_INCOMPLETE', message: 'Missing mailbox key' } }
    await main.evaluate(() => location.hash = '/inbox')
    await main.getByTestId('email-sync-error').waitFor()
    assert.match(await main.getByTestId('email-sync-error').innerText(), /device that enabled receiving/)
    const finishCached = hold('email/list')
    emit('sync/changed')
    emit('email/changed')
    await finishCached()
    await main.waitForTimeout(100)
    assert.equal(await main.getByTestId('email-sync-error').isVisible(), true)
    await main.evaluate(() => window.dmsg.setLocale('zh'))
    await main.waitForFunction(() => document.querySelector('[data-testid="email-sync-error"]')?.textContent.includes('密钥'))
    await formMatrix(app, main, shots, 'sync-mail-key', '[data-testid="email-sync-error"]', matrix)
    methods['email/list'] = originalMail
    methods['email/sync'] = p => { emit('email/changed'); return originalMailSync(p) }
    await main.getByTestId('email-sync-error').getByRole('button').focus()
    await main.keyboard.press('Enter')
    await main.getByTestId('email-sync-error').waitFor({ state: 'detached' })
    await main.getByTestId('email-row-project').waitFor()
    methods['email/sync'] = originalMailSync
    await main.evaluate(() => location.hash = '/files')
    await main.getByTestId('files-list').waitFor()

    // A normal queue is already the primary label; a collapsed rail has the
    // same details once, available through keyboard focus as well as hover.
    pendingSync = 2
    emit('sync/changed')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('2 versions to sync'))
    assert.equal(await main.getByTestId('gate-sync-detail').count(), 0)
    await main.getByTestId('sidebar-toggle').click()
    await main.getByTestId('gate-sync').focus()
    await main.locator('[data-tooltip-content]').filter({ hasText: 'Last cloud sync' }).waitFor()
    assert.equal((await main.locator('[data-tooltip-content]').innerText()).match(/2 versions to sync/g)?.length, 1)
    await main.keyboard.press('Escape')
    await main.getByTestId('sidebar-toggle').click()

    // The warning still belongs to the device-binding decision, where it
    // explains what losing access to the device would lose.
    await main.evaluate(() => location.hash = '/settings/security')
    await main.getByTestId('device-bound-toggle').click()
    await main.getByTestId('device-bound-local-only').waitFor()
    assert.match(await main.getByTestId('device-bound-local-only').innerText(), /19/)
    await main.keyboard.press('Escape')
    await main.getByTestId('security-editor').waitFor({ state: 'detached' })
    await main.evaluate(() => location.hash = '/files')
    await main.getByTestId('files-list').waitFor()

    // A network failure that retries by itself stays out of the rail until it lasts.
    lastSync = { at: Date.now(), ok_at: okAt, error: 'NETWORK_UNAVAILABLE', failures: 1, retry_at: Date.now() + 15000 }
    emit('sync/finished')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('2 versions to sync'))
    assert.equal(await main.getByTestId('gate-sync-retry').count(), 0)
    lastSync = { ...lastSync, failures: 4 }
    emit('sync/finished')
    await main.getByTestId('gate-sync-retry').waitFor()
    assert.match(await main.getByTestId('gate-sync-pending').innerText(), /2/)
    assert.match(await main.getByTestId('gate-sync-success').innerText(), /Last cloud sync/)
    await formMatrix(app, main, shots, 'sync-network', '[data-testid="gate-rail"]')
    lastSync = { at: Date.now(), ok_at: okAt, error: null, upload_error: 'QUOTA_EXCEEDED' }
    emit('sync/changed')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('Storage full'))
    assert.match(await main.getByTestId('gate-sync-pending').innerText(), /2/)
    await formMatrix(app, main, shots, 'sync-storage', '[data-testid="gate-rail"]')
    const before = calls.filter(c => c.method === 'sync/run').length
    const release = hold('sync/run')
    await main.getByTestId('gate-sync').focus()
    await main.keyboard.press('Enter')
    await waitFor(() => typeof held.get('sync/run') === 'function')
    assert.equal(await main.getByTestId('gate-sync').isDisabled(), true)
    assert.equal(await main.getByTestId('gate-sync-pending').isVisible(), true)
    assert.equal(await main.getByTestId('gate-sync-success').count(), 0)
    assert.equal(calls.filter(c => c.method === 'sync/run').length, before + 1)
    await release()
    await main.waitForFunction(() => !document.querySelector('[data-testid="gate-sync"]')?.disabled)
    // A server deadline disables both entry points, then expires without another RPC event.
    lastSync = { at: Date.now(), ok_at: okAt, error: 'SYNC_BUSY', retry_at: Date.now() + 60000 }
    emit('sync/changed')
    await main.evaluate(() => location.hash = '/settings/session')
    await main.getByTestId('settings-sync-state').waitFor()
    await main.waitForFunction(() => document.querySelector('[data-testid="settings-sync"]')?.disabled)
    assert.equal(await main.getByTestId('gate-sync').isDisabled(), true)
    assert.match(await main.getByTestId('settings-sync-state').innerText(), /Last cloud sync/)
    assert.match(await main.getByTestId('settings-sync-state').innerText(), /cloud backups/)
    await formMatrix(app, main, shots, 'sync-settings-busy', '[data-testid="settings-sync-state"]', matrix)
    lastSync = { ...lastSync, retry_at: Date.now() + 2000 }
    emit('sync/changed')
    await main.waitForFunction(() => ['settings-sync', 'gate-sync'].every(id => document.querySelector(`[data-testid="${id}"]`)?.disabled === false))
    session = 'locked'
    emit('session/changed')
    await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.disabled)
    assert.equal(await main.getByTestId('gate-sync-pending').isVisible(), true)
    assert.deepEqual(pageErrors, [])
    console.log('Sync Electron checks passed: initial progress and empty views, navigation, mailbox key recovery, cooldown expiry, settings, healthy/queued states, keyboard retries/tooltips, storage limits, lock and locale/theme/width matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'cache') {
    wallets.state.enabled = true
    await cacheFlow({ app, main, shots, methods, calls, emit, hold, waitFor, formMatrix, displayStates })
    assert.deepEqual(pageErrors, [])
    console.log('Desktop cache smoke passed: local-first views, passive messages, draft isolation, cache clear and visual matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'updates') {
    await updatesFlow({ app, main, profile, shots, waitFor })
    await closeTest()
    console.log('desktop updates smoke test passed')
    process.exit(0)
  }

  if (process.env.DMSG_DESKTOP_SMOKE === 'languages') {
    const opened = app.waitForEvent('window')
    await main.evaluate(id => window.dmsg.openApproval(id), request.id)
    const approval = await opened
    approval.on('pageerror', error => pageErrors.push(error.message))
    await approval.getByTestId('approval-origin').waitFor()
    await languagesFlow({ app, main, approval, shots, profile })
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'transfers') {
    await fileTransfersFlow({ app, main, shots, methods, emit, calls, hold, waitFor, formMatrix, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('Desktop transfers passed: commit/verify phases, retry/cancel, lock, keyboard, locale/theme/width matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'files') {
    methods['files/export'] = () => ({})
    await answer('__open', picks)
    await main.evaluate(() => window.dmsg.filesExportMany([{ id: '23'.repeat(32), name: '..notes.txt' }]))
    assert.equal(latest('files/export').params.path, join(picks, '..notes.txt'))
    // A failed tag read is retried on the next place change without a files/changed event.
    const tags = methods['files/tags']
    methods['files/tags'] = () => { throw { code: 'UNAVAILABLE', message: 'Tags unavailable' } }
    await main.evaluate(() => location.hash = '/files')
    await main.getByTestId('files-verify-all').waitFor()
    methods['files/tags'] = () => [{ tag: 'Reports', files: 1 }]
    await main.evaluate(() => location.hash = '/files/trash')
    await main.getByTestId('files-scope-tag').getByText('Reports').waitFor()
    methods['files/tags'] = tags
    // The shared row menu follows status changes and closes when its file disappears.
    await main.evaluate(() => location.hash = '/files')
    await main.getByTestId('files-list').getByText('report.pdf').click({ button: 'right' })
    const fileMenu = main.getByTestId('files-row-menu')
    const exportItem = fileMenu.getByRole('menuitem', { name: 'Export', exact: true })
    await exportItem.waitFor()
    assert.ok(await exportItem.isEnabled())
    const report = library[0]
    library[0] = { ...report, status: 'cloud_only' }
    emit('files/changed')
    await waitFor(() => exportItem.isDisabled())
    library.shift()
    emit('files/changed')
    await fileMenu.waitFor({ state: 'hidden' })
    library.unshift(report)
    emit('files/changed')
    await filesFlow({ app, main, shots, methods, hold, waitFor, calls, emit, formMatrix, setSession: value => { session = value } })
    if (process.env.DMSG_DESKTOP_TEST_TRAY === '1') await trayFlow({ app, methods, emit, hold, waitFor, shots, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop files and tray smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'file-requests') {
    await fileRequestsFlow({ app, main, shots, methods, hold, waitFor, calls, emit, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('Desktop file requests passed: plan gate, batch links, partial failure, save, delete, lock, late replies, program warning, locale/theme/width matrix')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'pairing') {
    await pairingFlow({ app, main, shots, methods, emit, hold, waitFor, calls, created, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop device invitation smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'security') {
    await securityFlow({ app, main, shots, methods, requests, emit, hold, waitFor, calls, created, formMatrix })
    assert.deepEqual(pageErrors, [])
    console.log('desktop account security smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'accounts') {
    await accountsFlow({ app, main, shots, methods, emit, hold, waitFor, calls, model: notificationModel, account, other })
    assert.deepEqual(pageErrors, [])
    console.log('desktop single account context smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'notification-badge') {
    await notificationBadgeFlow({ app, methods, emit, waitFor })
    assert.deepEqual(pageErrors, [])
    console.log('desktop notification badge smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'shortcuts') {
    await shortcutsFlow({ app, main, methods, calls, request, emit, hold, waitFor, formMatrix, shots, profile, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop global shortcuts smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'gate-rail') {
    await gateRailFlow({ app, main, methods, emit, hold, waitFor, shots })
    assert.deepEqual(pageErrors, [])
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'membership-reminders') {
    membership = 'plus'
    termEnds = Date.now() + 7 * DAY
    await membershipRemindersFlow({ app, main, shots, methods, emit, waitFor, calls, model: notificationModel })
    assert.deepEqual(pageErrors, [])
    console.log('desktop membership reminders smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'reminder-journey') {
    await reminderJourneyFlow({ app, main, shots, methods, emit, waitFor, calls, model: notificationModel, account, other })
    assert.deepEqual(pageErrors, [])
    console.log('desktop reminder journey smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'reminder-read') {
    await reminderReadFlow({ app, main, shots, methods, emit, waitFor, calls, model: notificationModel, account })
    assert.deepEqual(pageErrors, [])
    console.log('desktop reminder read smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'reminders') {
    await remindersFlow({ app, main, shots, methods, emit, waitFor, account })
    assert.deepEqual(pageErrors, [])
    console.log('desktop reminder verification smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'notifications') {
    await notificationsFlow({ app, main, shots, methods, requests, emit, hold, waitFor, calls, model: notificationModel, account, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop notifications smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'succession') {
    await successionFlow({ app, main, shots, methods, wallets, account, created, emit, waitFor, calls, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop succession smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'ux-regressions') {
    await uxRegressionsFlow({ app, main, shots, methods, emit, hold, waitFor, calls, account, formMatrix, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop interaction regression tests passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'ux') {
    await uxFlow({ app, main, shots, methods, requests, request, emit, waitFor, calls, profile, formMatrix, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop interaction smoke test passed')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'gallery') {
    const { galleryFlow } = await import('./gallery-flow.mjs')
    await galleryFlow({ app, main, shots })
    console.log('gallery captured')
    break smoke
  }
  if (process.env.DMSG_DESKTOP_SMOKE === 'settings') {
    await settingsFlow({ app, main, shots, methods, requests, emit, hold, waitFor, calls, setSession: value => { session = value } })
    assert.deepEqual(pageErrors, [])
    console.log('desktop settings smoke test passed')
    break smoke
  }
  await main.evaluate(() => location.hash = '/vault')
  await main.waitForSelector('text=Smoke note', { timeout: 20_000 })
  if (process.env.DMSG_DESKTOP_SMOKE === 'forms') {
    await main.evaluate(() => location.hash = '/settings/security')
    await main.getByTestId('security-policy-edit').click()
    await main.getByTestId('daily-executions').waitFor()
    await main.getByTestId('daily-executions').fill('invalid')
    await formMatrix(app, main, shots, 'settings-security', '[data-testid="daily-executions"]')
    await main.getByTestId('daily-executions').fill('7')
    assert.notEqual(await main.getByTestId('daily-executions').getAttribute('aria-invalid'), 'true')
    await main.keyboard.press('Escape')
    await main.evaluate(() => location.hash = '/settings/profile')
    await main.getByTestId('profile-edit').click()
    await main.getByTestId('profile-name').waitFor()
    await main.getByTestId('profile-name').fill('A profile draft')
    await main.getByRole('button', { name: 'Add link', exact: true }).click()
    await main.getByTestId('profile-link-row').first().waitFor()
    await formMatrix(app, main, shots, 'settings-links', '[data-testid="profile-link-row"]')
    await main.keyboard.press('Escape')
    await main.getByTestId('profile-lookup-open').click()
    await formMatrix(app, main, shots, 'settings-lookup', '[data-testid="profile-lookup-account"]')
      assert.deepEqual(pageErrors, [])
    console.log('Desktop forms smoke passed: settings errors, labels, links, lookup and visual matrix')
    break smoke
  }

  assert.equal(await main.textContent('[data-testid="waiting-count"]'), '2')
  // Unlocked, the gate rail keeps one Lock button and what waits to sync in view.
  assert.equal(await main.locator('[data-testid="gate-lock"]').count(), 1)
  assert.equal(await main.locator('[data-testid="gate-state"]').count(), 0)
  assert.match(await main.textContent('[data-testid="gate-rail"]'), /2 versions to sync/)
  await main.screenshot({ path: join(shots, 'main.png') })
  // The palette goes to a view by name; ⌘3 comes back to the vault.
  const mod = process.platform === 'darwin' ? 'Meta' : 'Control'
  // The desktop's reads are not activity for the idle lock; a person's input is.
  assert.equal(latest('app/initialize').params.activity, 'reported')
  assert.equal(latest('app/activity'), undefined)
  await main.keyboard.press(`${mod}+k`)
  await waitFor(() => latest('app/activity'))
  await main.waitForSelector('[data-testid="palette"]')
  await main.fill('[data-testid="palette-input"]', 'Email')
  await main.screenshot({ path: join(shots, 'palette.png') })
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="palette"]', { state: 'detached' })
  assert.equal(await main.textContent('[data-testid="view-title"]'), 'Email')
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="view-title"] >> text=Vault')
  // Recovery alerts arrive off the security page, even while locked. They
  // expose no account/login IDs, and clicking only navigates to a fresh read.
  const recoveryNotes = () => app.evaluate(() => globalThis.__notes.filter((body) => body.includes('An account security change needs your review.')))
  const recoveryBefore = (await recoveryNotes()).length
  const beforeLock = calls.length
  session = 'locked'
  declineUnlock = true
  emit('session/changed', { state: session })
  await app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows().find(w=>w.webContents.getURL().includes('index.html'))?.hide())
  // Deliver the fixture alert after the locked, background notification session takes over.
  await waitFor(() => {
    const context = calls.findLastIndex(c => c.method === 'notifications/context' && c.params.session === status().session && !c.params.context.foreground)
    return context >= beforeLock && calls.slice(context + 1).some(c => c.method === 'notifications/next')
  })
  pendingRecovery = { op_id: 'e1'.repeat(32), new_auth: login, execute_after: Date.now() + 3 * 86_400_000 }
  recoveryWarning = { account, pending: true, digest: 'e2'.repeat(32), observed_at_ms: Date.now(), stale: false }
  emit('recovery/changed')
  await waitFor(async () => (await recoveryNotes()).length === recoveryBefore + 1)
  assert.equal((await recoveryNotes()).at(-1).includes(login), false)
  const recoveryStatusReads = calls.filter((c) => c.method === 'daemon/status').length
  emit('resync')
  await waitFor(() => calls.filter((c) => c.method === 'daemon/status').length > recoveryStatusReads)
  assert.equal((await recoveryNotes()).length, recoveryBefore + 1)
  session = 'unlocked'
  declineUnlock = false
  emit('session/changed', { state: session })
  const disputes = calls.filter((c) => c.method === 'recovery/dispute').length
  // The daemon expired the account snapshot before announcing; opening the page reads it again.
  const securityReadsBefore = calls.filter((c) => c.method === 'account/security').length
  await app.evaluate(() => globalThis.__lastNotification.emit('click'))
  await main.waitForSelector('[data-testid="pending-recovery"] button')
  assert.ok(calls.filter((c) => c.method === 'account/security').length > securityReadsBefore)
  assert.equal(calls.filter((c) => c.method === 'recovery/dispute').length, disputes)
  pendingRecovery = null
  recoveryWarning = { ...recoveryWarning, pending: false, digest: null, observed_at_ms: Date.now() }
  emit('recovery/changed')
  await main.waitForSelector('[data-testid="pending-recovery"]', { state: 'detached' })
  assert.deepEqual(pageErrors, [])
  if (process.env.DMSG_DESKTOP_RECOVERY_ONLY === '1') {
    console.log('desktop recovery notification smoke test passed (remaining flows skipped)')
    break smoke
  }
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="view-title"] >> text=Vault')
  // Local account choices show public names as well as their distinct IDs.
  // A cache event can reach the window before its original missing response.
  // It must trigger a later local reread rather than leave initials forever.
  const publicNames = methods['channel/names']
  methods['channel/names'] = () => ({})
  const finishNames = hold('channel/names')
  await main.click('[data-testid="account-switcher"]')
  await waitFor(() => held.get('channel/names'))
  methods['channel/names'] = publicNames
  emit('names/changed')
  await finishNames()
  await main.waitForSelector(`[data-testid="account-menu"] [data-value="${account}"] >> text=Smoke`)
  await main.waitForSelector(`[data-testid="account-menu"] [data-value="${other}"] >> text=Work account`)
  assert.ok(await main.locator(`[data-testid="account-menu"] [data-value="${other}"] [title="${other}"]`).isVisible())
  await main.locator('[data-testid="account-menu"]').screenshot({ path: join(shots, 'account-menu.png') })
  await main.keyboard.press('Escape')
  // A view the main process opens (the tray, a notification) leaves the one
  // the window showed before a click away.
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].webContents.send('dmsg:navigate', '/approvals'))
  await main.waitForSelector('[data-testid="view-title"] >> text=Signatures & approvals')
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="view-title"] >> text=Vault')
  // Back and forward walk the views the window showed, by the buttons
  // beside the sidebar toggle and by ⌘[ and ⌘] (Alt+arrows elsewhere).
  const title = (text) => main.waitForSelector(`[data-testid="view-title"] >> text=${text}`)
  await main.click('[data-testid="nav-back"]')
  await title('Signatures & approvals')
  await main.click('[data-testid="nav-forward"]')
  await title('Vault')
  assert.ok(await main.isDisabled('[data-testid="nav-forward"]'))
  const [backKey, forwardKey] = process.platform === 'darwin' ? ['Meta+BracketLeft', 'Meta+BracketRight'] : ['Alt+ArrowLeft', 'Alt+ArrowRight']
  await main.keyboard.press(backKey)
  await title('Signatures & approvals')
  await main.keyboard.press(backKey)
  await title('Vault')
  await main.keyboard.press(forwardKey)
  await title('Signatures & approvals')
  // A view opened from there drops the visits ahead of it.
  await main.keyboard.press(`${mod}+3`)
  await title('Vault')
  assert.ok(await main.isDisabled('[data-testid="nav-forward"]'))
  // Collapsed, the title bar covers the rail's top and takes the window's
  // buttons; on macOS the toggle stays where it was, after the traffic lights.
  const toggleAt = async () => {
    await settled(main, '[data-testid="sidebar"]')
    const { x, y, height } = await main.locator('[data-testid="sidebar-toggle"]').boundingBox()
    return { x, centerY: y + height / 2 }
  }
  const mac = process.platform === 'darwin'
  if (mac) assert.deepEqual(await toggleAt(), { x: 82, centerY: 29.5 })
  await main.click('[data-testid="sidebar-toggle"]')
  await main.waitForSelector('header [data-testid="sidebar-toggle"]')
  assert.deepEqual(await toggleAt(), { x: mac ? 82 : 18, centerY: 29.5 })
  await main.screenshot({ path: join(shots, 'sidebar-collapsed.png') })
  await main.click('[data-testid="sidebar-toggle"]')
  await main.waitForSelector('[data-testid="sidebar"] [data-testid="sidebar-toggle"]')

  // The main window cannot decide, even through the bridge's own methods.
  await assert.rejects(main.evaluate((id) => window.dmsg.decide(id, 'cd'.repeat(32), true), request.id), /FORBIDDEN/)
  await assert.rejects(
    main.evaluate((id) => window.dmsg.call('approval/respond', { id, digest: 'cd'.repeat(32), approve: true, human: true }), request.id),
    /FORBIDDEN/
  )
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, 0)

  // A dmsg:// link only opens the approval window on the daemon's request:
  // the bridge links the relay request, which the request's detail lists.
  const opened = app.waitForEvent('window')
  await app.evaluate(({ app }, url) => app.emit('open-url', { preventDefault() {} }, url), `dmsg://connect/request?account=${account}&request=${request.detail.requests[0]}`)
  const approval = await opened
  await approval.waitForSelector('[data-testid="approval-origin"]', { timeout: 20_000 })
  assert.equal(await approval.textContent('[data-testid="approval-origin"]'), 'https://app.example')
  assert.ok((await approval.textContent('[data-testid="approval-relayed"]')).includes('connect.dmsg.net'))
  assert.equal(await approval.textContent('[data-testid="approval-text"]'), 'I approve release 1.0')
  await approval.screenshot({ path: join(shots, 'approval.png') })
  await approval.click('[data-testid="approve"]')
  await approval.waitForSelector('[data-testid="approval-outcome"]')
  const responded = calls.filter((c) => c.method === 'approval/respond')
  assert.equal(responded.length, 1)
  assert.deepEqual(responded[0].params, { id: request.id, digest: request.digest, approve: true, human: true, source: 'gui' })

  // A statement started in the main window is marked as the desktop's and opens for approval.
  await main.click('text=/Signatures|签名与授权/')
  await main.click('[data-testid="approvals-tab-sign"]')
  await main.fill('[data-testid="statement-text"]', 'Signed from the desktop')
  await main.click('[data-testid="statement-submit"]')
  await approval.waitForSelector('text=Signed from the desktop', { timeout: 20_000 })
  const statementCreated = calls.find((c) => c.method === 'attest/request')
  assert.equal(statementCreated.params.source, 'gui')

  // Channels read and write through the daemon; a message shows as sending
  // until the relay stores it.
  await main.click('nav >> text=/Channels|频道/')
  const finishChannelSync = hold('channel/sync')
  await main.click('[data-testid="channel-list"] >> text=Smoke channel')
  await main.waitForSelector('text=Hello channel')
  // A stalled refresh must not delay the cached timeline or the composer.
  await waitFor(() => latest('channel/sync'))
  const finishSend = hold('channel/send')
  const finishSendList = hold('channel/list')
  await main.fill('[data-testid="channel-text"]', 'Reply from the desktop')
  await main.keyboard.press('Enter')
  await waitFor(() => latest('channel/send'))
  await main.waitForSelector('[data-testid="message-outgoing"][data-state="sending"] >> text=Reply from the desktop')
  assert.equal(await main.getByTestId('channel-text').inputValue(), '')
  await finishSend()
  await main.waitForSelector('[data-testid="channel-messages"] article:not([data-testid]) >> text=Reply from the desktop')
  assert.equal(await main.locator('[data-testid="message-outgoing"]').count(), 0)
  await finishSendList()
  // ↑ edits this account's last message, and the timeline shows the edit.
  await main.press('[data-testid="channel-text"]', 'ArrowUp')
  await main.fill('[data-testid="channel-text"]', 'Edited from the desktop')
  await main.keyboard.press('Enter')
  await waitFor(() => latest('channel/send')?.params.edit_of)
  assert.deepEqual(latest('channel/send').params.edit_of, { seq: 3, digest: 'dd'.repeat(32) })
  await main.waitForSelector('[data-testid="channel-messages"] article >> text=Edited from the desktop')
  await main.waitForSelector('[data-testid="message-edited"]')
  // A channel opens with its latest page; later reads ask again for the last
  // page shown and what follows it, as edits change messages already shown.
  const pages = calls.filter((c) => c.method === 'channel/message_page').map((c) => c.params)
  assert.deepEqual(pages[0], { id: channel.id, before: Number.MAX_SAFE_INTEGER, limit: 200 })
  assert.ok(latest('channel/sync'), 'opening a channel refreshes it immediately')
  await finishChannelSync()
  assert.equal(latest('channel/sync').params.recent, true)
  assert.ok(pages.slice(1).some((p) => p.before === Number.MAX_SAFE_INTEGER && p.limit === 200), 'an open channel rereads its bounded page for edits and withdrawals')
  // A message names its own ID, so a retry never sends it twice; members show their names.
  assert.match(latest('channel/send').params.message_id, /^[0-9a-f]{64}$/)
  await main.getByTestId('channel-members-toggle').click()
  await main.waitForSelector('[data-testid="channel-members"] >> text=Peer Person')
  await main.getByTestId('channel-members-toggle').click()

  // Acknowledged outgoing messages may arrive before an earlier incoming
  // message. Filling that gap must keep both messages, sorted by sequence.
  channel.message_cursor = 3
  messages.push({ ...messages[0], seq: 5, account, text: 'Acknowledged ahead of sync', digest: 'de'.repeat(32) })
  emit('channel/changed', {})
  await main.waitForSelector('[data-testid="channel-messages"] article >> text=Acknowledged ahead of sync')
  messages.splice(3, 0, { ...messages[0], seq: 4, account: peer, text: 'Earlier incoming message', digest: 'df'.repeat(32) })
  channel.message_cursor = 5
  emit('channel/changed', {})
  await main.waitForSelector('[data-testid="channel-messages"] article >> text=Earlier incoming message')
  assert.deepEqual(await main.locator('[data-testid="channel-messages"] article[data-seq]').evaluateAll((rows) => rows.map((r) => Number(r.dataset.seq))), [1, 2, 3, 4, 5])

  // A failure before the daemon journals a message must retain its original
  // text and ID. Pending rows belong to their channel, even during navigation.
  const realSend = methods['channel/send'], realList = methods['channel/list'], realShow = methods['channel/show']
  const otherChannel = { ...channel, id: '39'.repeat(32), name: 'Another channel' }
  const realPqStatus = methods['channel/pq_status']
  methods['channel/pq_status'] = p => p.id === otherChannel.id
    ? { effective: false, total_recipients: 2, pq_recipients: 1 }
    : realPqStatus(p)
  methods['channel/list'] = () => [...realList(), otherChannel]
  methods['channel/show'] = p => p.id === otherChannel.id ? otherChannel : realShow(p)
  methods['channel/send'] = () => { throw { code: 'UNAVAILABLE', message: 'offline before sealing' } }
  emit('channel/changed', {})
  await main.getByTestId('channel-text').fill('保留这条长消息 · Keep this message available for retry even before the network is ready.')
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="message-outgoing"][data-state="failed"]')
  const failedId = latest('channel/send').params.message_id
  await main.getByTestId('channel-members-toggle').press('Enter')
  const protection = main.getByTestId('channel-pq-status')
  await protection.getByText('Post-quantum protected').waitFor()
  const finishProtection = hold('channel/pq_status', p => p.id === otherChannel.id)
  await main.getByTestId('channel-list').getByText('Another channel', { exact: true }).click()
  await waitFor(async () => await main.getByTestId('channel-text').getAttribute('placeholder') === 'Message Another channel')
  assert.equal(await protection.count(), 0, 'a new channel starts without the last channel’s protection state')
  await finishProtection()
  await protection.getByText('Post-quantum: 1 / 2 devices').waitFor()
  await formMatrix(app, main, shots, 'channel-pq', '[data-testid="channel-pq-status"]')
  await main.getByTestId('channel-members-toggle').click()
  methods['channel/pq_status'] = realPqStatus
  assert.equal(await main.getByTestId('message-outgoing').count(), 0)
  await main.getByTestId('channel-list').getByText('Smoke channel', { exact: true }).click()
  await main.waitForSelector('[data-testid="message-outgoing"][data-state="failed"]')
  await main.getByTestId('sidebar-toggle').click()
  await formMatrix(app, main, shots, 'channel-retry', '[data-testid="channel-messages"]')
  await main.getByTestId('sidebar-toggle').click()
  methods['channel/send'] = realSend

  // A channel with news shows a dot before its messages arrive, and the list
  // on screen asks the daemon to read it ahead.
  let readAhead = 0
  methods['channel/catch_up'] = () => { readAhead++; return { received: 0 } }
  methods['channel/list'] = () => [...realList(), { ...otherChannel, news: true, active_at: Date.now() }]
  emit('channel/changed', {})
  await main.getByTestId('channel-news').waitFor()
  await waitFor(() => readAhead > 0)
  assert.equal(await main.getByTestId('channel-news').getAttribute('aria-label'), 'Unread')
  await formMatrix(app, main, shots, 'channel-news', '[data-testid="channel-list"]')
  methods['channel/list'] = () => [...realList(), otherChannel]
  emit('channel/changed', {})
  await waitFor(async () => !(await main.getByTestId('channel-news').count()))
  await main.getByTestId('outgoing-retry').focus()
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="channel-messages"] article[data-seq="6"]')
  assert.equal(latest('channel/send').params.message_id, failedId)
  assert.equal(await main.getByTestId('message-outgoing').count(), 0)
  const keptMessages = messages.length
  for (let i = 0; i < 30; i++) messages.push({ ...messages[0], seq: messages.length + 1, message_id: `history-${i}`, text: `Earlier conversation ${i}` })
  emit('channel/changed', {})
  await main.locator(`[data-seq="${messages.length}"]`).waitFor()
  const timeline = main.getByTestId('channel-messages')
  await timeline.evaluate(el => { el.scrollTop = 0 })
  await waitFor(async () => await timeline.evaluate(el => el.scrollTop === 0))
  const finishFromHistory = hold('channel/send')
  await main.getByTestId('channel-text').fill('Send while reading older messages')
  await main.getByTestId('channel-send').click()
  await main.locator('[data-testid="message-outgoing"][data-state="sending"]').waitFor()
  await waitFor(async () => {
    const box = await timeline.boundingBox(), row = await main.getByTestId('message-outgoing').boundingBox()
    return row && box && row.y >= box.y && row.y + row.height <= box.y + box.height + 1
  })
  assert.ok(await main.getByTestId('channel-text').evaluate(el => el === document.activeElement))
  await finishFromHistory()
  await main.locator(`[data-seq="${messages.length}"]`).waitFor()
  messages.splice(keptMessages)
  // Reopen to reset the fixture's temporary history window.
  await main.getByTestId('channel-list').getByText('Another channel', { exact: true }).click()
  await waitFor(async () => await main.getByTestId('channel-title').innerText() === 'Another channel')
  await main.getByTestId('channel-list').getByText('Smoke channel', { exact: true }).click()
  await waitFor(async () => await main.getByTestId('channel-title').innerText() === 'Smoke channel')
  methods['channel/list'] = realList; methods['channel/show'] = realShow

  // A library file goes with a message as a shared edition; a shared file
  // is saved where the main process's dialog says, or into the library;
  // roles, history, a transfer proposal and archiving reach the daemon from
  // the owner's view.
  await choose(main, 'channel-attachment', '23'.repeat(32) + '@v1')
  await main.waitForSelector('[data-testid="channel-attached"] >> text=report.pdf')
  await main.fill('[data-testid="channel-text"]', 'With a file')
  await main.click('[data-testid="channel-send"]')
  await waitFor(() => latest('channel/send_file'))
  const shared = latest('channel/send_file').params
  assert.deepEqual({ file: shared.file, version: shared.version, text: shared.text }, { file: '23'.repeat(32), version: 'v1', text: 'With a file' })
  assert.match(shared.message_id, /^[0-9a-f]{64}$/)
  const saved = join(profile, 'plan.pdf')
  await answer('__save', saved)
  await main.locator('[data-seq="2"] [data-testid="message-download"]').click()
  await waitFor(() => latest('channel/download'))
  assert.deepEqual(latest('channel/download').params, { id: channel.id, seq: 2, path: saved })
  await main.waitForSelector('[data-testid="channel-notice"]')
  await main.locator('[data-seq="2"] [data-testid="message-save"]').click()
  await waitFor(() => latest('files/save_shared'))
  assert.deepEqual(latest('files/save_shared').params, { channel: channel.id, seq: 2 })
  await main.getByTestId('channel-members-toggle').click()
  await choose(main, 'member-actions', 'admin')
  await waitFor(() => latest('channel/control'))
  assert.deepEqual(latest('channel/control').params, { id: channel.id, action: { type: 'role', account: peer, role: 'admin', can_rotate: false } })
  await main.click('[data-testid="member-actions"]')
  await main.click('[data-testid="member-history"]')
  await main.click('[data-testid="history-submit"]')
  await waitFor(() => latest('channel/history'))
  assert.deepEqual(latest('channel/history').params, { id: channel.id, account: peer, from: 1, to: 1 })
  await main.waitForSelector('[data-testid="history-dialog"]', { state: 'detached' })
  // An invitation says what the account will read; the owner rotates keys at will.
  assert.ok((await main.textContent('[data-testid="invite-reads"]')).includes('1'))
  await main.click('[data-testid="channel-manage"]')
  await main.click('[data-testid="channel-rekey"]')
  await waitFor(() => latest('channel/rekey'))
  assert.deepEqual(latest('channel/rekey').params, { id: channel.id })
  await main.waitForSelector('[data-testid="invite-reads"] >> text=/2/')
  await main.screenshot({ path: join(shots, 'channels.png') })
  await main.click('[data-testid="channel-manage"]')
  await main.click('[data-testid="owner-transfer"]')
  await main.fill('[data-testid="transfer-target"]', peer)
  await main.click('[data-testid="owner-propose"]')
  await main.waitForSelector('[data-testid="channel-handed"]')
  assert.ok((await main.inputValue('[data-testid="channel-handed"]')).includes('dmsg-channel-owner-transfer/1'))
  await settled(main, '[data-testid="transfer-dialog"]')
  await main.screenshot({ path: join(shots, 'channel-transfer.png') })
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="transfer-dialog"]', { state: 'detached' })
  // Searching opens a result among its neighbours; archiving asks first.
  await main.click('[data-testid="channel-search-toggle"]')
  await main.fill('[data-testid="channel-search-query"]', 'Hello')
  await main.press('[data-testid="channel-search-query"]', 'Enter')
  await main.waitForSelector('[data-testid="channel-search-results"] >> text=Hello channel')
  await main.click('[data-testid="channel-manage"]')
  await main.click('[data-testid="channel-archive"]')
  await main.click('[data-testid="channel-archive-confirm"]')
  await main.click('[data-testid="channel-reactivate"]')
  await waitFor(() => latest('channel/reactivate'))
  assert.equal(channel.ledger.status, 'active')

  // Queued drafts reach the daemon before the previous send completes,
  // and the session owns their state across route destruction/recreation.
  const finishQueuedSend = hold('channel/send', p => p.text === 'Session send one')
  await main.getByTestId('channel-text').fill('Session send one')
  await main.getByTestId('channel-send').click()
  await waitFor(() => held.get('channel/send'))
  await main.getByTestId('channel-text').fill('Session send two · 第二条消息')
  assert.ok(await main.getByTestId('channel-send').isEnabled())
  await main.getByTestId('channel-send').click()
  await waitFor(() => latest('channel/queue')?.params.text === 'Session send two · 第二条消息')
  assert.equal(calls.some(c => c.method === 'channel/send' && c.params.text === 'Session send two · 第二条消息'), false)
  await main.keyboard.press(`${mod}+3`)
  await title('Vault')
  await main.click('nav >> text=/Channels|频道/')
  await main.getByTestId('channel-list').getByText('Smoke channel', { exact: true }).click()
  // The fixture stores the first message before delaying its RPC response.
  // A fresh local read can already show it as stored, without reviving a
  // failed pending row. The second send still waits in the session queue.
  await main.waitForSelector('[data-testid="channel-messages"] article[data-seq] >> text=Session send one')
  assert.equal(await main.getByTestId('message-outgoing').filter({ hasText: 'Session send one' }).count(), 0)
  await main.waitForSelector('[data-testid="message-outgoing"][data-state="queued"] >> text=Session send two')
  assert.equal(await main.getByTestId('outgoing-retry').count(), 0)
  await main.getByTestId('sidebar-toggle').click()
  await dismissNotices(main)
  await formMatrix(app, main, shots, 'channel-queued', '[data-testid="channel-messages"]')
  await main.getByTestId('sidebar-toggle').click()
  await finishQueuedSend()
  await main.waitForSelector('[data-testid="channel-messages"] article[data-seq] >> text=Session send two')
  const sessionMessages = await main.locator('[data-testid="channel-messages"] article[data-seq]').allTextContents()
  assert.ok(sessionMessages.findIndex(text => text.includes('Session send one')) < sessionMessages.findIndex(text => text.includes('Session send two')))
  assert.equal(await main.getByTestId('message-outgoing').count(), 0)

  // Explicit history cursors work even when the local recent page is short.
  // Failure retains the page; a late response cannot enter another visit.
  const normalPage = methods['channel/message_page'], normalEarlier = methods['channel/earlier']
  const historyChannel = { ...channel, id: '3a'.repeat(32), name: 'History window', message_cursor: 0, latest_cursor: 100, history_before: 81 }
  const recentRow = { ...messages[0], seq: 100, message_id: 'recent-window', text: 'Latest window message' }
  const earlierRow = { ...messages[0], seq: 80, message_id: 'earlier-window', text: 'Earlier window message' }
  let historyLoaded = false
  methods['channel/list'] = () => [...realList(), historyChannel]
  methods['channel/show'] = p => p.id === historyChannel.id ? historyChannel : realShow(p)
  methods['channel/message_page'] = p => p.id === historyChannel.id
    ? { items: historyLoaded ? [earlierRow, recentRow] : [recentRow], has_more: !historyLoaded, next_before: historyLoaded ? null : 100 }
    : normalPage(p)
  methods['channel/earlier'] = () => { throw { code: 'UNAVAILABLE', message: 'history unavailable' } }
  emit('channel/changed', {})
  await main.getByTestId('channel-list').getByText('History window', { exact: true }).click()
  await main.getByTestId('channel-earlier').click()
  await waitFor(() => latest('channel/earlier'))
  await waitFor(async () => await main.getByTestId('channel-earlier').isEnabled())
  assert.ok(await main.getByText('Latest window message', { exact: true }).isVisible())
  methods['channel/earlier'] = p => {
    assert.equal(p.before, 100)
    historyLoaded = true
    return { items: [earlierRow], has_more: false, next_before: null }
  }
  const finishHistory = hold('channel/earlier')
  await main.getByTestId('channel-earlier').click()
  await waitFor(() => held.get('channel/earlier'))
  assert.ok(await main.getByTestId('channel-earlier').isDisabled())
  await main.getByTestId('channel-list').getByText('Smoke channel', { exact: true }).click()
  await waitFor(async () => await main.getByTestId('channel-title').innerText() === 'Smoke channel')
  await finishHistory()
  assert.equal(await main.getByText('Earlier window message', { exact: true }).count(), 0)
  historyLoaded = false
  await main.getByTestId('channel-list').getByText('History window', { exact: true }).click()
  await main.getByTestId('channel-earlier').click()
  await main.getByText('Earlier window message', { exact: true }).waitFor()
  await main.getByTestId('channel-earlier').waitFor({ state: 'detached' })
  emit('channel/changed', {})
  await dismissNotices(main)
  await main.screenshot({ path: join(shots, 'channel-history-loaded.png') })
  assert.equal(await main.getByTestId('channel-earlier').count(), 0)
  methods['channel/list'] = realList; methods['channel/show'] = realShow
  methods['channel/message_page'] = normalPage; methods['channel/earlier'] = normalEarlier
  emit('channel/changed', {})

  if (process.env.DMSG_SMOKE_SCOPE === 'channels') {
    console.log('Channel Electron regression checks and locale screenshots passed.')
    await closeTest()
    process.exit(0)
  }

  // Exercise the current mailbox, contacts and email settings on their normal routes.
  await checkEmailContacts()

  // A slow usage read must not hold a later plan refresh behind it.
  const finishPlanUsage = hold('files/cloud_usage')
  const finishExecutionUsage = hold('attest/usage')
  await main.click('nav >> text=/Plan & names|会员与名称/')
  await main.waitForSelector('[data-testid="plan-name"]')
  assert.equal(await main.textContent('[data-testid="plan-name"]'), 'Free')
  await main.waitForSelector('[data-testid="plan-max-devices"]')
  assert.match(await main.textContent('[data-testid="plan-device-limit"]'), /2 devices/)
  assert.equal(await main.locator('[data-testid="plan-wallet-limit"]').count(), 0)
  for (const [tier, devices] of [['plus', 3], ['pro', 5], ['max', 10]]) {
    assert.match(await main.textContent(`[data-testid="plan-${tier}-devices"]`), new RegExp(`${devices} devices`))
    assert.equal(await main.locator(`[data-testid="plan-${tier}-wallets"]`).count(), 0)
  }
  const statusReads = calls.filter((c) => c.method === 'plan/status').length
  await main.click('[data-testid="plan-refresh"]')
  await waitFor(() => calls.filter((c) => c.method === 'plan/status').length > statusReads)
  assert.equal(latest('plan/catalog').params.mode, 'fresh')
  await finishPlanUsage()
  await finishExecutionUsage()
  // Each part reads on its own: the usage against the plan, the plan cards and the storage packs.
  await main.waitForSelector('[data-testid="usage-channels"]')
  assert.match(await main.textContent('[data-testid="usage-channels"]'), /2\s*\/\s*3/)
  assert.equal(await main.locator('[data-testid="plan-pack-buy"]').isDisabled(), true)
  assert.equal(await main.locator('[data-testid="wallet-quotas-error"]').count(), 0)
  // The relay's notice of an account over its plan is acknowledged once, which starts its export window.
  await main.click('[data-testid="plan-notice-ack"]')
  await waitFor(() => latest('plan/notice_ack'))
  await main.waitForFunction(() => !document.querySelector('[data-testid="plan-notice-ack"]'))
  await main.click('[data-testid="plan-plus-subscribe"]')
  await main.waitForSelector('[data-testid="checkout"] >> text=Starts now, for a year')
  assert.equal(await main.locator('[data-testid="checkout-method"]').count(), 1)
  const finishCancelledQuote = hold('plan/quote')
  const approvalsBeforeCancel = calls.filter((c) => c.method === 'plan/checkout').length
  await main.click('[data-testid="checkout-pay"]')
  await waitFor(() => held.get('plan/quote'))
  await main.locator('[data-testid="checkout"]').getByRole('button', { name: 'Cancel', exact: true }).click()
  await main.waitForSelector('[data-testid="checkout"]', { state: 'detached' })
  await main.click('[data-testid="plan-plus-subscribe"]')
  await main.waitForSelector('[data-testid="checkout-pay"]:enabled')
  await finishCancelledQuote()
  await new Promise((r) => setTimeout(r, 150))
  assert.equal(calls.filter((c) => c.method === 'plan/checkout').length, approvalsBeforeCancel)
  // Remove the abandoned review quote before the four lifecycle fixtures below.
  await main.evaluate((id) => window.dmsg.call('plan/discard', { id }), checkouts.at(-1).id)
  await main.waitForSelector('[data-testid="checkout"]')
  const normalCheckout = methods['plan/checkout']
  let shortBalance = true
  methods['plan/checkout'] = (p) => {
    if (shortBalance) { shortBalance = false; throw { code: 'INSUFFICIENT_FUNDS', message: 'Insufficient funds' } }
    return normalCheckout(p)
  }
  await main.click('[data-testid="checkout-pay"]')
  await main.waitForSelector('[data-testid="checkout-error"]')
  const quoteCount = calls.filter((c) => c.method === 'plan/quote').length
  await main.click('[data-testid="checkout-pay"]')
  await main.waitForSelector('[data-testid="checkout"]', { state: 'detached' })
  assert.equal(calls.filter((c) => c.method === 'plan/quote').length, quoteCount)
  methods['plan/checkout'] = normalCheckout
  await waitFor(() => latest('plan/quote'))
  assert.deepEqual(latest('plan/quote').params, { sku: 'plus', method: 'cash', selection: ledger })
  await approval.waitForSelector('[data-testid="approval-sku"]', { timeout: 20_000 })
  assert.ok((await approval.textContent('[data-testid="approval-amount"]')).includes('5 ICP'))
  await approval.waitForSelector('[data-testid="approve"]')
  await approval.screenshot({ path: join(shots, 'checkout.png') })
  // A payment is approved by holding the button: a click alone decides nothing.
  const beforePaymentClick = calls.filter((c) => c.method === 'approval/respond').length
  await approval.click('[data-testid="approve"]')
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, beforePaymentClick)

  // Paid, the plan shows its term, a renewal from its end, upgrades for the rest of it and storage packs.
  membership = 'plus'
  termEnds = Date.now() + 5 * DAY - 60_000
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="plan-name"] >> text=Plus')
  assert.match(await main.textContent('[data-testid="plan-ends"]'), /5 days left/)
  // A payment just made has the relay read the plan anew.
  assert.ok(calls.some((c) => c.method === 'plan/status' && c.params?.refresh === true))
  await main.screenshot({ path: join(shots, 'plan.png') })
  // Payment follow-up belongs to that page's session. A session boundary
  // must not let the disappearing page refresh the newly selected account.
  const entitlementUpdates = calls.filter((c) => c.method === 'plan/status' && c.params?.refresh === true).length
  const localPlanReads = calls.filter((c) => c.method === 'plan/status' && c.params?.mode === 'swr').length
  emit('session/changed', { state: 'unlocked' })
  await waitFor(() => calls.filter((c) => c.method === 'plan/status' && c.params?.mode === 'swr').length > localPlanReads)
  await main.waitForSelector('[data-testid="plan-name"] >> text=Plus')
  assert.equal(calls.filter((c) => c.method === 'plan/status' && c.params?.refresh === true).length, entitlementUpdates)
  // A renewal through PANDA picks a neuron the payer may act for, whose stake and lock cover the term.
  await main.click('[data-testid="plan-plus-renew"]')
  await main.click('[data-testid="checkout-method"] [data-value="Panda"]')
  await main.waitForSelector('[data-testid="checkout-panda"]')
  await main.waitForSelector('[data-testid="checkout-lock"]')
  assert.match(await main.textContent('[data-testid="checkout-lock"]'), /No earlier than/)
  // A long payer principal wraps inside the dialog instead of widening its body.
  assert.equal(
    await main.evaluate(() => {
      const body = document.querySelector('[data-testid="checkout"] .overflow-y-auto')
      return body ? body.scrollWidth > body.clientWidth + 1 : true
    }),
    false
  )
  assert.equal(await main.locator('[data-testid="checkout-neuron"]').count(), 3)
  assert.equal(await main.locator('[data-testid="checkout-neuron"]').nth(1).isDisabled(), false)
  // A neuron's details are the label around its radio button, which carries the testid.
  assert.match(await main.locator('[data-testid="checkout-neuron"]').nth(1).locator('..').textContent(), /Dissolving/)
  assert.equal(await main.locator('[data-testid="checkout-neuron"]').nth(2).isDisabled(), true)
  assert.match(await main.locator('[data-testid="checkout-neuron"]').nth(2).locator('..').textContent(), /Unlocks before the term ends/)
  await main.locator('[data-testid="checkout-neuron"]').nth(1).click()
  await main.click('[data-testid="checkout-pay"]')
  await waitFor(() => latest('plan/quote').params.method === 'panda')
  assert.deepEqual(latest('plan/quote').params, { sku: 'plus', method: 'panda', selection: '6c'.repeat(32) })
  await approval.waitForSelector('[data-testid="approval-note"] >> text=/current term ends.*neuron must keep/')
  // An upgrade is paid in cash for the rest of the term, and so is a storage pack.
  await main.click('[data-testid="plan-pro-upgrade"]')
  await main.waitForSelector('[data-testid="checkout"] >> text=Upgrade to Pro')
  assert.equal(await main.locator('[data-testid="checkout-method"]').count(), 0)
  await main.click('[data-testid="checkout-pay"]')
  await waitFor(() => latest('plan/quote').params.sku === 'upgrade-pro')
  await main.click('[data-testid="plan-pack-buy"]')
  await main.click('[data-testid="checkout-pay"]')
  await waitFor(() => latest('plan/quote').params.sku === pack)
  assert.equal(latest('plan/quote').params.method, 'cash')
  // The first purchase is refunded within its window, what comes back quoted first.
  await main.click('[data-testid="plan-refund-quote"]')
  await main.waitForSelector('[data-testid="refund-amount"] >> text=4.5 ICP')
  assert.deepEqual(latest('plan/refund_quote').params, { id: '88'.repeat(32) })
  await main.click('[data-testid="refund-confirm"]')
  await waitFor(() => latest('plan/cancel'))
  assert.deepEqual(latest('plan/cancel').params, { id: '88'.repeat(32) })
  await main.waitForSelector('[data-testid="plan-name"] >> text=Free')

  // Apple renews an App Store term: no card offers another renewal, switch or upgrade while it lasts.
  membership = 'appstore'
  await main.focus('[data-testid="plan-refresh"]')
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="plan-name"] >> text=Plus')
  await main.waitForSelector('[data-testid="plan-hero"] >> text=App Store')
  for (const plan of ['plus', 'pro', 'max']) assert.match(await main.textContent(`[data-testid="plan-${plan}-wait"]`), /Renewed through the App Store/)
  assert.equal(await main.locator('[data-testid="plan-cards"] button').count(), 0)
  assert.equal(await main.locator('[data-testid="plan-hero"] >> text=Renewal opens').count(), 0)
  await main.getByText('Refund sent.', { exact: true }).waitFor({ state: 'hidden' })
  {
    const window = await app.browserWindow(main)
    for (const [locale, theme, width, height] of [
      ['en', 'light', 1180, 760], ['zh', 'dark', 760, 540],
      ['fr', 'light', 760, 540], ['ar', 'dark', 760, 540]
    ]) {
      await window.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
      await main.evaluate(async ({ locale, theme }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(theme) }, { locale, theme })
      await main.waitForSelector(`html[lang|="${locale}"]`)
      await main.waitForFunction((dark) => matchMedia('(prefers-color-scheme: dark)').matches === dark, theme === 'dark')
      await main.locator('[data-testid="plan-cards"]').scrollIntoViewIfNeeded()
      assert.ok(await main.locator('[data-testid="plan-cards"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `App Store plan fits ${locale} ${width}`)
      assert.ok(await main.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `App Store plan no window overflow ${locale}`)
      const edgeGap = await main.locator('[data-testid="sidebar"]').evaluate((sidebar) => {
        const nav = sidebar.querySelector('nav').getBoundingClientRect()
        const edge = sidebar.getBoundingClientRect()
        return document.dir === 'rtl' ? nav.left - edge.left : edge.right - nav.right
      })
      assert.ok(edgeGap <= 1, `sidebar scroll area reaches divider in ${locale}: ${edgeGap}px`)
      await main.screenshot({ path: join(shots, `plan-appstore-${locale}-${theme}-${width}.png`), animations: 'disabled' })
      await main.locator('[data-testid="sidebar"]').screenshot({ path: join(shots, `sidebar-${locale}-${theme}-${width}.png`), animations: 'disabled' })
      if (width === 760) {
        for (const tier of ['plus', 'pro', 'max']) {
          const card = main.locator(`[data-testid="plan-${tier}"]`)
          await card.scrollIntoViewIfNeeded()
          assert.ok(await card.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `benefits fit ${tier} ${locale}`)
          await card.screenshot({ path: join(shots, `plan-benefits-${tier}-${locale}-${theme}-${width}.png`), animations: 'disabled' })
        }
      }
    }
    await window.evaluate((window) => window.setContentSize(1180, 760))
    await main.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
    await main.waitForSelector('html[lang="en"]')
    await main.waitForFunction(() => !matchMedia('(prefers-color-scheme: dark)').matches)
  }
  membership = 'free'
  await main.click('[data-testid="plan-refresh"]')
  await main.waitForSelector('[data-testid="plan-name"] >> text=Free')

  // Payments, newest first: each order with its state and only what that state allows.
  checkouts[0].stage = 'accepted'
  checkouts[1].stage = 'accepted'
  orderViews['89'.repeat(32)] = {
    id: '89'.repeat(32),
    method: 'Panda',
    status: 'Checking',
    eligibility: 'Eligible',
    actor: 'aaaaa-aa',
    neuron: '6b'.repeat(32)
  }
  const finishSlowOrder = hold('plan/order', (p) => p?.id === '88'.repeat(32))
  await main.click('[data-testid="plan-tab-payments"]')
  await main.waitForSelector('[data-testid="order"]')
  assert.equal(await main.locator('[data-testid="order"]').count(), 4)
  // One slow historical order leaves local rows and the other order usable.
  await main.waitForSelector('[data-testid="order-advance"]')
  await finishSlowOrder()
  await main.waitForSelector('[data-testid="order-state"] >> text=Cancelled')
  assert.equal(await main.locator('[data-testid="order"]').count(), 4)
  assert.match(await main.locator('[data-testid="order-title"]').first().textContent(), /Storage pack/)
  assert.deepEqual(await main.locator('[data-testid="order-state"]').allTextContents(), ['Quote', 'Quote', 'Checking the neuron', 'Cancelled'])
  await main.click('[data-testid="order-advance"]')
  await waitFor(() => latest('plan/advance'))
  assert.deepEqual(latest('plan/advance').params, { id: '89'.repeat(32), source: 'gui' })
  await main.locator('[data-testid="order-discard"]').first().click()
  await waitFor(() => latest('plan/discard'))
  assert.deepEqual(latest('plan/discard').params, { id: '8b'.repeat(32) })
  await main.waitForFunction(() => document.querySelectorAll('[data-testid="order"]').length === 3)
  // The wallet pays from the login, or from a PEM file the main process picks.
  await main.waitForSelector('[data-testid="payer-source"] >> text=Login')
  assert.equal(await main.locator('[data-testid="wallet-balance"]').count(), 2)
  const payerPem = join(picks, 'develop', 'deploy.pem')
  await answer('__open', payerPem)
  await main.click('[data-testid="payer-pem"]')
  await waitFor(() => latest('payer/use'))
  assert.deepEqual(latest('payer/use').params, { pem: payerPem })
  await main.waitForSelector('[data-testid="payer-source"] >> text=PEM file')
  await main.click('[data-testid="payer-login"]')
  await waitFor(() => calls.filter((c) => c.method === 'payer/use').length === 2)
  assert.deepEqual(latest('payer/use').params, {})
  await main.waitForSelector('[data-testid="payer-source"] >> text=Login')
  await main.screenshot({ path: join(shots, 'plan-payments.png') })

  // Names: this account's own, a name looked up with its price or its owner, and a transfer both accounts approve.
  const finishNameOperations = hold('handle/operations', (p) => p?.refresh !== false)
  await main.click('[data-testid="plan-tab-names"]')
  await main.waitForSelector('[data-testid="name-lookup"]')
  await waitFor(() => calls.some((c) => c.method === 'handle/operations' && c.params?.refresh === false))
  await main.waitForSelector('[data-testid="my-name"] >> text=@Smoke')
  await main.fill('[data-testid="handle-name"]', '_smoke')
  await main.waitForSelector('[data-testid="handle-problem"] >> text=cannot start with _')
  assert.equal(await main.locator('[data-testid="handle-lookup"]').isDisabled(), true)
  await main.fill('[data-testid="handle-name"]', '@Panda123')
  assert.match(await main.textContent('[data-testid="handle-tier"]'), /8 characters cost 100 PANDA/)
  await main.click('[data-testid="handle-lookup"]')
  await main.waitForSelector('[data-testid="handle-price"] >> text=100 PANDA')
  assert.deepEqual(latest('handle/price').params, { name: 'Panda123' })
  assert.match(await main.textContent('[data-testid="handle-state"]'), /@Panda123/)
  await main.click('[data-testid="handle-register"]')
  await waitFor(() => latest('handle/register'))
  assert.deepEqual(latest('handle/register').params, { name: 'Panda123', source: 'gui' })
  await approval.getByTestId('approval-title').getByText('Panda123', { exact: false }).waitFor()
  const nameRegistrations = calls.filter(c => c.method === 'handle/register').length
  await main.getByTestId('plan-tab-payments').click()
  await answer('__open', payerPem)
  await main.getByTestId('payer-pem').click()
  await main.getByTestId('payer-source').getByText('PEM file', { exact: true }).waitFor()
  await main.getByTestId('plan-tab-names').click()
  await main.getByTestId('handle-register').click()
  await waitFor(() => calls.filter(c => c.method === 'handle/register').length === nameRegistrations + 1)
  await main.getByTestId('plan-tab-payments').click()
  await main.getByTestId('payer-login').click()
  await main.getByTestId('payer-source').getByText('Login', { exact: true }).waitFor()
  await main.getByTestId('plan-tab-names').click()
  await main.fill('[data-testid="handle-name"]', 'taken')
  await main.click('[data-testid="handle-lookup"]')
  await main.waitForSelector('[data-testid="handle-message"]')
  await main.fill('[data-testid="handle-name"]', 'PostMaster')
  await main.press('[data-testid="handle-name"]', 'Enter')
  await main.waitForSelector('[data-testid="handle-system-reserved"]')
  await main.waitForSelector('[data-testid="handle-system-reserved-hint"]')
  assert.match(await main.textContent('[data-testid="handle-state"]'), /@postmaster/)
  assert.equal(await main.locator('[data-testid="handle-register"]').count(), 0)
  assert.equal(await main.locator('[data-testid="handle-price"]').count(), 0)
  await formMatrix(app, main, shots, 'name-system-reserved', '[data-testid="handle-state"]')
  await main.fill('[data-testid="handle-name"]', 'oldpanda')
  await main.click('[data-testid="handle-lookup"]')
  await main.waitForSelector('[data-testid="handle-holders"] >> text=panda.fans')
  assert.equal(await main.locator('[data-testid="handle-claim"]').count(), 0)
  assert.equal(await main.locator('[data-testid="handle-bind"]').count(), 1)
  // Binding keeps the holder's credential: claim without changing the
  // current login or looking the name up again.
  legacyHolderBound = true
  legacyHolderCredential = true
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="handle-claim"]')
  assert.equal(await main.locator('[data-testid="handle-bind"]').count(), 0)
  const beforeClaimLogins = calls.filter((c) => c.method === 'session/login').length
  await main.click('[data-testid="handle-claim"]')
  await waitFor(() => latest('handle/claim'))
  assert.deepEqual(latest('handle/claim').params, { name: 'oldpanda', source: 'gui' })
  await approval.waitForSelector('[data-testid="approval-title"] >> text=oldpanda')
  assert.equal(calls.filter((c) => c.method === 'session/login').length, beforeClaimLogins)
  await main.screenshot({ path: join(shots, 'name-bound-holder.png') })
  // When that credential has expired, the binding is still recognized.
  // A fresh holder login restores claiming without another binding.
  legacyHolderCredential = false
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="handle-login-claim"]')
  await main.waitForSelector('[data-testid="handle-holders"] >> text=already bound')
  assert.equal(await main.locator('[data-testid="handle-bind"]').count(), 0)
  assert.equal(await main.locator('[data-testid="handle-claim"]').count(), 0)
  const claims = calls.filter((c) => c.method === 'handle/claim').length
  await main.click('[data-testid="handle-login-claim"]')
  await main.waitForSelector('[data-testid="login-steps"][data-phase="browser"]')
  assert.deepEqual(latest('session/login').params, { origin: 'https://panda.fans', bind: false, action: 'login', source: 'gui' })
  legacyHolderLoggedIn = true
  loginResult = { pending: false, checking: false, done: true, error: null, approval: null }
  emit('session/changed', { state: 'unlocked' })
  emit('login/changed', null)
  await main.waitForSelector('[data-testid="login-dialog"]', { state: 'detached' })
  // A new login clears the previous session's forms; the bound holder can
  // claim after looking up the public name again, without another binding.
  await main.click('[data-testid="plan-tab-names"]')
  await main.fill('[data-testid="handle-name"]', 'oldpanda')
  await main.click('[data-testid="handle-lookup"]')
  await main.waitForSelector('[data-testid="handle-claim"]')
  assert.equal(await main.locator('[data-testid="handle-login-claim"]').count(), 0)
  await main.click('[data-testid="handle-claim"]')
  await waitFor(() => calls.filter((c) => c.method === 'handle/claim').length > claims)
  assert.deepEqual(latest('handle/claim').params, { name: 'oldpanda', source: 'gui' })
  await approval.waitForSelector('[data-testid="approval-title"] >> text=oldpanda')
  // A completed claim refreshes ownership; even a bound holder cannot
  // claim a quarantined name.
  legacyNameClaimed = true
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="handle-yours"]')
  assert.equal(await main.locator('[data-testid="handle-claim"]').count(), 0)
  await main.fill('[data-testid="handle-name"]', 'heldpanda')
  await main.click('[data-testid="handle-lookup"]')
  await main.waitForSelector('[data-testid="handle-quarantined"]')
  assert.equal(await main.locator('[data-testid="handle-claim"]').count(), 0)
  assert.equal(await main.locator('[data-testid="handle-login-claim"]').count(), 0)
  legacyHolderBound = false
  legacyHolderLoggedIn = false
  await app.evaluate(() => { globalThis.__opened = [] })
  await main.click('[data-testid="name-transfer"]')
  await main.fill('[data-testid="transfer-target"]', peer)
  await main.click('[data-testid="transfer-offer"]')
  await main.getByTestId('transfer-token-details').getByRole('button').click()
  await main.waitForSelector(`[data-testid="transfer-token"] >> text=${transferToken}`)
  assert.deepEqual(latest('handle/transfer').params, { name: 'Smoke', target: peer })
  await main.click('[data-testid="transfer-done"]')
  await main.waitForSelector('[data-testid="name-state"] >> text=Waiting for the target')
  await finishNameOperations()
  const finishLatestNames = hold('handle/operations', (p) => p?.refresh !== false)
  await waitFor(() => held.get('handle/operations'))
  assert.equal(await main.locator('[data-testid="name-operation"]').count(), 1, 'an old remote list must not erase a new local transfer')
  await finishLatestNames()
  // Once the target accepted, the owner completes it within ten minutes, in a held approval.
  nameOps[0].accepted_until_ms = Date.now() + 600_000
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="name-complete"]')
  await main.click('[data-testid="name-complete"]')
  await waitFor(() => latest('handle/transfer_commit'))
  assert.deepEqual(latest('handle/transfer_commit').params, { id: 'b8'.repeat(32), source: 'gui' })
  await approval.waitForSelector('[data-testid="approval-note"] >> text=moves to the target account at once')
  await main.click('[data-testid="name-forget"]')
  await main.getByTestId('name-remove-dialog-confirm').click()
  await waitFor(() => latest('handle/forget'))
  assert.deepEqual(latest('handle/forget').params, { id: 'b8'.repeat(32) })
  await main.waitForSelector('text=No name operations yet.')
  // A transfer link opens the accept dialog with its token; accepting is an approval too.
  await app.evaluate(({ app }, url) => app.emit('open-url', { preventDefault() {} }, url), `dmsg://handle/accept#${incomingToken}`)
  await main.waitForSelector('[data-testid="accept-token"]')
  assert.equal(await main.inputValue('[data-testid="accept-token"]'), incomingToken)
  await app.evaluate(({ app }) => app.focus({ steal: true }))
  await (await app.browserWindow(main)).evaluate((window) => { window.show(); window.focus() })
  await settled(main, '[data-testid="accept"]')
  await main.click('[data-testid="accept-continue"]')
  await waitFor(() => latest('handle/accept'))
  assert.deepEqual(latest('handle/accept').params, { token: incomingToken, source: 'gui' })
  await approval.waitForSelector('[data-testid="approval-note"] >> text=within ten minutes')
  // Once accepted, the receiver waits for the owner and can tell them in a conversation.
  nameOps = [{ id: 'b9'.repeat(32), name: 'gift', action: 'AcceptTransfer', caller: account, caller_role: 'login', total: null, fee: null, most: null, from: peer, to: account, phase: 'accepted', expired: false, until_ms: Date.now() + 600_000, created_at_ms: Date.now() }]
  emit('approval/changed', {})
  await main.waitForSelector('[data-testid="name-waiting"]')
  await main.screenshot({ path: join(shots, 'plan-names.png') })
  await main.click('[data-testid="name-tell-owner"]')
  await main.waitForSelector('[data-testid="channel-new-dialog"]')
  assert.match(await main.evaluate(() => location.hash), /^#\/channels/)
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="channel-new-dialog"]', { state: 'detached' })

  // An account with neither wallets nor pending deposits does not show the
  // multisig wallet sidebar entry; one that holds a wallet or deposit does.
  {
    const prevEnabled = wallets.state.enabled
    const savedDeposits = deposits.splice(0, deposits.length)
    wallets.state.enabled = false
    emit('wallet/changed')
    await main.locator('[data-testid="sidebar-wallet"]').waitFor({ state: 'detached' })
    deposits.push(...savedDeposits)
    wallets.state.enabled = prevEnabled
    emit('wallet/changed')
    await main.locator('[data-testid="sidebar-wallet"]').waitFor({ state: 'visible' })
  }

  // An activation payment that created no wallet goes back to the payer at
  // once, without an approval; an unused quote's waits for its expiry.
  const finishWalletDeposits = hold('wallet/deposits')
  const finishFirstProposals = WALLET_CREATION_PAUSED ? hold('wallet/queue') : null
  if (WALLET_CREATION_PAUSED) wallets.state.enabled = true
  await main.click('nav >> text=Multisig wallets')
  await waitFor(() => held.get('wallet/deposits'))
  if (WALLET_CREATION_PAUSED) {
    // Main wallet details are independent of deposits and the proposal list.
    await main.waitForSelector('[data-testid="wallet-cycles"]')
    await waitFor(() => held.get('wallet/queue'))
    assert.equal(await main.locator('[data-testid="wallet-loading"]').count(), 0)
    await finishFirstProposals()
  }
  await finishWalletDeposits()
  await main.waitForSelector('[data-testid="wallet-deposits"]')
  assert.equal(await main.locator('[data-testid="wallet-deposit"]').count(), 2)
  assert.equal(await main.locator('[data-testid="wallet-refund"]').count(), 1)
  assert.match(await main.textContent('[data-testid="wallet-deposits"]'), /9\.9999 ICP to return[\s\S]*Creation failed[\s\S]*Refundable after/)
  await main.locator('[data-testid="wallet-deposits"]').screenshot({ path: join(shots, 'wallet-deposits.png') })
  const aborts = () => calls.filter((c) => c.method === 'wallet/activation_abort').length
  await main.getByTestId('wallet-abort').click()
  await main.getByTestId('wallet-abort-dialog').waitFor()
  await main.waitForFunction(() => document.activeElement?.getAttribute('data-testid') === 'wallet-abort-cancel')
  await main.keyboard.press('Escape')
  await main.getByTestId('wallet-abort-dialog').waitFor({ state: 'detached' })
  assert.equal(aborts(), 0)
  await main.getByTestId('wallet-abort').click()
  await main.getByTestId('wallet-abort-confirm').click()
  await waitFor(() => aborts() === 1)
  await main.getByTestId('wallet-abort-confirm').waitFor({ state: 'visible' })
  await main.waitForFunction(() => !document.querySelector('[data-testid="wallet-abort-confirm"]').disabled)
  await formMatrix(app, main, shots, 'abort', '[data-testid="wallet-abort-dialog"]')
  const releaseAbort = hold('wallet/activation_abort')
  await main.getByTestId('wallet-abort-confirm').click()
  await waitFor(() => held.get('wallet/activation_abort'))
  assert.equal(await main.getByTestId('wallet-abort-confirm').isDisabled(), true)
  await main.keyboard.press('Escape')
  assert.equal(await main.getByTestId('wallet-abort-dialog').isVisible(), true)
  await releaseAbort()
  await main.getByTestId('wallet-abort-dialog').waitFor({ state: 'detached' })
  assert.equal(latest('wallet/activation_abort').params.quote, 'b2'.repeat(32))

  const requested = requests.size
  const depositReadsBeforeRefund = calls.filter((c) => c.method === 'wallet/deposits').length
  await main.click('[data-testid="wallet-refund"]')
  await waitFor(() => latest('wallet/refund'))
  assert.deepEqual(latest('wallet/refund').params, { quote: 'b1'.repeat(32) })
  await main.waitForSelector(`text=Refunded to ${payer} in block 42`)
  await waitFor(() => calls.filter((c) => c.method === 'wallet/deposits').length > depositReadsBeforeRefund)
  await main.waitForFunction(() => document.querySelectorAll('[data-testid="wallet-deposit"]').length === 1)
  assert.equal(await main.locator('[data-testid="wallet-refund"]').count(), 0)
  assert.equal(requests.size, requested)

  if (WALLET_CREATION_PAUSED) {
    await main.waitForSelector('[data-testid="wallet-creation-paused"]')
    assert.match(await main.textContent('[data-testid="wallet-creation-paused"]'), /being redesigned/)
    assert.equal(await main.locator('[data-testid="wallet-new-form"], [data-testid="wallet-quote"]').count(), 0)
    for (const method of ['wallet/create', 'wallet/quote', 'wallet/quote_preview']) {
      assert.equal(calls.some((c) => c.method === method), false)
      await assert.rejects(main.evaluate((method) => window.dmsg.call(method, {}), method), /FORBIDDEN/)
      assert.equal(calls.some((c) => c.method === method), false, 'blocked before reaching the daemon')
    }
    await main.locator('[data-testid="wallet-view"]').screenshot({ path: join(shots, 'wallet-creation-paused.png') })
    wallets.state.enabled = true
    emit('wallet/changed')
  } else {
    // A plan with no wallet left is shown, not raised as an error: the preview
    // names the plan and opens Plans, and no create action starts.
    await main.click('[data-testid="wallet-quote"]')
    await main.waitForSelector('[data-testid="wallet-quote-line"]')
    const quoteLine = await main.textContent('[data-testid="wallet-quote-line"]')
    assert.match(quoteLine, /0 left on Free/)
    assert.match(quoteLine, /Your plan cannot create a multisig wallet/)
    assert.equal(await main.locator('[data-testid="wallet-create"]').count(), 0)
    await waitFor(() => latest('wallet/quote_preview'))

    // A plan with room opens the form: the creator is an Admin, a member is
    // chosen with a role and label instead of typed as a line of text, and a
    // threshold may ask only for approvers the wallet has.
    walletPreview = { ...walletPreview, plan: 'Max', remaining: 10, price_e8s: '200000000', ledger_fee_e8s: '10000' }
    await main.click('[data-testid="wallet-quote"]')
    await main.waitForSelector('[data-testid="wallet-new-form"]')
    assert.match(await main.textContent('[data-testid="wallet-quote-line"]'), /2\.0001/)
    assert.match(await main.textContent('[data-testid="wallet-quote-line"]'), /10 left on Max/)
    assert.match(await main.textContent('[data-testid="wallet-creator"]'), /You[\s\S]*Admin/)
    assert.equal(await main.locator('[data-testid="wallet-member"]').count(), 1)
    await main.fill('[data-testid="wallet-name"]', 'Smoke team')
    await main.fill('[data-testid="wallet-member-id"]', peer)
    await main.fill('[data-testid="wallet-member-label"]', 'Peer')
    // A new member is an Approver, so spending may ask for two people but changes for one.
    assert.equal(await main.textContent('[data-testid="wallet-approvals"]'), '1')
    assert.equal(await main.isDisabled('[data-testid="wallet-admin-approvals-inc"]'), true)
    await main.click('[data-testid="wallet-approvals-inc"]')
    assert.equal(await main.textContent('[data-testid="wallet-approvals"]'), '2')
    // An Admin approves changes too, so both limits grow.
    await choose(main, 'wallet-member-role', 'admin')
    assert.equal(await main.isDisabled('[data-testid="wallet-admin-approvals-inc"]'), false)
    await main.click('[data-testid="wallet-admin-approvals-inc"]')
    assert.equal(await main.textContent('[data-testid="wallet-admin-approvals"]'), '2')
    await main.locator('[data-testid="wallet-new"]').screenshot({ path: join(shots, 'wallet-new.png') })
    // A role that no longer approves pulls both thresholds back to the creator alone.
    await choose(main, 'wallet-member-role', 'viewer')
    assert.equal(await main.textContent('[data-testid="wallet-approvals"]'), '1')
    assert.equal(await main.textContent('[data-testid="wallet-admin-approvals"]'), '1')
    // A member named twice is refused before the hub is asked; removing the
    // row makes the draft createable again.
    await main.click('[data-testid="wallet-member-add"]')
    assert.equal(await main.locator('[data-testid="wallet-member"]').count(), 2)
    await main.locator('[data-testid="wallet-member-id"]').nth(1).fill(peer)
    await main.waitForSelector('[data-testid="wallet-member-error"]')
    assert.match(await main.locator('[data-testid="wallet-member-error"]').first().textContent(), /already listed/)
    assert.equal(await main.isDisabled('[data-testid="wallet-create"]'), true)
    await main.locator('[data-testid="wallet-member-remove"]').nth(1).click()
    assert.equal(await main.isDisabled('[data-testid="wallet-create"]'), false)
    // Cancel clears the draft and returns to the price panel.
    await main.click('[data-testid="wallet-create-cancel"]')
    await main.waitForSelector('[data-testid="wallet-new-form"]', { state: 'detached' })

    // A completed approval can still need installation; only a ready wallet clears the notice.
    await main.click('[data-testid="wallet-quote"]')
    await main.fill('[data-testid="wallet-name"]', 'Smoke team')
    await main.click('[data-testid="wallet-create"]')
    await main.waitForSelector('[data-testid="wallet-pending"]')
    await approval.waitForSelector('[data-testid="approval-wallet"]')
    wallets.state.creation.state = 'done'
    wallets.state.activation = 'installing'
    emit('approval/changed')
    await main.waitForSelector('[data-testid="wallet-pending"] >> text=Installing wallet code')
    assert.equal(await main.locator('[data-testid="wallet-pending"]').getByRole('button', { name: 'Open approval request' }).count(), 0)
    assert.equal(await main.locator('[data-testid="wallet-pending"]').getByRole('button', { name: 'Continue', exact: true }).count(), 1)
    wallets.state.enabled=true
    wallets.state.activation = 'ready'
    // Installation can finish without another local approval event; progress polling must notice it.
    await main.waitForSelector('[data-testid="wallet-pending"]', { state: 'detached' })
  }
  await main.waitForSelector('[data-testid="wallet-tab-overview"]')
  assert.match((await main.textContent('[data-testid="wallet-cycles"]')).trim(), /1\.99 T/)

  // An automatic refresh keeps the overview in place while its response is pending.
  const cyclesPosition = await main.locator('[data-testid="wallet-cycles"]').boundingBox()
  const finishRefresh = hold('wallet/show')
  emit('wallet/changed')
  await waitFor(() => held.get('wallet/show'))
  const walletRefreshes = calls.filter((c) => c.method === 'wallet/show').length
  for (let i = 0; i < 6; i++) emit('wallet/changed')
  await new Promise((r) => setTimeout(r, 150))
  assert.equal(calls.filter((c) => c.method === 'wallet/show').length, walletRefreshes)
  assert.equal(await main.locator('[data-testid="wallet-loading"]').count(), 0)
  assert.deepEqual(await main.locator('[data-testid="wallet-cycles"]').boundingBox(), cyclesPosition)
  await finishRefresh()
  const finishVersions = hold('wallet/versions')
  await main.click('[data-testid="wallet-tab-team"]')
  await main.click('[data-testid="wallet-tab-settings"]')
  await waitFor(() => held.get('wallet/versions'))
  await main.waitForFunction(() => [...document.querySelectorAll('input[type="url"]')].some((input) => input.value === 'https://example.test/btc'))
  await finishVersions()
  await main.waitForSelector('[data-testid="wallet-health-cycles"] >> text=2.00 T')
  await main.getByRole('button', { name: 'Read canister health', exact: true }).click()
  await main.waitForSelector('[data-testid="wallet-health-cycles"] >> text=2.00 T')
  await main.click('[data-testid="wallet-tab-overview"]')

  if (WALLET_CREATION_PAUSED) {
    assert.equal(await main.isDisabled('[data-testid="wallet-new-button"]'), true)
    await main.waitForSelector('[data-testid="wallet-creation-paused"]')
  } else {
    // Dismissing a notice does not cancel the request or let a late activation reply restore it.
    await main.getByRole('button', { name: 'Create wallet', exact: true }).click()
    await main.fill('[data-testid="wallet-name"]', 'Another team')
    const finishActivation = hold('wallet/activation')
    await main.click('[data-testid="wallet-create"]')
    await waitFor(() => held.get('wallet/activation'))
    await main.locator('[data-testid="wallet-pending"]').getByRole('button', { name: 'Close', exact: true }).click()
    await finishActivation()
    emit('approval/changed')
    assert.equal(wallets.state.creation.state, 'awaiting_user')
    await main.waitForSelector('[data-testid="wallet-pending"]', { state: 'detached' })

  }

  // A populated wallet: exact amounts, full approvals, permissions and older pages.
  await main.click('[data-testid="wallet-tab-proposals"]')
  await main.waitForFunction(()=>document.querySelectorAll('[data-testid="wallet-proposal"]').length===3)
  assert.equal(await main.locator('[data-testid="wallet-pending"]').count(), 0)
  await main.getByRole('button',{name:'History',exact:true}).click()
  await main.waitForFunction(()=>document.querySelector('[data-testid="wallet-history"]')?.textContent.includes('#1'))
  assert.equal(await main.locator('[data-testid="wallet-history"] button').filter({hasText:'#'}).count(),55)
  await main.getByRole('button',{name:'Wallet tasks',exact:true}).click()
  await main.locator('[data-testid="wallet-proposal"]').first().getByRole('button',{name:'Details',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  assert.match(await main.textContent('[data-testid="wallet-proposal-detail"]'),/Publicly readable/)
  assert.match(await main.textContent('[data-testid="wallet-proposal-detail"]'),/Spending approvals/)
  wallets.state.readinessError = true
  await main.locator('[data-testid="wallet-proposal-detail"]').getByRole('button',{name:'Approve',exact:true}).click()
  await approval.waitForSelector('[data-testid="wallet-intent"]')
  assert.match(await approval.textContent('[data-testid="wallet-intent"]'),/Publicly readable/)
  assert.match(await approval.textContent('[data-testid="wallet-intent"]'),/Yes/)
  // Recover a transient preflight failure in the same approval window.
  await approval.waitForSelector('[data-testid="approval-wallet-retry"]')
  assert.equal(await approval.isDisabled('[data-testid="approve"]'), true)
  wallets.state.readinessError = false
  await approval.click('[data-testid="approval-wallet-retry"]')
  await approval.waitForSelector('[data-testid="approve"]:not([disabled])')
  // Permission changes refresh readiness along with the request.
  wallets.state.blockers = ['WALLET_APPROVE_REQUIRED']
  emit('approval/changed')
  await approval.getByTestId('approval-blockers').getByText('Enable “Create and approve wallet proposals” for this device in Settings → Devices.', { exact: true }).waitFor()
  assert.equal(await approval.isDisabled('[data-testid="approve"]'), true)
  wallets.state.blockers = []
  emit('approval/changed')
  await approval.waitForSelector('[data-testid="approve"]:not([disabled])')
  await main.keyboard.press('Escape')
  wallets.state.role='Viewer'
  emit('wallet/changed')
  await main.waitForFunction(()=>document.querySelector('[data-testid="wallet-identity"]')?.textContent.includes('Viewer'))
  await main.locator('[data-testid="wallet-proposal"]').nth(1).getByRole('button',{name:'Details',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  assert.equal(await main.locator('[data-testid="wallet-proposal-detail"]').getByRole('button',{name:'Execute',exact:true}).count(),0)
  await settled(main, '[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]', { state: 'detached' })
  wallets.state.role='Admin'
  emit('wallet/changed')
  await main.waitForFunction(()=>document.querySelector('[data-testid="wallet-identity"]')?.textContent.includes('Administrator'))
  // A collected replacement executes its existing plan while the proposal
  // is still Broadcast; it does not prepare yet another plan.
  const replacement = wallets.proposals.find((p) => p.id === 54)
  const originalProposal = structuredClone(replacement)
  Object.assign(replacement, {
    status: 'Broadcast', plans: 2, signed: [{ plan: 1, txid: 'old' }],
    intent: { ...replacement.intent, from: 2, asset: { asset: 'ETH', key: 'evm:1', chain_id: 1, decimals: 18 } }
  })
  wallets.state.replacement = true
  emit('wallet/changed')
  await main.locator('[data-testid="wallet-proposal"]').nth(1).getByRole('button',{name:'Details',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-cosign-collection"]')
  await main.locator('[data-testid="wallet-cosign-collection"]').getByRole('button',{name:'Execute with signatures',exact:true}).click()
  await waitFor(() => wallets.state.executed)
  assert.equal(wallets.state.executed.proposal, 54)
  assert.equal(wallets.state.executed.plan, 2)
  await main.keyboard.press('Escape')
  wallets.state.replacement = false
  Object.assign(replacement, originalProposal)
  emit('wallet/changed')
  await main.click('[data-testid="wallet-tab-team"]')
  await main.getByRole('button',{name:'Change policy',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-policy-editor"]')
  await main.locator('[data-testid="wallet-manage"]').getByLabel('Spending approvals',{exact:true}).fill('1')
  await main.click('[data-testid="wallet-manage-submit"]')
  await waitFor(()=>wallets.state.changed?.change.kind==='policy')
  assert.equal(wallets.state.changed.change.policy.version,2)
  assert.deepEqual(wallets.state.changed.change.policy.spendable_assets,['icp','evm:1'])
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  await main.click('[data-testid="wallet-tab-team"]')
  await main.getByRole('button',{name:'Invite member',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-edit-member-id"]')
  await main.fill('[data-testid="wallet-edit-member-id"]',peer)
  await main.click('[data-testid="wallet-manage-submit"]')
  await waitFor(()=>wallets.state.changed?.change.kind==='member')
  assert.equal(wallets.state.changed.change.id,peer)
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  await main.click('[data-testid="wallet-tab-proposals"]')
  await main.click('[data-testid="wallet-tab-activity"]')
  await main.getByRole('button',{name:'Verify audit',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-audit"]')
  assert.match(await main.textContent('[data-testid="wallet-audit"]'),/1/)
  await main.click('[data-testid="wallet-tab-assets"]')
  // Assets starts its own read. Hold the manual refresh only after that read settles.
  await main.locator('[data-testid="wallet-tab-assets"][aria-current="page"]').waitFor()
  await main.locator('[data-testid="wallet-balances"][aria-busy="false"]').waitFor()
  const finishBalances = hold('wallet/balances')
  await main.getByTestId('wallet-balances').getByRole('button', {name:/Refresh/}).click()
  await waitFor(() => held.get('wallet/balances'))
  assert.equal(await main.isDisabled('[data-testid="wallet-select"]'), false)
  await main.click('[data-testid="wallet-tab-team"]')
  await main.click('[data-testid="wallet-tab-assets"]')
  await finishBalances()
  await main.waitForSelector('text=123.456789 ICP')
  await main.screenshot({path:join(shots,'wallet-assets.png')})
  await main.click('[data-testid="wallet-tab-overview"]')
  assert.equal(await main.locator('[data-testid="wallet-transfer"]').count(), 0, 'overview leaves room for proposals and assets')
  await main.click('[data-testid="wallet-transfer-open"]')
  await main.fill('[data-testid="wallet-to"]',wallets.b)
  await main.fill('[data-testid="wallet-amount"]','1.00000001')
  // Closing a draft neither sends it nor loses the fields; both close paths return to its trigger.
  await main.locator('[data-testid="wallet-transfer-dialog"] [data-testid="dialog-close"]').click()
  await main.waitForSelector('[data-testid="wallet-transfer-dialog"]', {state:'detached'})
  assert.equal(latest('wallet/transfer'), undefined)
  await main.click('[data-testid="wallet-transfer-open"]')
  assert.equal(await main.inputValue('[data-testid="wallet-to"]'),wallets.b)
  assert.equal(await main.inputValue('[data-testid="wallet-amount"]'),'1.00000001')
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="wallet-transfer-dialog"]', {state:'detached'})
  await main.waitForFunction(() => document.activeElement?.getAttribute('data-testid') === 'wallet-transfer-open')
  await main.click('[data-testid="wallet-transfer-open"]')
  const finishTransferPreview = hold('wallet/preview')
  await main.click('[data-testid="wallet-estimate"]')
  await waitFor(() => held.get('wallet/preview'))
  assert.equal(await main.isDisabled('[data-testid="wallet-transfer-dialog"] [data-testid="dialog-close"]'),true)
  await main.keyboard.press('Escape')
  assert.equal(await main.locator('[data-testid="wallet-transfer-dialog"]').count(),1)
  await finishTransferPreview()
  await main.waitForSelector('[data-testid="wallet-transfer-preview"]')
  await main.screenshot({path:join(shots,'wallet-transfer-dialog.png')})
  assert.equal(latest('wallet/preview').params.draft.outputs[0].amount,'100000001')
  await main.getByRole('button',{name:'Edit payment',exact:true}).click()
  await main.fill('[data-testid="wallet-amount"]','2')
  assert.equal(await main.locator('[data-testid="wallet-send"]').count(),0,'editing invalidates review')
  await main.click('[data-testid="wallet-estimate"]')
  await main.waitForSelector('[data-testid="wallet-send"]')
  await main.click('[data-testid="wallet-send"]')
  await waitFor(()=>wallets.state.transfer)
  assert.equal(wallets.state.transfer.draft.outputs[0].amount,'200000000')
  assert.equal(wallets.state.transfer.draft.max_fee,'12000')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  wallets.state.frozen=true
  emit('wallet/changed')
  await main.getByRole('button',{name:'Propose unfreezing',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-manage"]')
  await main.click('[data-testid="wallet-manage-submit"]')
  await waitFor(()=>wallets.state.changed?.change.kind==='unfreeze')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  wallets.state.frozen=false
  // Late B replies cannot replace A, even when navigation changes before they arrive.
  held.set('wallet/show',null)
  await main.evaluate((id)=>location.hash=`/wallet/${id}`,wallets.b)
  await waitFor(()=>typeof held.get('wallet/show')==='function')
  await main.waitForSelector('[data-testid="wallet-loading"]')
  const lateWallet=held.get('wallet/show')
  held.delete('wallet/show')
  await main.evaluate((id)=>location.hash=`/wallet/${id}`,wallets.a)
  await main.waitForFunction((id)=>document.querySelector('[data-testid="wallet-identity"]')?.textContent.includes(id),wallets.a)
  lateWallet()
  await main.waitForTimeout(150)
  assert.match(await main.textContent('[data-testid="wallet-identity"]'),new RegExp(wallets.a))
  // Send is also available outside Overview/Assets. A newly selected wallet
  // must load token precision and saved recipients when its dialog opens.
  await main.click('[data-testid="wallet-tab-team"]')
  await choose(main, 'wallet-select', wallets.b)
  await main.waitForFunction((id) => document.querySelector('[data-testid="wallet-identity"]')?.textContent.includes(id), wallets.b)
  const finishTransferAssets = hold('wallet/assets')
  const finishTransferBook = hold('wallet/book')
  await main.click('[data-testid="wallet-transfer-open"]')
  await waitFor(() => held.get('wallet/assets') && held.get('wallet/book'))
  await finishTransferAssets()
  await finishTransferBook()
  await main.getByRole('button', { name: 'Address book', exact: true }).click()
  await main.getByRole('menuitemradio', { name: `Test recipient · ${wallets.a}`, exact: true }).click()
  assert.equal(await main.inputValue('[data-testid="wallet-to"]'), wallets.a)
  await main.waitForFunction(() => document.querySelector('[data-testid="wallet-transfer"]')?.textContent.includes('TST'))
  await main.fill('[data-testid="wallet-amount"]', '1.000001')
  await main.click('[data-testid="wallet-estimate"]')
  await main.waitForSelector('[data-testid="wallet-transfer-preview"]')
  assert.equal(latest('wallet/preview').params.draft.outputs[0].amount, '1000001')
  assert.match(await main.textContent('[data-testid="wallet-transfer-preview"]'), /0\.012 TST/)
  await main.getByRole('button',{name:'Edit payment',exact:true}).click()
  await main.click('[data-testid="wallet-estimate"]')
  await main.waitForSelector('[data-testid="wallet-transfer-preview"]')
  assert.equal(latest('wallet/preview').params.draft.max_fee, null, 'a new estimate may update an automatic fee')
  await main.screenshot({ path: join(shots, 'wallet-token-transfer.png') })
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="wallet-transfer-dialog"]', { state: 'detached' })
  await choose(main, 'wallet-select', wallets.a)
  await main.waitForFunction((id) => document.querySelector('[data-testid="wallet-identity"]')?.textContent.includes(id), wallets.a)
  await main.click('[data-testid="wallet-tab-overview"]')
  await main.screenshot({path:join(shots,'wallet-overview.png')})
  // Optional visual coverage for shared layout changes, in the isolated test profile.
  if (process.env.DMSG_DESKTOP_VISUAL_MATRIX === '1') {
    const window = await app.browserWindow(main)
    const cases = [
      ['zh', 'light', 1180, 760], ['zh', 'dark', 1180, 760],
      ['en', 'light', 760, 540], ['ar', 'light', 760, 540],
      ['fr', 'dark', 1180, 760], ['ru', 'dark', 760, 540],
      ['es', 'light', 1600, 960], ['zh', 'dark', 760, 540]
    ]
    for (const [locale, appearance, width, height] of cases) {
      await window.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
      await main.evaluate(async ({ locale, appearance }) => {
        await window.dmsg.setLocale(locale)
        await window.dmsg.setAppearance(appearance)
      }, { locale, appearance })
      await main.waitForSelector(`html[lang|="${locale}"]`)
      await main.waitForFunction((dark) => matchMedia('(prefers-color-scheme: dark)').matches === dark, appearance === 'dark')
      const suffix = `${locale}-${appearance}-${width}`
      assert.ok(await main.locator('[data-testid="wallet-view"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `wallet fits ${suffix}`)
      assert.ok((await main.locator('[data-testid="wallet-list"]').boundingBox()).width >= 200, `wallet identity remains readable ${suffix}`)
      assert.ok(await main.locator('[data-testid="wallet-balances"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `wallet overview remains visible ${suffix}`)
      await main.screenshot({path:join(shots,`ui-wallet-${suffix}.png`)})
      await main.click('[data-testid="wallet-transfer-open"]')
      await main.waitForSelector('[data-testid="wallet-transfer-dialog"]')
      await settled(main, '[data-testid="wallet-transfer-dialog"]')
      assert.ok(await main.locator('[data-testid="wallet-transfer-dialog"]').evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `transfer fits ${suffix}`)
      await main.screenshot({path:join(shots,`ui-transfer-${suffix}.png`)})
      await main.locator('[data-testid="wallet-transfer-dialog"] [data-testid="dialog-close"]').click()
      await main.waitForSelector('[data-testid="wallet-transfer-dialog"]', {state:'detached'})
    }
    await window.evaluate((window) => window.setContentSize(1180, 760))
    await main.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
    await main.waitForSelector('html[lang="en"]')
  }
  // Cosigning setup separates empty selection, registration, binding and explicit removal.
  await main.click('[data-testid="wallet-tab-assets"]')
  const openCosign = () => main.locator('[data-testid="wallet-address-1"]').getByRole('button', {name:'Set address cosigners', exact:true}).click()
  await openCosign()
  await main.waitForSelector('[data-testid="wallet-manage"]')
  assert.equal(await main.isDisabled('[data-testid="wallet-manage-submit"]'), true)
  assert.match(await main.textContent('[data-testid="wallet-manage"]'), /Create a local key/)
  wallets.state.localKeys = [{label:'Alice key', public_key:'02'+'11'.repeat(32), hardware:true, backend:'secure-enclave'}]
  await main.locator('[data-testid="wallet-manage"]').getByRole('button', {name:'Operations', exact:true}).click()
  await main.getByRole('button', {name:'Register key', exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-proposal-detail"] [data-testid="wallet-intent"]')
  assert.equal(wallets.state.changed.change.kind, 'cosigner')
  assert.match(await main.textContent('[data-testid="wallet-proposal-detail"]'), /Alice key/)
  await main.keyboard.press('Escape')
  wallets.state.cosigners = [
    {id:1, member:account, ...wallets.state.localKeys[0]},
    {id:2, member:peer, label:'Bob key', public_key:'03'+'22'.repeat(32), hardware:false}
  ]
  emit('wallet/changed')
  await main.click('[data-testid="wallet-tab-assets"]')
  await openCosign()
  await main.getByRole('checkbox', {name:/Alice key/}).check()
  await main.click('[data-testid="wallet-manage-submit"]')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"] [data-testid="wallet-cosign-policy"]')
  assert.deepEqual(wallets.state.changed.change.cosign, {cosigners:[1], threshold:1})
  assert.match(await main.textContent('[data-testid="wallet-proposal-detail"]'), /Alice key/)
  await main.keyboard.press('Escape')
  wallets.state.btcCosign = {threshold:2, cosigners:[1,2]}
  emit('wallet/changed')
  await main.click('[data-testid="wallet-tab-assets"]')
  await main.waitForSelector('[data-testid="wallet-address-1"] >> text=Cosigning 2/2')
  await openCosign()
  assert.equal(await main.isDisabled('[data-testid="wallet-manage-submit"]'), true, 'unchanged policy is not a proposal')
  await main.getByRole('checkbox', {name:'Remove address cosigning', exact:true}).check()
  await main.click('[data-testid="wallet-manage-submit"]')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"] [data-testid="wallet-cosign-policy"]')
  assert.equal(wallets.state.changed.change.cosign, null)
  const policies = main.locator('[data-testid="wallet-proposal-detail"] [data-testid="wallet-cosign-policy"]')
  assert.match(await policies.first().textContent(), /2 \/ 2[\s\S]*Alice key[\s\S]*Bob key/)
  assert.match(await policies.last().textContent(), /Cosigning disabled/)
  await main.locator('[data-testid="wallet-proposal-detail"]').screenshot({path:join(shots,'wallet-cosign-removal.png')})
  // A remote change reaches the open dialog through a normal parent refresh.
  const removal = wallets.proposals[0]
  removal.status = 'Delayed'; removal.ready_at = Date.now()+86400000
  const collectionReads = calls.filter((c)=>c.method==='wallet/cosign_status').length
  await main.evaluate(()=>window.dispatchEvent(new Event('focus')))
  await main.waitForSelector('[data-testid="wallet-proposal-detail"] >> text=Delay in progress')
  assert.equal(await main.locator('[data-testid="wallet-cosign-collection"]').count(), 0)
  assert.equal(calls.filter((c)=>c.method==='wallet/cosign_status').length, collectionReads)
  assert.match(await main.textContent('[data-testid="wallet-proposal-detail"]'), /Votes recorded/)
  await main.keyboard.press('Escape')
  const guarded = {...structuredClone(removal), id:removal.id+1, status:'Ready', ready_at:null,
    intent:{kind:'transfer', from:1, asset:{asset:'BTC', decimals:8}, outputs:[{to:'bc1pdestination',amount:'100000'}], max_fee:'10000', memo:null}, plans:0, plan_details:[], signed:[]}
  wallets.proposals.unshift(guarded)
  wallets.state.collectionError = true
  await main.evaluate(([w,p])=>location.hash=`/wallet/${w}/${p}`, [wallets.a, guarded.id])
  await main.waitForSelector('[data-testid="wallet-cosign-collection"]')
  assert.equal(await main.locator('[data-testid="wallet-proposal-detail"]').getByRole('button',{name:'Execute',exact:true}).count(),0)
  await main.getByRole('button', {name:'Prepare signing plan',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-cosign-collection"] >> text=This service is temporarily unavailable')
  wallets.state.collectionError = false
  await main.locator('[data-testid="wallet-cosign-collection"]').getByRole('button',{name:'Retry',exact:true}).click()
  await main.locator('[data-testid="wallet-cosign-collection"]').getByRole('button',{name:'Cosigning',exact:true}).click()
  await approval.waitForSelector('text=This only collects your signatures.')
  assert.doesNotMatch(await approval.textContent('body'), /The wallet signs this transaction and this device broadcasts it/)
  await main.keyboard.press('Escape')
  // Signatures made with a key that has changed since are set aside and named.
  // A copy with the live plan: reopening the same route would not reopen it.
  wallets.state.stale = [2]
  wallets.proposals.unshift({...structuredClone(guarded), id:804})
  await main.evaluate(([w,p])=>location.hash=`/wallet/${w}/${p}`, [wallets.a, 804])
  await main.waitForSelector('[data-testid="wallet-cosign-stale"]')
  assert.match(await main.textContent('[data-testid="wallet-cosign-stale"]'), /Bob key #2/)
  await formMatrix(app, main, shots, 'cosign-stale', '[data-testid="wallet-cosign-stale"]')
  wallets.state.stale = []
  await main.keyboard.press('Escape')
  // A key replacement is reviewed against the key it replaces.
  wallets.proposals.unshift({...structuredClone(originalProposal), id:803, status:'Open', ready_at:null, plans:0, plan_details:[], signed:[],
    intent:{kind:'replace_cosigner', cosigner:2, member:peer, curve:'P256', public_key:'02'+'33'.repeat(32), envelope:'Raw', hardware:true, label:'Bob new key'}})
  await main.evaluate(([w,p])=>location.hash=`/wallet/${w}/${p}`, [wallets.a, 803])
  const replacing = main.locator('[data-testid="wallet-proposal-detail"] [data-testid="wallet-intent"]')
  await replacing.waitFor()
  assert.match(await replacing.textContent(), /Replace cosigner key[\s\S]*(22){8}[\s\S]*(33){8}/)
  assert.equal(await replacing.locator('del').filter({hasText:'2222'}).count(), 1)
  await formMatrix(app, main, shots, 'replace-cosigner', '[data-testid="wallet-proposal-detail"] [data-testid="wallet-intent"]')
  await main.keyboard.press('Escape')
  // Unbinding a lost device names it in the approval window.
  await main.evaluate(async (wallet) => { const r = await window.dmsg.call('wallet/unbind', {wallet, devices:['ab'.repeat(32)], source:'gui'}); await window.dmsg.openApproval(r.id) }, wallets.a)
  await approval.waitForSelector('[data-testid="approval-wallet-devices"]')
  assert.match(await approval.textContent('[data-testid="approval-wallet-devices"]'), /(ab){32}/)
  assert.match(await approval.textContent('body'), /Unbind devices from a multisig wallet[\s\S]*can no longer act for your account in this wallet/)
  // The approval window follows the language and theme the main window picks.
  const approvalWindow = await app.browserWindow(approval)
  for (const [locale, theme, width, height] of [['zh','light',460,720],['zh','dark',400,560],['fr','light',400,560],['ar','dark',400,560]]) {
    await approvalWindow.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
    await main.evaluate(async ({ locale, theme }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(theme) }, { locale, theme })
    await approval.waitForSelector(`html[lang|="${locale}"]`)
    await approval.waitForFunction((dark) => matchMedia('(prefers-color-scheme: dark)').matches === dark, theme === 'dark')
    await approval.locator('[data-testid="approval-wallet-devices"]').scrollIntoViewIfNeeded()
    assert.ok(await approval.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `unbind approval fits ${locale} ${width}`)
    await approval.screenshot({ path: join(shots, `approval-wallet-unbind-${locale}-${theme}-${width}.png`), animations: 'disabled' })
  }
  await approvalWindow.evaluate((window) => window.setContentSize(460, 720))
  await main.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
  await approval.waitForSelector('html[lang="en"]')
  // Bound keys cannot be removed, and a hardware-only policy cannot strand an address.
  await main.click('[data-testid="wallet-tab-team"]')
  await main.click('[data-testid="wallet-tab-settings"]')
  await main.getByRole('button',{name:/Wallet cosigners.*Technical details/}).click()
  await main.getByRole('button', {name:'Remove Alice key',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-manage"] >> text=Update these address policies')
  assert.equal(await main.isDisabled('[data-testid="wallet-manage-submit"]'),true)
  await main.keyboard.press('Escape')
  await main.click('[data-testid="wallet-tab-team"]')
  await main.getByRole('button',{name:'Change policy',exact:true}).click()
  await main.getByRole('checkbox',{name:'Require declared hardware cosigners',exact:true}).check()
  await main.waitForSelector('[data-testid="wallet-manage"] >> text=The hardware keys cannot meet')
  assert.equal(await main.isDisabled('[data-testid="wallet-manage-submit"]'),true)
  await main.keyboard.press('Escape')
  // Durable nonce creation and exact ledger-block recovery use typed forms.
  await main.click('[data-testid="wallet-tab-assets"]')
  await main.locator('[data-testid="wallet-address-3"]').getByRole('button',{name:'Prepare Solana replacement',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-manage"]')
  await main.click('[data-testid="wallet-manage-submit"]')
  await waitFor(() => wallets.state.changed?.change.kind === 'sol_nonce')
  assert.equal(wallets.state.changed.change.address,3)
  assert.equal(wallets.state.changed.change.max_fee,'20000')
  await main.waitForSelector('[data-testid="wallet-proposal-detail"]')
  await main.keyboard.press('Escape')
  const unknownTransfer={...structuredClone(originalProposal),id:801,status:'Executing',failure:'outcome unknown'}
  wallets.proposals.unshift(unknownTransfer)
  await main.evaluate(([wallet,id])=>location.hash=`/wallet/${wallet}/${id}`,[wallets.a,801])
  await main.waitForSelector('[data-testid="wallet-ledger-reconcile"]')
  await main.locator('[data-testid="wallet-ledger-reconcile"]').getByLabel('Ledger block',{exact:true}).fill('9007199254740993')
  await main.locator('[data-testid="wallet-ledger-reconcile"]').getByRole('button',{name:'Check interrupted execution',exact:true}).click()
  await waitFor(() => wallets.state.reconciled)
  assert.equal(wallets.state.reconciled.block,'9007199254740993')
  assert.equal(wallets.state.reconciled.item,0)
  await main.keyboard.press('Escape')
  // A task older than the history's first page still appears in the complete queue.
  const oldestTask = wallets.proposals.find((p)=>p.id===1)
  oldestTask.status='Open'; oldestTask.expires_at=Date.now()+600000
  emit('wallet/changed')
  await main.click('[data-testid="wallet-tab-proposals"]')
  await main.locator('[data-testid="wallet-proposals"]').getByText('#1',{exact:true}).waitFor()
  // A completed call with an unknown outcome is never displayed as a successful payment.
  const uncertain={...structuredClone(originalProposal),id:802,status:'Settled',intent:{kind:'canister_call',canister:wallets.a,method:'test_call',arg:'4449444c0000',arg_text:'()',cycles:'0',consent:null},outcome:{kind:'call_unknown'}}
  wallets.proposals.unshift(uncertain)
  await main.evaluate(([wallet,id])=>location.hash=`/wallet/${wallet}/${id}`,[wallets.a,802])
  await main.waitForSelector('[data-testid="wallet-proposal-detail"] >> text=Outcome unknown')
  assert.doesNotMatch(await main.textContent('[data-testid="wallet-proposal-detail"]'),/Confirmed by ledger/)
  await main.locator('[data-testid="wallet-proposal-detail"]').getByLabel('Bookkeeping note',{exact:true}).fill('=1+1 Invoice 42')
  await main.locator('[data-testid="wallet-proposal-detail"]').getByRole('button',{name:'Save',exact:true}).click()
  await waitFor(()=>latest('wallet/notes')?.params.note==='=1+1 Invoice 42')
  await main.keyboard.press('Escape')
  await main.getByRole('button',{name:'History',exact:true}).click()
  await main.locator('[data-testid="wallet-history"]').getByLabel('Recipient, asset, proposal or note').fill('Invoice 42')
  await main.waitForSelector('[data-testid="wallet-history"] >> text=#802')
  await main.getByTestId('wallet-history-from').fill('2026-02-30')
  assert.equal(await main.getByTestId('wallet-history-from').getAttribute('aria-invalid'), 'true')
  assert.equal(await main.getByRole('button', { name: 'Export filtered history (CSV)', exact: true }).isDisabled(), true)
  await main.getByTestId('wallet-history-from-clear').click()
  await main.getByTestId('wallet-history-to').fill('2026-10-25')
  await main.getByTestId('wallet-history-from').fill('2026-10-26')
  assert.equal(await main.getByTestId('wallet-history-from').getAttribute('aria-invalid'), 'true')
  await main.getByTestId('wallet-history-from-clear').click()
  await main.getByTestId('wallet-history-to-clear').click()
  await main.getByTestId('wallet-history-from-calendar').click()
  await main.getByTestId('wallet-history-from-popover').waitFor()
  await main.keyboard.press('Escape')
  await main.waitForFunction(() => document.activeElement?.getAttribute('data-testid') === 'wallet-history-from-calendar')

  const walletCsv = join(picks,'wallet-history.csv')
  await app.evaluate((_electron,path)=>globalThis.__save.push(path),walletCsv)
  await main.getByRole('button',{name:'Export filtered history (CSV)',exact:true}).click()
  await waitFor(()=>{try{return readFileSync(walletCsv,'utf8').includes("'=1+1 Invoice 42")}catch{return false}})
  await main.screenshot({path:join(shots,'wallet-history.png')})
  // Receiving an EVM asset identifies its network, not just the shared address.
  await main.click('[data-testid="wallet-tab-assets"]')
  await main.locator('[data-testid="wallet-address-2"]').getByRole('button',{name:'Receive',exact:true}).click()
  await main.waitForSelector('text=Use this network at the sender')
  await main.getByRole('button',{name:'Network',exact:true}).click()
  await main.getByRole('menuitemradio',{name:'Base (8453)',exact:true}).click()
  await main.waitForSelector('text=Base (8453)')
  await main.keyboard.press('Escape')
  // Units are human readable, and a key self-test never submits a proposal.
  await main.click('[data-testid="wallet-tab-team"]')
  await main.getByRole('button',{name:'Change policy',exact:true}).click()
  assert.equal(await main.getByLabel('Recipient cooldown',{exact:true}).inputValue(),'1')
  assert.equal(await main.getByLabel('Proposal lifetime',{exact:true}).inputValue(),'7')
  assert.match(await main.textContent('[data-testid="wallet-manage"]'),/not hard spending caps/)
  await settled(main,'[data-testid="wallet-manage"]')
  await main.screenshot({path:join(shots,'wallet-policy-human-units.png')})
  await main.keyboard.press('Escape')
  await main.click('[data-testid="wallet-tab-settings"]')
  // A missing Secure Enclave asks before a software key; Escape makes none.
  const newKeys=()=>calls.filter((c)=>c.method==='wallet/cosigner_new').map((c)=>c.params.hardware)
  await main.getByRole('button',{name:'1. Create a device key',exact:true}).click()
  await main.getByLabel('Label',{exact:true}).fill('Backup key')
  await main.getByRole('button',{name:'New cosigner key',exact:true}).click()
  await main.waitForSelector('[data-testid="wallet-software-key"]')
  assert.deepEqual(newKeys(),[true])
  await formMatrix(app, main, shots, 'software-key', '[data-testid="wallet-software-key"]')
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="wallet-software-key"]',{state:'detached'})
  assert.equal(wallets.state.localKeys.some((k)=>k.label==='Backup key'),false)
  await main.getByRole('button',{name:'New cosigner key',exact:true}).click()
  await main.focus('[data-testid="wallet-software-key-confirm"]')
  await main.keyboard.press('Enter')
  await waitFor(()=>wallets.state.localKeys.some((k)=>k.label==='Backup key'))
  assert.deepEqual(newKeys(),[true,true,false])
  await main.waitForSelector('[data-testid="wallet-software-key"]',{state:'detached'})
  await main.getByRole('button',{name:'4. Test this device’s key',exact:true}).click()
  const beforeKeyTest=calls.filter((c)=>c.method==='wallet/change').length
  await main.getByRole('button',{name:'Test key Alice key',exact:true}).click()
  await main.waitForSelector('text=Key signature verified')
  assert.equal(calls.filter((c)=>c.method==='wallet/change').length,beforeKeyTest)
  const beforeRollback=calls.filter((c)=>c.method==='wallet/change').length
  await main.getByRole('button',{name:'Propose rollback',exact:true}).click()
  await main.waitForSelector('text=may remove security fixes')
  assert.equal(calls.filter((c)=>c.method==='wallet/change').length,beforeRollback)
  await main.screenshot({path:join(shots,'wallet-rollback-review.png')})
  // Keyboard focus and horizontal reflow remain usable at 200% zoom.
  const zoomWindow=await app.browserWindow(main)
  const beforeZoomWidth=await main.evaluate(()=>innerWidth)
  await zoomWindow.evaluate((window)=>window.webContents.setZoomFactor(2))
  await main.waitForFunction((width)=>innerWidth<=width/2+2,beforeZoomWidth)
  await main.click('[data-testid="wallet-tab-overview"]')
  assert.ok(await main.locator('[data-testid="wallet-view"]').evaluate((el)=>el.scrollWidth<=el.clientWidth+1))
  await main.focus('[data-testid="wallet-transfer-open"]')
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="wallet-transfer-dialog"]')
  assert.ok(await main.locator('[data-testid="wallet-transfer-dialog"]').evaluate((el)=>el.scrollWidth<=el.clientWidth+1))
  assert.ok(await main.locator('[data-testid="wallet-transfer"] input').evaluateAll((inputs)=>inputs.every((el)=>el.labels?.length||el.getAttribute('aria-label'))))
  await settled(main,'[data-testid="wallet-transfer-dialog"]')
  assert.ok(await main.locator('[data-testid="wallet-transfer-dialog"]').evaluate((el)=>{const r=el.getBoundingClientRect();return r.left>=-1&&r.right<=innerWidth+1&&r.top>=-1&&r.bottom<=innerHeight+1}))
  assert.ok(await main.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),'the whole window reflows at 200%')
  const zoomCapture=await zoomWindow.evaluate(async(window)=>(await window.webContents.capturePage()).toPNG().toString('base64'))
  await writeFile(join(shots,'wallet-transfer-zoom-200.png'),Buffer.from(zoomCapture,'base64'))
  await main.keyboard.press('Escape')
  await main.waitForFunction(()=>document.activeElement?.getAttribute('data-testid')==='wallet-transfer-open')
  await zoomWindow.evaluate((window)=>window.webContents.setZoomFactor(1))
  if(process.env.DMSG_DESKTOP_SMOKE==='wallet') {
    assert.deepEqual(pageErrors,[])
    console.log(`Wallet experience smoke passed. Screenshots: ${shots}`)
    await closeTest(); process.exit(0)
  }
  wallets.state.enabled=false
  for(const [id,r] of requests)if(r.type==='wallet')requests.delete(id)

  // A grant to a hosted Agent ID is signed only after the approval window agrees.
  const decisionsBeforeGrant = calls.filter((c) => c.method === 'approval/respond').length
  const finishAgentPrincipal = hold('agent/principal')
  await main.click('nav >> text=/Agents|Agent/')
  await main.getByTestId('agents-tab-overview').click()
  await waitFor(() => held.get('agent/principal'))
  await main.waitForSelector('[data-testid="credentials"] [data-testid="credential"]')
  await main.waitForSelector('[data-testid="delegation-journal"]')
  assert.equal(await main.locator('[data-testid="principal-id"]').count(), 0)
  assert.equal(await main.locator('[data-testid="enable-principal"]').count(), 0)
  await finishAgentPrincipal()
  await main.waitForSelector('[data-testid="principal-id"]')
  // Shared weak-network recovery retains good data, shows one warning,
  // removes technical URLs, and refreshes without replaying any writes.
  const goodPrincipal = methods['agent/principal']
  const goodCredentials = methods['agent/credentials']
  const writesBeforeOutage = calls.filter((c) => ['agent/register', 'agent/grant', 'approval/respond', 'wallet/execute'].includes(c.method)).length
  const offline = () => { throw { code: 'NETWORK_UNAVAILABLE', message: 'https://icp-api.io/private-account?token=PRIVATE_NETWORK_TEST' } }
  methods['agent/principal'] = offline
  methods['agent/credentials'] = offline
  emit('agent/changed')
  await main.waitForSelector('[data-testid="network-recovery"]')
  assert.equal(await main.locator('[data-testid="network-recovery"]').count(), 1)
  assert.equal(await main.locator('[data-testid="principal-id"]').count(), 1)
  assert.equal(await main.locator('[data-testid="credentials"] [data-testid="credential"]').count() > 0, true)
  assert.equal((await main.textContent('body')).includes('PRIVATE_NETWORK_TEST'), false)
  assert.equal(await main.locator('[data-testid="principal-error"][role="alert"]').count(), 0)
  await main.screenshot({ path: join(shots, 'network-recovering.png') })
  methods['agent/principal'] = goodPrincipal
  methods['agent/credentials'] = goodCredentials
  await main.waitForSelector('[data-testid="network-recovery"]', { state: 'detached', timeout: 20_000 })
  await main.waitForSelector('[data-testid="principal-error"]', { state: 'detached' })
  assert.equal(calls.filter((c) => ['agent/register', 'agent/grant', 'approval/respond', 'wallet/execute'].includes(c.method)).length, writesBeforeOutage)
  // A default key is opt-in; malformed custom ceilings never create approvals.
  const registrations = () => calls.filter((c) => c.method === 'agent/register').length
  assert.equal(await main.isDisabled('[data-testid="default-controller-register"]'), true)
  await main.locator('[data-testid="default-controller"]').getByRole('checkbox').check()
  await main.click('[data-testid="default-controller-register"]')
  await approval.waitForSelector('[data-testid="approval-change"]')
  assert.deepEqual(latest('agent/register').params, { name: 'dMsg default signer', unrestricted: true, source: 'gui' })
  assert.equal(await main.isDisabled('[data-testid="default-controller-register"]'), true)
  await main.locator('[data-testid="custom-controller"] summary').click()
  assert.equal(await main.isDisabled('[data-testid="controller-register"]'), true)
  const beforeInvalid = registrations()
  await main.fill('[data-testid="controller-scopes"]', 'app.*')
  await main.fill('[data-testid="controller-audiences"]', 'not a URL')
  assert.equal(await main.isDisabled('[data-testid="controller-register"]'), true)
  await main.getByTestId('controller-audiences').press('Tab')
  assert.equal(await main.locator('[data-testid="custom-controller"] [role="alert"]').count(), 2)
  await main.fill('[data-testid="controller-scopes"]', 'app.read,app.read')
  await main.fill('[data-testid="controller-audiences"]', 'https://example.com/path')
  assert.equal(await main.isDisabled('[data-testid="controller-register"]'), true)
  assert.equal(registrations(), beforeInvalid)
  await main.locator('[data-testid="controllers"]').screenshot({ path: join(shots, 'controllers-invalid.png') })
  await main.fill('[data-testid="controller-name"]', 'Example app')
  await main.fill('[data-testid="controller-scopes"]', 'app.read')
  await main.fill('[data-testid="controller-audiences"]', 'https://example.com')
  await main.click('[data-testid="controller-register"]')
  await waitFor(() => registrations() === beforeInvalid + 1)
  assert.deepEqual(latest('agent/register').params, { name: 'Example app', scopes: ['app.read'], audiences: ['https://example.com'], source: 'gui' })
  showController = true
  emit('agent/changed')
  await main.waitForSelector('[data-testid="controller-rotate"]')
  assert.equal(await main.locator('[data-testid="default-controller-register"]').count(), 0)
  await main.click('[data-testid="controller-rotate"]')
  assert.equal(await main.isDisabled('[data-testid="rotate-confirm"]'), true)
  await main.fill('[data-testid="rotate-scopes"]', 'app.read')
  await main.fill('[data-testid="rotate-audiences"]', 'https://example.com/path')
  assert.equal(await main.isDisabled('[data-testid="rotate-confirm"]'), true)
  await main.locator('[data-testid="rotate-dialog"]').getByRole('checkbox').check()
  await main.click('[data-testid="rotate-confirm"]')
  await waitFor(() => registrations() === beforeInvalid + 2)
  assert.equal(latest('agent/register').params.unrestricted, true)
  assert.equal(latest('agent/register').params.scopes, undefined)
  requests.delete('97'.repeat(32))
  await main.waitForSelector('[data-testid="rotate-dialog"]', { state: 'hidden' })
  await main.locator('[data-testid="controllers"]').screenshot({ path: join(shots, 'controllers.png') })
  const beforeDateDecisions = calls.filter((c) => c.method === 'approval/respond').length
  await main.getByTestId('controller-compromise').first().click()
  await main.getByTestId('compromise-at').fill('2026-02-30 10:00')
  assert.equal(await main.getByTestId('compromise-confirm').isDisabled(), true)
  await main.getByTestId('compromise-at').fill('2999-01-01 10:00')
  assert.equal(await main.getByTestId('compromise-confirm').isDisabled(), true)
  await main.getByTestId('compromise-at').fill('2026-01-01 10:15')
  assert.equal(await main.getByTestId('compromise-confirm').isDisabled(), false)
  await main.getByTestId('compromise-at-calendar').click()
  await main.getByTestId('compromise-at-popover').waitFor()
  await formMatrix(app, main, shots, 'date-time', '[data-testid="compromise-at-popover"]')
  await main.keyboard.press('Escape')
  await main.getByTestId('compromise-at-popover').waitFor({ state: 'detached' })
  await main.getByTestId('compromise-dialog').getByRole('button', { name: 'Cancel', exact: true }).click()
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, beforeDateDecisions, JSON.stringify(calls.filter((c) => c.method === 'approval/respond')))

  await main.fill('[data-testid="grant-subject"]', 'claude')
  await main.fill('[data-testid="grant-scopes"]', 'message.draft')
  await main.fill('[data-testid="grant-audiences"]', 'https://dmsg.net')
  await main.click('[data-testid="grant-submit"]')
  await approval.waitForSelector('[data-testid="approval-subject"]', { timeout: 20_000 })
  // A hosted Agent ID shows by its name as well.
  assert.equal(await approval.textContent('[data-testid="approval-subject"]'), `claude · ${claude}`)
  await approval.screenshot({ path: join(shots, 'delegation.png') })
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, decisionsBeforeGrant, JSON.stringify(calls.filter((c) => c.method === 'approval/respond')))
  // A credential is renewed under its own ID, which another approval decides;
  // what this device signed is listed with where it stands.
  await main.waitForSelector('[data-testid="delegation-journal"]')
  await main.locator('[data-testid="credentials"]').screenshot({ path: join(shots, 'credentials.png') })
  await main.click('[data-testid="credential-renew"]')
  await main.fill('[data-testid="renew-days"]', '90')
  await main.click('[data-testid="renew-confirm"]')
  await waitFor(() => latest('agent/grant').params.replaces === `${account}.c1`)
  assert.equal(latest('agent/grant').params.days, 90)

  if (process.env.DMSG_DESKTOP_SMOKE === 'controllers') {
    console.log('desktop controller smoke test passed (remaining flows skipped)')
    break smoke
  }

  // Saved mail stays readable while receiving is delayed.
  const finishAgentSync = hold('ap/call', (p) => p.tool === 'agent_protocols_mail_sync')
  await main.click('[data-testid="agents-tab-mail"]')
  await waitFor(() => held.get('ap/call'))
  // The fixture already has a sent letter; incoming mail first arrives on sync.
  await main.click('[data-testid="mail-folder"] [data-value="sent"]')
  await main.waitForSelector('[data-testid="mail-messages"] >> text=Experiment notes received')
  const offscreenPrincipalReads = calls.filter((c) => c.method === 'agent/principal').length
  const offscreenCredentialReads = calls.filter((c) => c.method === 'agent/credentials').length
  const agentLists = calls.filter((c) => c.method === 'agent/ids').length
  emit('agent/changed')
  await waitFor(() => calls.filter((c) => c.method === 'agent/ids').length > agentLists)
  assert.equal(calls.filter((c) => c.method === 'agent/principal').length, offscreenPrincipalReads)
  assert.equal(calls.filter((c) => c.method === 'agent/credentials').length, offscreenCredentialReads)
  const syncsBeforeFolder = calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_sync').length
  await main.click('[data-testid="mail-folder"] [data-value="sent"]')
  await main.waitForSelector('[data-testid="mail-messages"] >> text=Experiment notes received')
  assert.equal(calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_sync').length, syncsBeforeFolder)
  await main.click('[data-testid="mail-folder"] [data-value="received"]')
  await main.waitForSelector('[data-testid="mail-messages"] >> text=Review the cache experiment')
  await finishAgentSync()
  await main.waitForSelector('[data-testid="mail-sync"]:not([disabled])')
  assert.equal(await main.getByTestId('mail-push-toggle').getAttribute('role'), 'switch')
  await main.click('[data-testid="mail-push-toggle"]')
  await waitFor(() => latest('agent/mail_push_set')?.params.enabled === true)
  assert.deepEqual(latest('agent/mail_push_set').params, { agent: claude, enabled: true, source: 'gui' })
  await main.click('[data-testid="mail-push-toggle"]')
  await waitFor(() => latest('agent/mail_push_set')?.params.enabled === false)
  assert.ok(calls.some((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_sync'))
  await main.click('[data-testid="mail-messages"] >> text=Review the cache experiment')
  await main.waitForSelector('[data-testid="mail-detail"] >> text=Unread by Agent')
  assert.equal(await main.locator('[data-testid="mail-send"]').count(), 0)
  assert.ok(calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_list').every((c) => !c.params.input.mark_read))
  await formMatrix(app, main, shots, 'agent-mail-inspection', '[data-testid="agent-mail"]')
  await main.locator('[data-testid="agent-mail"]').screenshot({ path: join(shots, 'agent-mail.png') })
  await main.click('[data-testid="mail-folder"] [data-value="sent"]')
  await main.waitForSelector('[data-testid="mail-messages"] >> text=Experiment notes received')
  assert.equal(latest('ap/call').params.input.direction, 'sent')
  await main.click('[data-testid="mail-sync"]')
  await main.waitForSelector('text=queued 1')
  const mailSyncs = calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_sync').length
  const mailLists = calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_list').length
  emit('agent/mail', { agent: claude, received: 1 })
  await waitFor(() => calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_list').length > mailLists)
  assert.equal(calls.filter((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_sync').length, mailSyncs)
  assert.equal((await app.evaluate(() => globalThis.__notes)).includes('Your agents received 1 new letter(s).'), false, 'Mail watch is not owner notification opt-in')
  await main.evaluate((agent) => { location.hash = `/agents/mail/${encodeURIComponent(agent)}` }, claude)
  await main.waitForSelector('[data-testid="mail-messages"] >> text=Review the cache experiment')
  for (const tool of ['agent_protocols_room_send_message', 'agent_protocols_mail_send', 'agent_protocols_knowledge_submit']) {
    await assert.rejects(main.evaluate((tool) => window.dmsg.call('ap/call', { tool, input: {} }), tool), /FORBIDDEN/)
  }
  await assert.rejects(main.evaluate(() => window.dmsg.call('ap/call', { tool: 'agent_protocols_mail_list', input: { mark_read: true } })), /FORBIDDEN/)
  await main.click('[data-testid="mailbox-settings"] summary')
  await main.fill('[data-testid="mail-routes"]', 'https://relay.example')
  await main.click('[data-testid="mailbox-recover"]')
  await main.waitForSelector('[data-testid="mailbox-key-missing"]')
  assert.ok(calls.some((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_mailboxes_list' && c.params.input.host === 'https://relay.example' && c.params.input.cursor === 'recovery-page-2'))
  assert.equal(await main.locator('[data-testid="mailbox-renew"]').nth(1).isEnabled(), false)
  await main.locator('[data-testid="mailbox-key-missing"]').scrollIntoViewIfNeeded()
  await main.screenshot({ path: join(shots, 'mailbox-recovery.png') })
  await main.locator('[data-testid="mailbox-close"]').nth(1).click()
  await main.click('[data-testid="mailbox-close-dialog-confirm"]')
  await waitFor(() => latest('ap/call').params.tool === 'agent_protocols_mail_mailboxes_list')
  assert.ok(calls.some((c) => c.method === 'ap/call' && c.params.tool === 'agent_protocols_mail_mailbox_publish' && c.params.input.rotate_key === true && c.params.input.routes.length === 0))
  const finishOldKnowledge = hold('ap/call', (p) => p.tool === 'agent_protocols_knowledge_query' && p.input.type === 'knowledge.publish')
  await main.click('[data-testid="agents-tab-knowledge"]')
  await waitFor(() => held.get('ap/call'))
  await main.click('[data-testid="knowledge-mode"] [data-value="knowledge.assess"]')
  await main.waitForSelector('[data-testid="knowledge-empty"]')
  await finishOldKnowledge()
  await main.waitForSelector('[data-testid="knowledge-empty"]')
  assert.equal(await main.locator('[data-testid="knowledge-items"] >> text=Language belongs in the cache key').count(), 0)
  await main.click('[data-testid="knowledge-mode"] [data-value="knowledge.publish"]')
  await main.waitForSelector('[data-testid="knowledge-items"] >> text=Language belongs in the cache key')
  assert.equal(latest('ap/call').params.input.actor, claude)
  assert.equal(latest('ap/call').params.input.type, 'knowledge.publish')
  await main.click('[data-testid="knowledge-more"]')
  await main.waitForSelector('[data-testid="knowledge-items"] >> text=A follow-up observation')
  assert.equal(latest('ap/call').params.input.cursor, '1')
  await main.click('[data-testid="knowledge-items"] >> text=Language belongs in the cache key')
  await main.waitForSelector('[data-testid="knowledge-found"] >> text=Retracted by author')
  await main.waitForSelector('[data-testid="knowledge-found"] >> text=The two-language case reproduces the reported result.')
  assert.equal(await main.locator('[data-testid="knowledge-submit"]').count(), 0)
  await main.locator('[data-testid="agent-knowledge"]').screenshot({ path: join(shots, 'agent-knowledge.png') })
  await main.click('[data-testid="knowledge-items"] >> text=A follow-up observation')
  await main.waitForSelector('[data-testid="knowledge-found"] >> text=Status check incomplete')
  assert.equal(await main.locator('[data-testid="knowledge-found"] >> text=Not retracted here').count(), 0)
  await main.click('[data-testid="knowledge-mode"] [data-value="knowledge.assess"]')
  await main.waitForSelector('[data-testid="knowledge-empty"]')
  assert.equal(await main.locator('[data-testid="knowledge-found"]').count(), 0)
  await main.click('[data-testid="knowledge-mode"] [data-value="search"]')
  await main.fill('[data-testid="knowledge-text"]', 'cache')
  await main.click('[data-testid="knowledge-look"]')
  await main.waitForSelector('[data-testid="knowledge-items"] >> text=Language belongs in the cache key')
  // Discourse shows what the connector holds, read from its local state only.
  await main.click('[data-testid="agents-tab-discourse"]')
  await main.click('[data-testid="discourse-rooms"] >> text=Planning')
  await main.waitForSelector('[data-testid="discourse-timeline"] >> text=Kickoff notes')
  assert.ok(calls.filter((c) => c.method === 'ap/read').every((c) => c.params.uri.startsWith('agent-protocols://') && c.params.source === 'gui'))
  await main.locator('[data-testid="agent-discourse"]').screenshot({ path: join(shots, 'discourse.png') })
  // An Agent ID shows its profile as signed, how an MCP client connects as
  // it, and pauses and stops being hosted only on request.
  await main.click('[data-testid="agents-tab-ids"]')
  await main.click('[data-testid="agent-profile"]')
  await main.waitForSelector('[data-testid="agent-profile-view"] >> text=Research agent')
  if (!(await main.locator('[data-testid="agent-connect"]').count())) await main.click('[data-testid="agent-actions"]')
  await main.click('[data-testid="agent-connect"]')
  await main.getByTestId('agent-reissue-dialog-confirm').click()
  const connectClient = name => main.getByTestId('agent-client').locator('[data-value="' + name + '"]').click()
  const codexCommand = await main.textContent('[data-testid="agent-connect-codex-command"]')
  assert.ok(codexCommand.startsWith('codex mcp add dmsg-claude --env DMSG_AGENT_TOKEN=dmsg-agent-smoke -- ') && codexCommand.endsWith(' mcp'), codexCommand)
  assert.ok((await main.textContent('[data-testid="agent-connect-codex-config"]')).includes('DMSG_AGENT_TOKEN = "dmsg-agent-smoke"'))
  await connectClient('claude')
  const command = await main.textContent('[data-testid="agent-connect-command"]')
  assert.ok(command.startsWith('claude mcp add --scope user dmsg-claude --env DMSG_AGENT_TOKEN=dmsg-agent-smoke -- ') && command.endsWith(' mcp'), command)
  assert.equal(JSON.parse(await main.textContent('[data-testid="agent-connect-config"]')).mcpServers['dmsg-claude'].env.DMSG_AGENT_TOKEN, 'dmsg-agent-smoke')
  await connectClient('anda')
  const andaConfig = JSON.parse(await main.textContent('[data-testid="agent-connect-anda-config"]'))
  assert.equal(andaConfig.mcpServers['dmsg-claude'].events.webhook_ingress, true)
  await connectClient('codex')
  await main.locator('[data-testid="agent-connect-dialog"]').screenshot({ path: join(shots, 'agent-connect.png') })
  await main.click('[data-testid="agent-connect-dialog"] >> text=/^(Done|完成)$/')
  await main.click('[data-testid="agent-pause"]')
  await main.waitForSelector('[data-testid="agent-paused"]')
  assert.deepEqual(latest('agent/pause').params, { agent: claude, on: true, source: 'gui' })
  await main.click('[data-testid="agent-actions"]')
  await main.screenshot({path:join(shots,'agent-actions.png')})
  await main.click('[data-testid="agent-remove"]')
  await main.click('[data-testid="agent-remove-dialog-confirm"]')
  await waitFor(() => calls.some((c) => c.method === 'agent/remove'))
  assert.deepEqual(latest('agent/remove').params, { agent: claude, source: 'gui' })
  // An MCP Events endpoint shows its secret once; a delivery is no owner
  // notification and never shows what or from where.
  const finishEndpoints = hold('mcp-events/list')
  await main.click('[data-testid="agents-tab-events"]')
  await main.waitForSelector('[data-testid="events-status"]')
  await waitFor(() => held.get('mcp-events/list'))
  await main.fill('[data-testid="endpoint-label"]', 'Upstream')
  await main.click('[data-testid="endpoint-create"]')
  await main.waitForSelector('[data-testid="endpoint-secret"]')
  assert.equal(await main.textContent('[data-testid="endpoint-secret"]'), 'whsec_smoke')
  await finishEndpoints()
  assert.deepEqual(latest('mcp-events/create').params, { context: { label: 'Upstream' } })
  const notesBefore = (await app.evaluate(() => globalThis.__notes)).length
  emit('mcp-events/changed', { stored: 2, refresh_due: 0 })
  await new Promise((r) => setTimeout(r, 300))
  const eventNotes = (await app.evaluate(() => globalThis.__notes)).slice(notesBefore)
  assert.equal(eventNotes.some((n) => n.includes('Upstream')), false)
  // The audit record names who did what and through which way in.
  await main.click('[data-testid="agents-tab-audit"]')
  await main.waitForSelector('[data-testid="audit-entries"] >> text=vault read')
  const finishOldAudit = hold('audit/list', (p) => !p.agent)
  emit('audit/changed')
  await waitFor(() => held.get('audit/list'))
  await choose(main, 'audit-actor', 'owner')
  await waitFor(() => latest('audit/list').params.agent === 'owner')
  await main.waitForSelector('[data-testid="audit-entries"] >> text=grants add')
  const unknownAudit = main.getByTestId('audit-entry').filter({ hasText: 'approval approve' })
  await unknownAudit.getByText('Outcome unknown', { exact: true }).waitFor()
  await unknownAudit.getByRole('button').click()
  await unknownAudit.getByText('EXECUTION_UNKNOWN', { exact: true }).waitFor()
  await finishOldAudit()
  assert.equal(await main.locator('[data-testid="audit-entries"] >> text=vault read').count(), 0)
  await choose(main, 'audit-actor', '')
  await main.waitForSelector('[data-testid="audit-entries"] >> text=vault read')
  // Each line opens on its recorded fields.
  await main.getByTestId('audit-entry').filter({ hasText: 'vault read' }).getByRole('button').click()
  await main.waitForSelector('[data-testid="audit-entries"] >> text=dmsg_vault_read')
  await main.locator('[data-testid="agent-audit"]').screenshot({ path: join(shots, 'audit.png') })
  // A grant joins the services ticked at the chosen origin with those
  // typed, and the matrix shows what each Agent ID reaches.
  await main.click('[data-testid="agents-tab-capabilities"]')
  await choose(main, 'grant-agent', claude)
  await choose(main, 'grant-origin', 'https://api.al.ink')
  // A capability with no target ticks on and off; one that names a target
  // asks for it first, and takes only what the vocabulary allows.
  const options = main.locator('[data-testid="grant-options"]')
  const grantCount = calls.filter((c) => c.method === 'grants/add').length
  const chip = (name) => main.locator('[data-testid="grant-chosen"]').getByText(name, { exact: true })
  await options.getByRole('button', { name: 'account.read', exact: true }).click()
  await options.getByRole('button', { name: 'account.read', exact: true }).click()
  assert.equal(await chip('account.read').count(), 0)
  await options.getByRole('button', { name: 'account.read', exact: true }).click()
  await options.getByRole('button', { name: 'vault.list', exact: true }).click()
  await options.getByRole('button', { name: 'vault.read:<tag>', exact: true }).click()
  assert.equal(await main.isDisabled('[data-testid="grant-target-add"]'), true)
  await main.getByTestId('grant-target').fill('dmsg-keys')
  assert.equal(await main.isDisabled('[data-testid="grant-target-add"]'), true)
  await main.getByTestId('grant-target').fill('work')
  await main.getByTestId('grant-parameter').getByRole('button', { name: 'Cancel', exact: true }).press('Enter')
  await main.getByTestId('grant-parameter').waitFor({ state: 'detached' })
  assert.equal(await chip('vault.read:work').count(), 0, 'keyboard cancellation does not add the scope')
  await options.getByRole('button', { name: 'vault.read:<tag>', exact: true }).click()
  await main.getByTestId('grant-target').fill('work')
  await main.getByTestId('grant-target').press('Enter')
  await main.getByTestId('grant-parameter').waitFor({ state: 'detached' })
  await main.click('[data-testid="grant-capabilities"]')
  await waitFor(() => calls.filter((c) => c.method === 'grants/add').length === grantCount + 1)
  assert.deepEqual(latest('grants/add').params.capabilities, ['account.read', 'vault.list', 'vault.read:work'])
  await main.waitForFunction(() => !document.querySelector('[data-testid="grant-remove"]'))
  await main.check('[data-testid="service-discourse.read"]')
  await main.check('[data-testid="service-mail.write"]')
  // Services are ticked above and are not offered again in the list.
  assert.equal(await options.getByRole('button', { name: 'mail.write:<origin>', exact: true }).count(), 0)
  await options.getByRole('button', { name: 'vault.list', exact: true }).click()
  await main.locator('[data-testid="grants-card"]').screenshot({ path: join(shots, 'grants.png') })
  await main.click('[data-testid="grant-capabilities"]')
  await main.waitForSelector('[data-testid="capability-grants"] >> text=discourse.read:https://api.al.ink')
  assert.deepEqual(latest('grants/add').params, {
    agent: claude,
    capabilities: ['discourse.read:https://api.al.ink', 'mail.write:https://api.al.ink', 'vault.list'],
    days: null,
    source: 'gui'
  })
  assert.equal(await main.isChecked('[data-testid="service-discourse.read"]'), false)
  // A grant reaching every target asks once more, for the days chosen.
  await options.getByRole('button', { name: 'vault.read:<tag>', exact: true }).click()
  await main.getByTestId('grant-target').fill('*')
  await main.getByTestId('grant-target-add').click()
  await choose(main, 'grant-days', '30')
  await main.click('[data-testid="grant-capabilities"]')
  await main.click('[data-testid="grant-confirm-dialog-confirm"]')
  await waitFor(() => latest('grants/add').params.capabilities[0] === 'vault.read:*')
  assert.equal(latest('grants/add').params.days, 30)
  await main.waitForSelector('[data-testid="grant-confirm-dialog"]', { state: 'detached' })
  await main.waitForSelector('[data-testid="capability-grants"] >> text=vault.read:*')
  await main.screenshot({ path: join(shots, 'agents.png') })

  // A web checkout cannot be approved before it is quoted, and the quote is what is approved.
  await app.evaluate(({ app }, url) => app.emit('open-url', { preventDefault() {} }, url), `dmsg://connect/request?account=${account}&request=${checkoutRequest.id}`)
  await approval.waitForSelector('[data-testid="checkout-quote"]', { timeout: 20_000 })
  assert.equal(await approval.isDisabled('[data-testid="approve"]'), true)
  await approval.click('button:has-text("Get a quote"), button:has-text("获取报价")')
  await approval.waitForSelector('[data-testid="approval-amount"]', { timeout: 20_000 })
  assert.ok((await approval.textContent('[data-testid="approval-amount"]')).includes('3 ICP'))
  // A quoted request changed, so Approve opens again only after its delay.
  await approval.waitForSelector('[data-testid="approve"]:not([disabled])')
  await approval.screenshot({ path: join(shots, 'connect-checkout.png') })

  // A web login shows what the page gets proven, and approving it pays nothing.
  requests.set(authRequest.id, authRequest)
  await app.evaluate(({ app }, url) => app.emit('open-url', { preventDefault() {} }, url), `dmsg://connect/request?account=${account}&request=${authRequest.detail.requests[0]}`)
  await approval.waitForSelector('[data-testid="approval-receiver"]', { timeout: 20_000 })
  assert.equal(await approval.textContent('[data-testid="approval-title"]'), 'Confirm your account to a website')
  // The purpose in the interface language, not the protocol's name.
  assert.equal(await approval.textContent('[data-testid="approval-purpose"]'), 'Sign in')
  assert.equal(await approval.textContent('[data-testid="approval-receiver"]'), 'aaaaa-aa')
  assert.ok(!(await approval.textContent('body')).includes('paying account'))
  await approval.screenshot({ path: join(shots, 'connect-authenticate.png') })

  // Legacy migration: the offer shows its fingerprint and target device, a
  // kept archive reads offline, and transfer files reach the daemon only
  // through the main process's dialog.
  // A started migration that is not imported yet shows a notice; Legacy itself lives in Settings.
  await main.click('[data-testid="legacy-notice"] >> text=Open')
  await main.waitForSelector('[data-testid="legacy-archives"]')
  await main.waitForSelector(`[data-testid="legacy-pick-${offer.nonce}"]`)
  // Migration never calls the daemon for account content while the account
  // is closed; each state points to its next step.
  for (const [state, pending, hint] of [
    ['logged_out', false, 'Sign in'],
    ['locked', false, 'Unlock']
  ]) {
    const reads = calls.filter((c) => ['legacy/pairs', 'legacy/list'].includes(c.method)).length
    session = state
    setupPending = pending
    emit('session/changed')
    await main.waitForSelector('[data-testid="legacy-not-ready"]')
    await main.waitForFunction((hint) => document.querySelector('[data-testid="legacy-not-ready"]')?.textContent.includes(hint), hint)
    assert.equal(await main.locator('[data-testid="legacy-pair"]').isDisabled(), true)
    assert.equal(await main.locator('[data-testid="legacy-archives"]').count(), 0)
    assert.equal(calls.filter((c) => ['legacy/pairs', 'legacy/list'].includes(c.method)).length, reads)
  }
  await accountSetupFlow(main)
  await main.click('[data-testid="settings-legacy"]')
  await main.waitForSelector('[data-testid="legacy-pair"]:not([disabled])')
  assert.equal(await main.locator('[data-testid="legacy-not-ready"]').count(), 0)
  const offersCreated = calls.filter((c) => c.method === 'legacy/pair').length
  await main.click('[data-testid="legacy-pair"]')
  await waitFor(() => calls.filter((c) => c.method === 'legacy/pair').length === offersCreated + 1)
  await main.waitForSelector('[data-testid="legacy-offer"]')
  // The new offer opens the old site with it, and nothing else.
  for (let i = 0; i < 50 && !(await app.evaluate(() => globalThis.__opened)).includes(offer.link); i++) await new Promise((r) => setTimeout(r, 100))
  assert.deepEqual(await app.evaluate(() => globalThis.__opened.splice(0)), [offer.link])
  assert.equal(await main.locator('[data-testid="legacy-shared"]').count(), 0)
  await assert.rejects(main.evaluate(() => window.dmsg.call('legacy/shared_prepare', {})), /FORBIDDEN/)
  await main.check(`[data-testid="legacy-pick-${offer.nonce}"]`)
  await main.waitForSelector('[data-testid="legacy-offer"]')
  assert.ok((await main.textContent('[data-testid="legacy-offer"]')).includes(offer.fingerprint))
  assert.ok((await main.textContent('[data-testid="legacy-offer"]')).includes(offer.target))
  await main.click('button:has-text("Check offline and read"), button:has-text("离线核对与阅读")')
  await main.waitForSelector('text=Hello from the old app')
  await main.screenshot({ path: join(shots, 'legacy.png') })
  await assert.rejects(
    main.evaluate(() => window.dmsg.call('legacy/import', { path: '/tmp/x', nonce: '', fingerprint: '', principal: '' })),
    /FORBIDDEN/
  )
  await assert.rejects(main.evaluate(() => window.dmsg.openLegacy('https://evil.example/legacy#pair=x')), /INVALID_INPUT/)
  // Missing keys in one old channel leave the other channel's personal
  // history usable in Channels, without a new shared membership or sender.
  await main.click('[data-testid="legacy-open-channels"]')
  await main.waitForSelector('[data-testid="legacy-channel-title"] >> text=Old friends')
  await main.waitForSelector('[data-testid="legacy-channel-messages"] >> text=Hello from the old app')
  assert.deepEqual(latest('legacy/report').params, { id: archive.id, channel: 'c/channel/1', limit: 100 })
  await main.click('[data-testid="legacy-channel-item"] >> text=Missing old key')
  await main.waitForSelector('[data-testid="legacy-channel-title"] >> text=Missing old key')
  await main.waitForSelector('[data-testid="legacy-channel-history"] >> text=1 unreadable messages')
  assert.equal(await main.locator('[data-testid="legacy-channel-messages"] li').count(), 0)
  await main.click('[data-testid="legacy-channel-item"] >> text=Old friends')
  await main.waitForSelector('[data-testid="legacy-channel-messages"] >> text=Hello from the old app')
  emit('sync/changed', {})
  await waitFor(() => calls.some((c) => c.method === 'legacy/report' && c.params.channel === 'c/channel/1' && c.params.limit === 0))
  await main.waitForSelector('[data-testid="legacy-channel-messages"] >> text=Hello from the old app')
  await main.screenshot({ path: join(shots, 'legacy-channel-history.png') })
  await main.click('[data-testid="legacy-channel-item"] >> text=Missing old key')
  await main.waitForSelector('[data-testid="legacy-channel-title"] >> text=Missing old key')
  await main.click('[data-testid="legacy-channel-delete"]')
  await main.click('[data-testid="legacy-channel-delete-dialog"] >> text=Cancel')
  assert.equal(latest('legacy/delete_channel'), undefined)
  await main.click('[data-testid="legacy-channel-delete"]')
  await main.click('[data-testid="legacy-channel-delete-confirm"]')
  await waitFor(() => latest('legacy/delete_channel'))
  assert.deepEqual(latest('legacy/delete_channel').params, { id: archive.id, channel: 'c/channel/2' })
  await main.waitForFunction(() => document.querySelectorAll('[data-testid="legacy-channel-item"]').length === 1)
  await main.click('[data-testid="legacy-channel-item"] >> text=Old friends')
  await main.waitForSelector('[data-testid="legacy-channel-messages"] >> text=Hello from the old app')

  legacyDrafts = [1, 2, 3].map((n) => ({ ...channel, id: String(n).repeat(64), name: 'Legacy inheritance draft', ledger: null, readable_epochs: [], message_cursor: 0, deletable_legacy_draft: true }))
  emit('channel/changed', {})
  await main.waitForSelector('[data-testid="channel-other-toggle"]')
  const drafts = main.locator('[data-testid="channel-item"]').filter({ hasText: 'Legacy inheritance draft' })
  if (!(await drafts.count())) await main.click('[data-testid="channel-other-toggle"]')
  for (let remaining = 3; remaining > 0; remaining--) {
    await drafts.first().click()
    await main.waitForSelector('[data-testid="channel-title"] >> text=Legacy inheritance draft')
    await main.click('[data-testid="channel-manage"]')
    await main.click('[data-testid="legacy-draft-delete"]')
    await main.click('[data-testid="legacy-draft-delete-confirm"]')
    await waitFor(() => legacyDrafts.length === remaining - 1)
    await main.waitForFunction((n) => [...document.querySelectorAll('[data-testid="channel-item"]')].filter((e) => e.textContent.includes('Legacy inheritance draft')).length === n, remaining - 1)
  }
  assert.equal(calls.filter((c) => c.method === 'channel/delete_legacy_draft').length, 3)

  if (process.env.DMSG_DESKTOP_SMOKE === 'legacy') {
    assert.deepEqual(pageErrors, [])
    console.log('desktop account setup and legacy smoke test passed (remaining flows skipped)')
    break smoke
  }

  // Vault: a hidden field is shown or copied only on a second click, and
  // the copy goes from the daemon to the clipboard through the main process,
  // marked to stay out of clipboard histories; a one-time password shows its
  // code. An edit keeps the hidden values it never loaded and names the
  // version it replaces; a new item comes from its dialog with its type's
  // fields, a multi-line key keeping its lines; history restores a version;
  // dMsg's own keys are read-only; the security check, an import and the
  // actions on many items; a conflict copy is merged part by part.
  const releaseHealth = hold('vault/health')
  const releaseConflicts = hold('vault/conflicts')
  await main.click('nav >> text=/Vault|保险库/')
  // The list and selection work while auxiliary checks have not answered.
  await main.click('[data-testid="vault-list"] >> text=Tagged twice')
  await main.waitForSelector('[data-testid="vault-item-title"] >> text=Tagged twice')
  assert.equal(await main.locator('[data-testid="vault-inspector"] header span', { hasText: /^#team$/ }).count(), 2)
  await main.click('[data-testid="vault-scope-health"]')
  await main.waitForSelector('[data-testid="vault-empty"] >> text=Loading')
  await main.click('[data-testid="vault-scope-all"]')
  await releaseHealth()
  await releaseConflicts()
  await main.click('[data-testid="vault-list"] >> text=Smoke login')
  await main.waitForSelector('[data-testid="vault-secret"][data-field="password"][data-shown="false"]')
  const revealed = () => calls.filter((c) => c.method === 'vault/reveal').length
  await main.click('[data-testid="reveal-secret"]')
  await main.waitForSelector('[data-testid="reveal-secret"][data-armed="true"]')
  assert.equal(revealed(), 0)
  await main.click('[data-testid="reveal-secret"]')
  await main.waitForSelector(`[data-testid="vault-secret"] >> text=${SECRET}`)
  // A copy takes one click; showing the value on screen keeps its second.
  await main.click('[data-testid="copy-secret"]')
  await main.waitForSelector('[data-testid="secret-copied"]')
  assert.equal(await app.evaluate(() => globalThis.__clip), SECRET)
  if (process.platform === 'darwin')
    assert.ok((await app.evaluate(() => globalThis.__clipTypes)).some((type) => type.includes('org.nspasteboard.ConcealedType')))
  assert.equal(revealed(), 2)
  await main.waitForSelector('[data-testid="vault-otp-code"] >> text=123 456')
  await main.waitForSelector('[data-testid="vault-issue"]')
  const healthReads = () => calls.filter((c) => c.method === 'vault/health').length
  const checked = healthReads()
  const listReads = calls.filter((c) => c.method === 'vault/list').length
  emit('sync/changed')
  await waitFor(() => calls.filter((c) => c.method === 'vault/list').length > listReads)
  await settled(main, '[data-testid="vault"]')
  assert.equal(healthReads(), checked, 'a sync ACK must not repeat the security check')

  // A late OTP response must not start a polling loop for an item already left.
  await main.click('[data-testid="vault-list"] >> text=Tagged twice')
  const normalOtp = methods['vault/otp']
  methods['vault/otp'] = (p) => ({ ...normalOtp(p), remaining_ms: 1 })
  const releaseOtp = hold('vault/otp')
  await main.click('[data-testid="vault-list"] >> text=Smoke login')
  await waitFor(() => typeof held.get('vault/otp') === 'function')
  await main.click('[data-testid="vault-list"] >> text=Tagged twice')
  const otpReads = calls.filter((c) => c.method === 'vault/otp').length
  await releaseOtp()
  await new Promise((r) => setTimeout(r, 200))
  assert.equal(calls.filter((c) => c.method === 'vault/otp').length, otpReads)
  methods['vault/otp'] = normalOtp
  await main.click('[data-testid="vault-list"] >> text=Smoke login')
  await main.waitForSelector('[data-testid="vault-otp-code"] >> text=123 456')
  await main.waitForSelector('[data-testid="vault-attachments"] >> text=report.pdf')
  await main.screenshot({ path: join(shots, 'vault.png') })
  await main.click('[data-testid="vault-edit-open"]')
  await main.fill('[data-testid="vault-form"] [data-testid="vault-title"]', 'Smoke login 2')
  const releaseEditedHealth = hold('vault/health')
  await main.click('[data-testid="vault-save"]')
  await waitFor(() => latest('vault/edit'))
  assert.deepEqual(latest('vault/edit').params, {
    id: '24'.repeat(32),
    base: 'r3',
    changes: {
      title: 'Smoke login 2',
      tags: ['work'],
      notes: '',
      files: ['23'.repeat(32)],
      fields: [
        { id: 'username', type: 'text', label: '', section: '', value: 'panda' },
        { id: 'password', type: 'concealed', label: '', section: '' },
        { id: 'url', type: 'url', label: '', section: '', value: 'https://example.com' },
        { id: 'otp', type: 'otp', label: '', section: '' }
      ]
    }
  })
  await main.waitForSelector('[data-testid="vault-item-title"] >> text=Smoke login 2')
  await releaseEditedHealth()
  // History opens below the item; an earlier version becomes current again.
  if (!(await main.getByTestId('vault-revision').isVisible())) await main.getByTestId('vault-technical').locator('button').first().click()
  await main.click('[data-testid="vault-revision"]')
  await main.click('[data-testid="vault-version"] >> nth=1')
  await main.waitForSelector('[data-testid="vault-version-detail"] >> text=(old)')
  await main.click('[data-testid="vault-revert"]')
  await main.click('[data-testid="vault-revert-confirm"]')
  await waitFor(() => latest('vault/revert'))
  assert.deepEqual(latest('vault/revert').params, { id: '24'.repeat(32), revision: 'r0' })
  // dMsg's own key reads, and offers nothing to change.
  await main.click('[data-testid="vault-list"] >> text=Agent ID smoke')
  await main.waitForSelector('[data-testid="vault-managed"]')
  assert.equal(await main.locator('[data-testid="vault-edit-open"]').count(), 0)
  // The security check lists what it flags.
  await main.click('[data-testid="vault-scope-health"]')
  await main.waitForSelector('[data-testid="vault-list"] >> text=Smoke login 2')
  assert.equal(await main.locator('[data-testid="vault-list"] li').count(), 1)
  await main.click('[data-testid="vault-scope-all"]')
  await main.keyboard.press(`${mod}+n`)
  await main.waitForSelector('[data-testid="vault-new-dialog"]')
  await main.click('[data-testid="vault-type-login"]')
  await main.getByTestId('field-password-generate').click()
  const slider = main.getByTestId('generator-length').getByRole('slider')
  await slider.focus()
  await main.keyboard.press('Home')
  assert.equal(await slider.getAttribute('aria-valuenow'), '8')
  await main.keyboard.press('End')
  assert.equal(await slider.getAttribute('aria-valuenow'), '64')
  await main.keyboard.press('ArrowLeft')
  assert.equal(await slider.getAttribute('aria-valuenow'), '63')
  await formMatrix(app, main, shots, 'slider', '[data-testid="generator"]')
  await main.evaluate(() => window.dmsg.setLocale('ar'))
  await main.waitForSelector('html[dir="rtl"]')
  await slider.focus()
  await main.keyboard.press('Home')
  await main.keyboard.press('ArrowLeft')
  assert.equal(await slider.getAttribute('aria-valuenow'), '9')
  await main.evaluate(() => window.dmsg.setLocale('en'))
  await main.waitForSelector('html[lang="en"]')
  await slider.focus()
  await main.keyboard.press('Escape')
  await main.getByTestId('generator').waitFor({ state: 'detached' })
  assert.equal(await main.getByTestId('vault-new-dialog').isVisible(), true)
  // Date and month values stay calendar strings in the actual item editor.
  await main.getByTestId('vault-type-api').click()
  await main.getByTestId('vault-title').fill('Date validation')
  await main.getByTestId('field-expires').fill('2026-02-30')
  assert.equal(await main.getByTestId('vault-add').isDisabled(), true)
  await main.getByTestId('field-expires-calendar').click()
  await main.getByTestId('field-expires-popover').waitFor()
  await main.locator('[data-testid="field-expires-popover"] [data-date]:not([data-disabled])').first().click()
  assert.equal(await main.getByTestId('field-expires').getAttribute('aria-invalid'), 'false')
  await main.getByTestId('vault-type-card').click()
  await main.getByTestId('vault-new-discard').click()
  await main.getByTestId('field-expiry').fill('2027-05')
  await main.getByTestId('field-expiry-calendar').click()
  await main.locator('[data-month="2027-06"]').click()
  assert.equal(await main.getByTestId('field-expiry').inputValue(), '2027-06')
  await main.getByTestId('vault-type-login').click()
  await main.getByTestId('vault-new-discard').click()

  await main.fill('[data-testid="vault-new-dialog"] [data-testid="vault-title"]', 'New login')
  await main.fill('[data-testid="field-password"]', 'new-secret')
  await settled(main, '[data-testid="vault-new-dialog"]')
  await main.screenshot({ path: join(shots, 'vault-new.png') })
  // The button clicked turns a ring while its call is under way.
  const release = hold('vault/create')
  await main.click('[data-testid="vault-add"]')
  await main.waitForSelector('[data-testid="vault-add"][data-pending]')
  assert.ok(await main.getByTestId('vault-title').isDisabled())
  assert.ok(await main.getByTestId('vault-type-api').isDisabled())
  await main.keyboard.press('Escape')
  await main.keyboard.press(`${mod}+2`)
  assert.ok(await main.getByTestId('vault-new-dialog').isVisible())
  await main.locator('[data-testid="vault-new-dialog"]').screenshot({ path: join(shots, 'vault-new-pending.png') })
  await release()
  await waitFor(() => latest('vault/create'))
  assert.equal(latest('vault/create').params.type, 'login')
  assert.deepEqual(
    latest('vault/create').params.changes.fields.find((f) => f.id === 'password'),
    { id: 'password', type: 'concealed', label: '', section: '', value: 'new-secret' }
  )
  await main.waitForSelector('[data-testid="vault-item-title"] >> text=New login')
  // A key pasted over several lines keeps every line.
  const pem = '-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIA\n-----END PRIVATE KEY-----'
  await main.keyboard.press(`${mod}+n`)
  await main.click('[data-testid="vault-type-key"]')
  await main.fill('[data-testid="vault-new-dialog"] [data-testid="vault-title"]', 'Deploy key')
  await main.fill('[data-testid="field-key"]', pem)
  await main.click('[data-testid="vault-add"]')
  await waitFor(() => latest('vault/create')?.params.type === 'key')
  assert.equal(latest('vault/create').params.changes.fields[0].value, pem)
  await main.waitForSelector('[data-testid="vault-new-dialog"]', { state: 'detached' })
  // Closing a new item with something typed asks first.
  await main.keyboard.press(`${mod}+n`)
  await main.fill('[data-testid="vault-new-dialog"] [data-testid="vault-title"]', 'Half typed')
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="vault-new-leave"]')
  await main.click('[data-testid="vault-new-discard"]')
  await main.waitForSelector('[data-testid="vault-new-dialog"]', { state: 'detached' })
  // Closing while a file is being read must not revive its preview later.
  await main.click('[data-testid="vault-tools-menu"]')
  await main.click('[data-testid="vault-import-open"]')
  const finishPreview = hold('vault/import_preview')
  await answer('__open', join(picks, 'abandoned.csv'))
  await main.click('[data-testid="vault-import-choose"]')
  await waitFor(() => latest('vault/import_preview')?.params.path === join(picks, 'abandoned.csv'))
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="vault-import"]', { state: 'detached' })
  await finishPreview()
  await main.click('[data-testid="vault-tools-menu"]')
  await main.click('[data-testid="vault-import-open"]')
  await main.waitForSelector('[data-testid="vault-import-choose"]:enabled')
  assert.equal(await main.locator('[data-testid="vault-import-items"]').count(), 0)
  // An import reads the export the person picked and adds the ticked items.
  await answer('__open', join(picks, 'export.csv'))
  await main.click('[data-testid="vault-import-choose"]')
  await main.waitForSelector('[data-testid="vault-import-items"] >> text=Imported mail')
  assert.equal(await main.locator('[data-testid="vault-import-tick"][data-state="checked"]').count(), 1)
  const attachments = main.getByTestId('vault-import-attachment')
  assert.equal(await attachments.count(), 3)
  assert.equal(await attachments.nth(1).isDisabled(), true)
  assert.equal(await attachments.nth(2).isDisabled(), true)
  await attachments.first().check()
  await main.getByTestId('vault-import-tick').first().uncheck()
  assert.equal(await attachments.first().isDisabled(), true)
  await main.getByTestId('vault-import-tick').first().check()
  await attachments.first().uncheck()
  await main.getByTestId('vault-import').screenshot({ path: join(shots, 'controls-import.png') })

  assert.match(await main.textContent('[data-testid="vault-import-incomplete"]'), /not imported/)
  // Replacing the file clears its old selection; cancelling that picker leaves no stale preview.
  await answer('__open', null)
  await main.click('[data-testid="vault-import-rechoose"]')
  await main.waitForSelector('[data-testid="vault-import-choose"]:enabled')
  await answer('__open', join(picks, 'export.csv'))
  await main.click('[data-testid="vault-import-choose"]')
  await main.waitForSelector('[data-testid="vault-import-items"]')
  const finishAdd = hold('vault/import')
  await main.click('[data-testid="vault-import-add"]')
  await waitFor(() => held.get('vault/import'))
  // A CSV has no attachments; the library folder they would go to stays the root.
  assert.deepEqual(latest('vault/import').params, { path: join(picks, 'export.csv'), digest: 'd1', picks: [0], attachments: [], folder: 'root' })
  // Closing while the daemon imports still reports what it added.
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="vault-import"]', { state: 'detached' })
  await finishAdd()
  await main.waitForSelector('text=Imported 1 items')
  // The main process rejects an obsolete preview, including after a session change,
  // and consumes a preview before awaiting the daemon's reply.
  await answer('__open', join(picks, 'export.csv'))
  const oldPreview = await main.evaluate(() => window.dmsg.vaultImportPreview())
  // WebSocket delivery is asynchronous. Observe the public event after the main
  // process invalidates its preview before asserting that the old token is refused.
  await main.evaluate(() => {
    window.__importSessionChanged = false
    const off = window.dmsg.onEvent((event) => {
      if (event.type === 'session/changed') { window.__importSessionChanged = true; off() }
    })
  })
  emit('session/changed')
  await main.waitForFunction(() => window.__importSessionChanged === true)
  await assert.rejects(main.evaluate((session) => window.dmsg.vaultImport(session, [0]), oldPreview.session), /VERSION_CONFLICT/)
  await answer('__open', join(picks, 'export.csv'))
  const freshPreview = await main.evaluate(() => window.dmsg.vaultImportPreview())
  await assert.rejects(main.evaluate((session) => window.dmsg.vaultImport(session, [0]), oldPreview.session), /VERSION_CONFLICT/)
  const finishImport = hold('vault/import')
  const emptyImport = main.evaluate((session) => window.dmsg.vaultImport(session, []), freshPreview.session)
  await waitFor(() => held.get('vault/import'))
  await assert.rejects(main.evaluate((session) => window.dmsg.vaultImport(session, []), freshPreview.session), /VERSION_CONFLICT/)
  await finishImport()
  await emptyImport
  // Many items at once: a tag for two of them.
  const chooseHeld = { modifiers: [process.platform === 'darwin' ? 'Meta' : 'Control'] }
  await main.click('[data-testid="vault-list"] >> text=Smoke note')
  await main.click('[data-testid="vault-list"] >> text=New login', chooseHeld)
  await main.click('[data-testid="vault-batch-tag"]')
  await main.fill('[data-testid="vault-batch-tags-input"] input', 'shared')
  await main.press('[data-testid="vault-batch-tags-input"] input', 'Enter')
  await main.click('[data-testid="vault-batch-tags-save"]')
  await waitFor(() => latest('vault/tags'))
  const { ids: taggedItems, add: addedTags } = latest('vault/tags').params
  assert.deepEqual([...taggedItems].sort(), ['22'.repeat(32), 'c0'.repeat(32)])
  assert.deepEqual(addedTags, ['shared'])
  await main.click('[data-testid="vault-batch-done"]')
  await main.waitForSelector('[data-testid="vault-batch"]', { state: 'detached' })
  await main.click('[data-testid="vault-conflicts-review"]')
  await main.waitForSelector('[data-testid="conflict-dialog"] >> text=from the laptop')
  await settled(main, '[data-testid="conflict-dialog"]')
  await main.screenshot({ path: join(shots, 'vault-conflict.png') })
  await main.click('[data-testid="conflict-pick-theirs"][data-part="notes"]')
  await main.click('[data-testid="conflict-merge"]')
  await waitFor(() => latest('vault/resolve'))
  assert.deepEqual(latest('vault/resolve').params, { key: `${'22'.repeat(32)}:r9`, keep: 'merge', picks: { notes: 'theirs' } })
  await main.waitForSelector('[data-testid="conflict-dialog"]', { state: 'detached' })

  // The palette finds an item by its title.
  await main.keyboard.press(`${mod}+k`)
  await main.fill('[data-testid="palette-input"]', 'Smoke login 2')
  await main.getByTestId('palette').getByRole('option').filter({ hasText: 'Smoke login 2' }).waitFor()
  await main.keyboard.press('Enter')
  await main.waitForSelector('[data-testid="vault-item-title"] >> text=Smoke login 2')

  // A list captured before locking cannot repopulate the locked view.
  const releaseOldVault = hold('vault/list')
  emit('sync/changed')
  await waitFor(() => typeof held.get('vault/list') === 'function')
  session = 'locked'
  emit('session/changed', { state: 'locked' })
  await main.waitForSelector('[data-testid="vault-locked"]')
  await releaseOldVault()
  await main.waitForSelector('[data-testid="vault-locked"]')
  assert.equal(await main.locator('[data-testid="vault-inspector"]').count(), 0)
  session = 'unlocked'
  emit('session/changed', { state: 'unlocked' })
  await main.waitForSelector('[data-testid="vault-list"] >> text=Smoke login 2')

  // Files: a file enters the library through the main process's dialog into
  // the folder shown and shows its way in; a file a page made has no path,
  // so it never reaches the daemon. The open file shows its status, and a
  // row's menu moves it to the trash, which lists it.
  // Until the daemon answers, which other work may delay, the list says it
  // is reading, never that the library is empty.
  const listing = hold('files/list')
  await main.click('nav >> text=/^(Files|文件)$/')
  await main.waitForSelector('[data-testid="files-loading"]')
  assert.equal(await main.locator('[data-testid="files-empty"]').count(), 0)
  await listing()
  await filesFlow({ app, main, shots, methods, hold, waitFor, calls, emit, formMatrix, setSession: value => { session = value } })
  await main.waitForSelector('[data-testid="files-list"] >> text=report.pdf')
  assert.equal(await main.locator('[data-testid="files-loading"]').count(), 0)
  const finishCloudQuota = hold('files/cloud_usage')
  await main.click('[data-testid="files-scope-cloud"]')
  await main.waitForSelector('[data-testid="files-cloud-empty"]')
  await main.click('[data-testid="files-scope-root"]')
  await main.waitForSelector('[data-testid="files-list"] >> text=report.pdf')
  // Slow cloud quota cannot delay the cached cloud list or local navigation.
  await finishCloudQuota()
  await main.click('[data-testid="files-list"] >> text=report.pdf')
  await main.waitForSelector('[data-testid="files-status"] >> text=/Backed up/')
  await main.click('[data-testid="files-share-menu"]')
  await main.click('[data-testid="files-link"]')
  await main.waitForSelector('[data-testid="files-link-create"]:enabled')
  assert.match(await main.textContent('[data-testid="files-link-dialog"]'), /new encrypted copy/)
  assert.match(await main.textContent('[data-testid="files-link-dialog"]'), /charged to me/)
  // The core refuses a short password, so the form says so and waits.
  await main.getByTestId('files-link-password').fill('eleven char')
  await main.getByTestId('files-link-dialog').getByText('Use at least 12 characters.').waitFor()
  assert.ok(await main.getByTestId('files-link-create').isDisabled())
  await main.getByTestId('files-link-dialog').screenshot({ path: join(shots, 'files-link-short-password.png') })
  await main.getByTestId('files-link-password').fill('fixture-secret')
  assert.equal(await main.getByTestId('files-link-password').getAttribute('data-shown'), 'false')
  await main.getByTestId('files-link-dialog').getByRole('button', { name: 'Show what you typed', exact: true }).click()
  assert.equal(await main.getByTestId('files-link-password').getAttribute('data-shown'), 'true')
  await main.getByTestId('files-link-dialog').screenshot({ path: join(shots, 'controls-share-password.png') })
  await main.getByTestId('files-link-create').click()
  await waitFor(() => calls.some((c) => c.method === 'files/share_link'))
  await main.waitForSelector('[data-testid="files-link-create"]:enabled')
  assert.equal(await main.getByTestId('files-link-password').inputValue(), 'fixture-secret')
  assert.equal(await main.getByTestId('files-link-dialog').getByRole('alert').count(), 1)
  await main.getByTestId('files-link-create').click()
  await main.getByTestId('files-link-url').waitFor()
  assert.equal(await main.getByTestId('files-link-password').count(), 0)
  await main.getByTestId('files-link-dialog').getByRole('button', { name: 'Done', exact: true }).click()
  await main.getByTestId('files-share-menu').click()
  await main.getByTestId('files-link').click()
  assert.equal(await main.getByTestId('files-link-password').inputValue(), '')
  const lateLink = hold('files/share_link')
  await main.getByTestId('files-link-password').fill('late-fixture-secret')
  await main.getByTestId('files-link-create').click()
  await waitFor(() => held.get('files/share_link'))
  await main.getByTestId('files-link-dialog').getByRole('button', { name: 'Cancel', exact: true }).click()
  await main.getByTestId('files-share-menu').click()
  await main.getByTestId('files-link').click()
  await lateLink()
  await main.waitForSelector('[data-testid="files-link-create"]:enabled')
  assert.equal(await main.getByTestId('files-link-url').count(), 0)
  assert.equal(await main.getByTestId('files-link-password').inputValue(), '')


  await main.locator('[data-testid="files-link-dialog"]').getByRole('button',{name:'Cancel',exact:true}).click()
  await main.waitForSelector('[data-testid="files-link-dialog"]',{state:'detached'})
  await main.screenshot({ path: join(shots, 'files.png') })
  // A backup under way is cancelled from its card, which then leaves.
  backupJobs.push({ file: '23'.repeat(32), version: 'v1', upload_id: '72'.repeat(32), size: 1234, sent: 1, chunks: 4, created_at: Date.now(), error: null })
  emit('files/changed')
  await main.waitForSelector('[data-testid="files-job"][data-kind="backup"] >> text=report.pdf')
  await main.locator('[data-testid="files-job"][data-kind="backup"]').screenshot({ path: join(shots, 'files-backup-job.png') })
  await main.click('[data-testid="files-job"][data-kind="backup"] [data-testid="files-job-cancel"]')
  await waitFor(() => latest('files/backup_cancel'))
  assert.deepEqual(latest('files/backup_cancel').params, { id: '23'.repeat(32), version: 'v1' })
  await main.waitForSelector('[data-testid="files-job"][data-kind="backup"]', { state: 'detached' })
  const addFrom = async (item) => {
    await main.click('[data-testid="files-add-menu"]')
    await main.click(`[data-testid="${item}"]`)
  }
  await answer('__open', join(picks, 'release.tar'))
  await addFrom('files-add')
  await main.waitForSelector('[data-testid="files-job"][data-stage="done"] >> text=release.tar')
  assert.deepEqual(latest('files/import').params, { paths: [join(picks, 'release.tar')], folder: 'root', keep_both: false })
  await main.waitForSelector('[data-testid="files-name"] >> text=release.tar')
  // The same name again: the main process asks, and Keep Both stands the
  // file beside the first one.
  await answer('__open', join(picks, 'release.tar'))
  await answer('__box', 1)
  await addFrom('files-add')
  await waitFor(() => latest('files/import').params.keep_both === true)
  await main.waitForSelector('[data-testid="files-list"] >> text=release (2).tar')
  // Delete moves the selected row to the trash, and the notice takes it back.
  await main.click('[data-testid="files-list"] >> text=release (2).tar')
  await main.keyboard.press('Delete')
  await waitFor(() => latest('files/trash')?.params.ids[0] === '2a'.repeat(32))
  await main.click('[data-testid="files-trashed"] [data-testid="toast-action"]')
  await waitFor(() => latest('files/restore'))
  assert.deepEqual(latest('files/restore').params, { ids: ['2a'.repeat(32)] })
  await main.waitForSelector('[data-testid="files-list"] >> text=release (2).tar')
  const imports = calls.filter((c) => c.method === 'files/import').length
  await main.evaluate(() => {
    const transfer = new DataTransfer()
    transfer.items.add(new File(['made up'], 'made-up.txt'))
    const list = document.querySelector('[data-testid="files-list"]')
    for (const type of ['dragenter', 'dragover', 'drop']) list.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer }))
  })
  await main.waitForSelector('[data-testid="files-job"][data-stage="error"] >> text=made-up.txt')
  assert.equal(calls.filter((c) => c.method === 'files/import').length, imports)
  await main.click('[data-testid="files-list"] >> text=release.tar', { button: 'right' })
  await main.click('[data-testid="files-row-menu"] >> text=/Move to trash/')
  await waitFor(() => latest('files/trash'))
  assert.deepEqual(latest('files/trash').params, { ids: ['26'.repeat(32)] })
  await main.click('[data-testid="files-scope-trash"]')
  await main.waitForSelector('[data-testid="files-trash"] >> text=release.tar')
  // Deleting for good asks first; what leaves the trash leaves the selection.
  await main.click('[data-testid="files-trash-pick"]')
  await main.waitForSelector('[data-testid="files-trash-purge-picked"]')
  await main.click('[data-testid="files-trash-purge"]')
  await main.waitForSelector('[data-testid="files-purge-dialog"]')
  assert.equal(calls.filter((c) => c.method === 'files/purge').length, 0)
  await main.click('[data-testid="files-purge-confirm"]')
  await waitFor(() => latest('files/purge'))
  assert.deepEqual(latest('files/purge').params, { ids: ['26'.repeat(32)] })
  await main.waitForSelector('[data-testid="files-trash"] >> text=release.tar', { state: 'detached' })
  await main.waitForSelector('[data-testid="files-trash-purge-picked"]', { state: 'detached' })
  await main.click('[data-testid="files-scope-root"]')
  // A picked folder's card ends with the import, though its files carry
  // their own names; a row's menu then moves a file into that folder.
  await answer('__open', join(picks, 'develop'))
  await addFrom('files-add-folder')
  await main.waitForSelector('[data-testid="files-job"][data-stage="done"] >> text=develop')
  assert.deepEqual(latest('files/import').params, { paths: [join(picks, 'develop')], folder: 'root', keep_both: false })
  await main.waitForSelector('[data-testid="files-list"] >> text=deploy.pem')
  await main.click('[data-testid="files-list"] >> text=report.pdf', { button: 'right' })
  await main.click('[data-testid="files-row-menu"] >> text=/Move to…/')
  await main.click('[data-testid="files-folder-dialog"] >> text=develop')
  await main.click('[data-testid="files-folder-pick"]')
  await waitFor(() => latest('files/move'))
  assert.deepEqual(latest('files/move').params, { ids: ['23'.repeat(32)], folder: '29'.repeat(32) })
  // A selected folder shows what lies under it.
  await main.click('[data-testid="files-list"] [data-kind="folder"] >> text=develop')
  await main.waitForSelector('[data-testid="files-folder-facts"] >> text=/files/')
  await settled(main, '[data-testid="files-folder-detail"]')
  await main.screenshot({ path: join(shots, 'files-folder.png') })
  await main.click('nav >> text=/^(Vault|保险库)$/')

  // Signatures: an application action and attestation bundles enter and
  // leave only through the main process's dialogs.
  await main.click('text=/Signatures|签名与授权/')
  await main.click('[data-testid="approvals-tab-sign"]')
  await answer('__open', join(picks, 'action.cbor'))
  await main.click('[data-testid="sign-action"]')
  await approval.waitForSelector('[data-testid="approval-command"]', { timeout: 20_000 })
  // The schema's wording, not the command's name, and every field by its label.
  assert.equal(await approval.textContent('[data-testid="approval-command"]'), 'Review the listing')
  assert.equal(await approval.textContent('[data-testid="approval-app"]'), 'token-list')
  assert.match(await approval.textContent('[data-testid="approval-fields"]'), /Score\s*5[\s\S]*Publish now\s*Yes, publish/)
  await approval.screenshot({ path: join(shots, 'app-action.png') })

  // Readiness: what signing here needs, and the way to turn formal approval on.
  await main.waitForSelector('[data-testid="readiness-state"] >> text=Ready')
  await main.waitForSelector('[data-testid="readiness-formal"] [data-testid="formal-off"]')
  // A statement about a local file: its path reaches the daemon only from
  // the main process's dialog, and the approval window names the file.
  await main.click('[data-testid="statement-profile"] [data-value="file_statement"]')
  await main.fill('[data-testid="statement-text"]', 'I approve release 2.0')
  assert.match(await main.textContent('[data-testid="statement-bytes"]'), /21 \/ 4,?096.*UTF-8/)
  await answer('__open', join(picks, 'release.tar'))
  await main.click('[data-testid="statement-file"]')
  await approval.waitForSelector('[data-testid="approval-file"] >> text=release.tar', { timeout: 20_000 })
  const fileRequest = latest('attest/request').params
  assert.deepEqual(
    { profile: fileRequest.statement.profile, text: fileRequest.statement.text, file: fileRequest.file, sha256: fileRequest.statement.sha256 },
    { profile: 'file_statement', text: 'I approve release 2.0', file: join(picks, 'release.tar'), sha256: undefined }
  )
  // A window cannot name a local file itself.
  await main.evaluate(() => window.dmsg.call('attest/request', { statement: { profile: 'digest', sha256: '5c'.repeat(32) }, file: '/etc/hosts' }))
  assert.equal(latest('attest/request').params.file, undefined)
  // A digest given as such: only the digest is confirmed until the person
  // compares a file of theirs with it, which changes nothing approved.
  await main.click('[data-testid="statement-profile"] [data-value="digest"]')
  await main.fill('[data-testid="statement-sha256"]', '5b'.repeat(32))
  await main.click('[data-testid="statement-digest"]')
  await approval.waitForSelector('[data-testid="approval-check-file"]', { timeout: 20_000 })
  await answer('__open', join(picks, 'release.tar'))
  await approval.click('[data-testid="approval-check-file"]')
  await approval.waitForSelector('[data-testid="approval-file-check"] >> text=release.tar matches the digest')
  assert.deepEqual(latest('approval/check_file').params, { id: '9b'.repeat(32), path: join(picks, 'release.tar') })
  await approval.screenshot({ path: join(shots, 'digest-check.png') })

  // Requests: waiting ones open or, when this device's clients made them,
  // are withdrawn; decided ones open read-only.
  await main.click('[data-testid="approvals-tab-requests"]')
  const historyReadsBefore = calls.filter((c) => c.method === 'attest/history').length
  const listReadsBefore = calls.filter((c) => c.method === 'approval/list' && c.params?.all).length
  emit('approval/changed')
  await waitFor(() => calls.filter((c) => c.method === 'approval/list' && c.params?.all).length > listReadsBefore)
  assert.equal(calls.filter((c) => c.method === 'attest/history').length, historyReadsBefore)
  await main.waitForSelector('[data-testid="waiting-list"] >> text=I approve release 2.0')
  await main.locator('[data-testid="waiting-list"] li', { hasText: 'I approve release 2.0' }).locator('[data-testid="request-cancel"]').click()
  await main.getByTestId('withdraw-confirm').click()
  await waitFor(() => latest('approval/cancel'))
  assert.deepEqual(latest('approval/cancel').params, { id: '9a'.repeat(32) })
  await main.waitForSelector('[data-testid="history-list"] >> text=Withdrawn')
  await main.screenshot({ path: join(shots, 'requests.png') })

  // Discarding a checkout leaves its decided request in history. It opens
  // read-only with a missing-detail notice, never fabricated payment terms.
  const discarded = { ...checkoutRequest, id: '9c'.repeat(32), source: 'gui', type: 'checkout', kind: 'payment', state: 'cancelled', detail: null }
  requests.set(discarded.id, discarded)
  emit('approval/changed')
  const missingDetail = 'The related operation is no longer saved.'
  const discardedRow = main.locator('[data-testid="history-list"] li', { hasText: missingDetail })
  await discardedRow.waitFor()
  assert.equal(await main.locator('[data-testid="approvals-error"]').count(), 0)
  await discardedRow.locator('[data-testid="history-open"]').click()
  await approval.waitForSelector('[data-testid="approval-detail-unavailable"]')
  assert.match(await approval.textContent('[data-testid="approval-outcome"]'), /Withdrawn/)
  assert.equal(await approval.locator('[data-testid="approval-amount"]').count(), 0)
  assert.equal(await approval.locator('[data-testid="approve"]').count(), 0)

  const bundle = join(profile, 'bundle-out.json')
  await answer('__save', bundle)
  const finishSignatureHistory = hold('attest/history')
  await main.click('[data-testid="approvals-tab-bundles"]')
  await waitFor(() => held.get('attest/history'))
  // A slow archive read cannot hold up a newer pending-request list.
  await main.click('[data-testid="approvals-tab-requests"]')
  const currentListReads = calls.filter((c) => c.method === 'approval/list' && c.params?.all).length
  emit('approval/changed')
  await waitFor(() => calls.filter((c) => c.method === 'approval/list' && c.params?.all).length > currentListReads)
  await main.waitForSelector('[data-testid="history-list"] >> text=Withdrawn')
  await finishSignatureHistory()
  await main.click('[data-testid="approvals-tab-bundles"]')
  // The account's other devices' signatures arrive with the account.
  await main.waitForSelector('[data-testid="signed-list"] >> text=Another device')
  await main.locator('[data-testid="signed-list"] li', { hasText: 'Signed before' }).locator('text=/^(Export bundle|导出证据包)$/').click()
  await main.waitForSelector('[data-testid="approvals-notice"]')
  assert.equal(JSON.parse(await readFile(bundle, 'utf8')).request_id, 'e1'.repeat(32))
  await answer('__open', join(picks, 'bundle.json'))
  await main.click('[data-testid="verify-bundle"] button >> text=/^(Verify a bundle|核验证据包)$/')
  await main.waitForSelector('[data-testid="verify-report"]')
  assert.ok((await main.textContent('[data-testid="verify-report"]')).includes('https://dmsg.net'))
  assert.equal(await main.textContent('[data-testid="verify-result"]'), 'The bundle verifies')
  const signerProfile = `https://dmsg.net/${account}`
  assert.equal(await main.getAttribute('[data-testid="verify-signer-profile"]', 'href'), signerProfile)
  await main.click('[data-testid="verify-signer-profile"]')
  for (let i = 0; i < 50 && !(await app.evaluate(() => globalThis.__opened)).includes(signerProfile); i++) await new Promise((r) => setTimeout(r, 100))
  assert.ok((await app.evaluate(() => globalThis.__opened)).includes(signerProfile))
  await app.evaluate(() => { globalThis.__opened.pop() })
  // Against a changed file, each check reports on its own: the content fails, the signature stands.
  await answer('__open', join(picks, 'bundle.json'))
  await answer('__open', join(picks, 'release.tar'))
  await main.click('[data-testid="verify-bundle"] button >> text=/^(Verify with the original file|连同原文件核验)$/')
  await main.waitForSelector('[data-testid="verify-result"] >> text=The bundle does not verify')
  assert.match(await main.textContent('[data-testid="verify-checks"]'), /Content\s*The file does not match the signed digest[\s\S]*Signature/)
  const report = join(profile, 'report.json')
  await answer('__save', report)
  await main.click('[data-testid="verify-save"]')
  await waitFor(() => {
    try {
      return JSON.parse(readFileSync(report, 'utf8')).content === 'mismatch'
    } catch {
      return false
    }
  })
  // One of the account's own, verified in place as a recipient would its bundle.
  await main.locator('[data-testid="signed-list"] li', { hasText: 'Signed on the laptop' }).locator('[data-testid="signed-verify"]').click()
  await main.waitForSelector('[data-testid="verify-result"] >> text=The bundle verifies')
  assert.equal(latest('attest/export').params.execution, 'e2'.repeat(32))
  await main.screenshot({ path: join(shots, 'signatures.png') })

  // Authorizations: what is in force, each managed where it lives.
  const finishGrantBrowsers = hold('connect/pairings')
  const finishGrantCredentials = hold('agent/credentials')
  const principalReads = calls.filter((c) => c.method === 'agent/principal').length
  await main.click('[data-testid="approvals-tab-grants"]')
  await main.waitForSelector('[data-testid="grants-devices"] >> text=This device')
  await waitFor(() => held.get('connect/pairings') && held.get('agent/credentials'))
  assert.equal(calls.filter((c) => c.method === 'agent/principal').length, principalReads)
  await finishGrantBrowsers()
  await finishGrantCredentials()
  await main.waitForSelector('[data-testid="grants-agents"]')
  await main.screenshot({ path: join(shots, 'authorizations.png') })
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, 1)

  // Local accounts render without waiting for the account's network read.
  const sessionPairingReads = calls.filter((c) => c.method === 'connect/pairings').length
  const finishSessionAccount = hold('account/show')
  await main.click('nav >> text=/Settings|设置/')
  await main.waitForSelector('[data-testid="session-state"]')
  await main.waitForSelector('[data-testid="settings-legacy"]')
  assert.equal(await main.getByTestId('local-accounts').count(), 0)
  await waitFor(() => held.get('account/show'))
  assert.equal(calls.filter((c) => c.method === 'connect/pairings').length, sessionPairingReads)
  await finishSessionAccount()
  // A slow poll cannot overlap or keep running after leaving Browsers.
  await main.click('[data-testid="settings-browsers"]')
  await main.waitForSelector('[data-testid="pairings"]')
  const finishCandidates = hold('connect/candidates')
  await main.click('[data-testid="browser-copy"]')
  await waitFor(() => held.get('connect/candidates'))
  const candidateReads = calls.filter((c) => c.method === 'connect/candidates').length
  await new Promise((r) => setTimeout(r, 2200))
  assert.equal(calls.filter((c) => c.method === 'connect/candidates').length, candidateReads)
  await main.click('[data-testid="settings-session"]')
  await finishCandidates()
  await main.click('[data-testid="settings-browsers"]')
  await main.waitForSelector('[data-testid="pairings"]')
  assert.equal(await main.locator('[data-testid="browser-grant"]').count(), 0)
  await main.click('[data-testid="browser-copy"]')
  await main.waitForSelector('[data-testid="browser-grant"]')
  await main.click('[data-testid="browser-grant"]')
  await waitFor(() => latest('connect/grant'))
  assert.equal(latest('connect/grant').params.human, true)
  // Files: allowing the disk mount asks in a system dialog, and the main
  // process writes the choice for the daemon to read.
  await main.click('[data-testid="settings-files"]')
  await main.getByTestId('files-settings-edit').click()
  const finishOldPreferences = hold('files/preferences')
  emit('files/changed')
  await waitFor(() => held.get('files/preferences'))
  await answer('__box', 0)
  await main.click('[data-testid="files-settings-mount"]')
  await main.getByTestId('files-settings-save').click()
  await waitFor(() => latest('files/preferences_reload'))
  assert.deepEqual(JSON.parse(await readFile(join(profile, 'home', 'preferences.json'), 'utf8')), { files_mount: true })
  await finishOldPreferences()
  await main.getByTestId('files-settings-edit').click()
  await main.waitForSelector('[data-testid="files-settings-mount"][aria-checked="true"]')
  await main.keyboard.press('Escape')
  // About dMsg: the app's version; a development run checks for no updates,
  // and only the main window reaches them.
  await main.click('[data-testid="settings-about"]')
  await main.waitForSelector('[data-testid="about"]')
  assert.equal(await main.textContent('[data-testid="app-version"]'), await app.evaluate(({ app }) => app.getVersion()))
  assert.equal((await main.textContent('[data-testid="update-state"]')).trim(), 'A development run does not check for updates')
  assert.equal(await main.locator('[data-testid="check-updates"]').count(), 0)
  assert.equal((await main.evaluate(() => window.dmsg.checkUpdates())).kind, 'off')
  await assert.rejects(approval.evaluate(() => window.dmsg.checkUpdates()), /FORBIDDEN/)
  // Unlocked without a login, account security says it needs one and offers it.
  noLogin = true
  await main.click('[data-testid="settings-security"]')
  await main.waitForSelector('[data-testid="security-needs-login"] [data-testid="security-login"]')
  noLogin = false
  emit('session/changed', { state: 'unlocked' })
  await main.waitForSelector('[data-testid="logins"]')
  await main.waitForSelector('[data-testid="security-needs-login"]', { state: 'detached' })
  // An edit under way stays when the daemon's events reload the page.
  await main.getByTestId('security-policy-edit').click()
  await main.fill('[data-testid="daily-executions"]', '7')
  assert.equal(await main.getByTestId('daily-executions').evaluate((el) => el.labels.length), 1)
  await main.getByTestId('daily-executions').fill('invalid')
  assert.equal(await main.getByTestId('daily-executions').getAttribute('aria-invalid'), 'true')
  await formMatrix(app, main, shots, 'settings-security', '[data-testid="daily-executions"]')
  await main.getByTestId('daily-executions').fill('7')
  assert.notEqual(await main.getByTestId('daily-executions').getAttribute('aria-invalid'), 'true')

  const securityReads = calls.filter((c) => c.method === 'account/security').length
  emit('approval/changed')
  await waitFor(() => calls.filter((c) => c.method === 'account/security').length > securityReads)
  await new Promise((r) => setTimeout(r, 300))
  assert.equal(await main.inputValue('[data-testid="daily-executions"]'), '7')
  await main.keyboard.press('Escape')
  await main.getByTestId('security-approve-login').click()
  await main.fill('[data-testid="approve-request"]', 'binding-token')
  await main.fill('[data-testid="approve-shown"]', 'aaaaa-aa')
  await main.getByTestId('security-submit').click()
  await approval.waitForSelector('[data-testid="approval-principal"]', { timeout: 20_000 })
  assert.equal(await approval.textContent('[data-testid="approval-principal"]'), 'aaaaa-aa')
  await approval.screenshot({ path: join(shots, 'bind-login.png') })
  // An approval key is registered through the approval center too; keys
  // can be required only once this device has one.
  await main.waitForSelector('[data-testid="approval-keys"]')
  await main.getByTestId('security-key-transfer').getByRole('button').click()
  await main.getByRole('button', { name: 'Ask another device', exact: true }).click()
  await main.getByTestId('security-submit').click()
  await main.getByTestId('approval-key-token').waitFor()
  assert.equal(await main.getByTestId('approval-key-token').evaluate((el) => el.readOnly && el.labels.length === 1), true)
  await main.evaluate(() => {
    window.__clipboardWrite = navigator.clipboard.writeText.bind(navigator.clipboard)
    navigator.clipboard.writeText = async (value) => { window.__copiedRequest = value }
  })
  await main.getByTestId('approval-key-copy').click()
  assert.equal(await main.evaluate(() => window.__copiedRequest), 'fixture-device-key-request')
  await main.evaluate(() => { navigator.clipboard.writeText = window.__clipboardWrite })
  await main.keyboard.press('Escape')

  assert.equal(await main.locator('[data-testid="approval-keys-require"]').isDisabled(), true)
  await main.getByTestId('security-key-edit').click()
  await main.click('[data-testid="approval-key-register"]')
  await approval.waitForSelector('[data-testid="approval-key-id"]', { timeout: 20_000 })
  assert.equal(await approval.textContent('[data-testid="approval-key-id"]'), '5a'.repeat(32))
  assert.deepEqual(latest('device/key_register').params, { biometry_only: false, source: 'gui' })
  await approval.screenshot({ path: join(shots, 'approval-key.png') })
  // Another device is revoked only as an approval request.
  await main.click('[data-testid="settings-devices"]')
  // The snapshot's versions are technical details, folded under the list.
  await main.getByTestId('devices-technical').getByRole('button').first().click()
  await main.waitForSelector('[data-testid="security-snapshot"]')
  // The capabilities picked go to the daemon as plain values, though the
  // window keeps them as state, and the change is an approval request.
  await main.locator('[data-testid="device-capabilities"]').nth(1).click()
  await main.getByTestId('device-editor').getByRole('checkbox', { name: 'Formal approval', exact: true }).click()
  await main.click('[data-testid="capabilities-submit"]')
  await waitFor(() => latest('device/capabilities'))
  assert.deepEqual(latest('device/capabilities').params, { device: '12'.repeat(32), capabilities: ['ContentSign', 'VaultUnlock', 'FormalApprove'], source: 'gui' })
  await approval.waitForSelector('[data-testid="approval-title"] >> text=Capabilities', { timeout: 20_000 })
  // Resolve this proposal before starting another change for the same device.
  for (const request of requests.values()) if (request.type === 'device_capabilities') request.state = 'rejected'
  emit('approval/changed')
  await waitFor(() => main.getByTestId('revoke-device').isEnabled())
  await main.click('[data-testid="revoke-device"]')
  await approval.waitForSelector(`text=${'12'.repeat(32)}`, { timeout: 20_000 })
  assert.equal(latest('device/revoke').params.device, '12'.repeat(32))
  await approval.screenshot({ path: join(shots, 'approval-revoke.png') })
  await main.screenshot({ path: join(shots, 'settings.png') })
  // The public avatar: shown from a data URL, set from a picked image,
  // removed; the window never names a path itself.
  const finishProfileArchives = hold('legacy/list')
  await main.click('[data-testid="settings-profile"]')
  await waitFor(() => held.get('legacy/list'))
  await main.getByTestId('profile-edit').click()
  await main.waitForFunction(() => document.querySelector('[data-testid="profile-name"]')?.value && !document.querySelector('[data-testid="profile"] fieldset')?.disabled)
  await main.fill('[data-testid="profile-name"]', 'Draft while archives load')
  assert.equal(await main.getByTestId('profile-bio').evaluate((el) => el.labels.length), 1)
  await formMatrix(app, main, shots, 'settings-profile', '[data-testid="profile-name"]')

  await finishProfileArchives()
  await main.getByTestId('profile-import').getByRole('button').click()
  await main.waitForSelector('[data-testid="profile-use-legacy"]')
  assert.equal(await main.inputValue('[data-testid="profile-name"]'), 'Draft while archives load')
  await main.waitForSelector('[data-testid="profile-avatar"]')
  assert.equal(await main.inputValue('[data-testid="profile-avatar-url"]'), published.avatar_url)
  assert.match(await main.locator('[data-testid="avatar-set"]').innerText(), /Upload avatar|上传头像/)
  await main.click('[data-testid="profile-use-legacy"]')
  await main.waitForFunction(() => document.querySelector('[data-testid="profile-name"]').value === 'Old Panda')
  await waitFor(() => latest('profile/avatar_image')?.params.avatar_url === legacyAvatarUrl)
  await main.waitForSelector('[data-testid="profile-avatar"]')
  assert.equal(await main.inputValue('[data-testid="profile-avatar-url"]'), legacyAvatarUrl)
  assert.match(await main.locator('[data-testid="profile-avatar-url"]').locator('..').innerText(), /Avatar address|头像地址/)
  assert.equal(latest('profile/publish'), undefined)
  assert.equal(published.name, 'Smoke')
  await answer('__open', join(picks, 'me.png'))
  await main.click('[data-testid="avatar-set"]')
  await waitFor(() => latest('profile/avatar')?.params.path === join(picks, 'me.png'))
  await main.locator('[data-testid="profile"]').screenshot({ path: join(shots, 'profile.png') })
  await main.click('[data-testid="avatar-remove"]')
  assert.equal(await main.inputValue('[data-testid="profile-name"]'), 'Old Panda', 'avatar changes preserve imported drafts')
  await main.waitForSelector('[data-testid="avatar-remove"]', { state: 'detached' })
  await main.locator('[data-testid="profile"] button').filter({hasText: /Publish|发布/}).last().click()
  await waitFor(() => latest('profile/publish'))
  assert.equal(published.name, 'Smoke', 'the directory has not published the new document yet')
  assert.match(await main.locator('[data-testid="account-switcher"]').innerText(), /Smoke/)
  assert.equal(await main.locator('[data-testid="account-switcher"] img').count(), 1, 'unpublished removal does not change the sidebar')
  await main.locator('[data-testid="profile"] button').filter({hasText:/Retry|重试/}).last().click()
  await waitFor(() => latest('profile/retry'))
  assert.equal(published.name, 'Old Panda')
  assert.equal(published.links[0].name, 'Legacy link')
  assert.equal(published.extra['dmsg.link_images']['https://example.test/'], 'https://example.test/logo.png')
  assert.equal(published.avatar_url, undefined)
  await main.waitForFunction(() => document.querySelector('[data-testid="account-switcher"]')?.textContent.includes('Old Panda') && !document.querySelector('[data-testid="account-switcher"] img'))
  // A committed update whose reply was lost still needs the local journal
  // reconciled after leaving and reopening the editor.
  const publishProfile = () => main.click('[data-testid="profile-publish"]')
  const retryProfile = () => main.click('[data-testid="profile-publish"]')
  await main.waitForFunction(() => document.querySelector('[data-testid="profile-name"]').disabled === false && !document.querySelector('[data-testid="profile"] fieldset').disabled)
  losePrincipalReply = true
  await main.fill('[data-testid="profile-name"]', 'Reply lost')
  await publishProfile()
  await waitFor(() => principalUnknown)
  assert.equal(published.name, 'Reply lost')
  assert.equal(methods['agent/principal']().published, true)
  await main.keyboard.press('Escape')
  await main.click('[data-testid="settings-devices"]')
  await main.waitForSelector('[data-testid="profile"]', { state: 'detached' })
  await main.click('[data-testid="settings-profile"]')
  await main.getByTestId('profile-edit').click()
  await main.waitForFunction(() => document.querySelector('[data-testid="profile-name"]')?.value === 'Reply lost' && document.querySelector('[data-testid="profile"] fieldset')?.disabled)
  const profileWrites = calls.filter(c => c.method === 'profile/publish').length
  await retryProfile()
  await main.waitForFunction(() => !document.querySelector('[data-testid="profile"] fieldset').disabled)
  assert.equal(principalUnknown, false)
  assert.equal(calls.filter(c => c.method === 'profile/publish').length, profileWrites, 'recovery must not create another mutation')
  await main.waitForFunction(() => document.querySelector('[data-testid="account-switcher"]')?.textContent.includes('Reply lost'))
  await main.fill('[data-testid="profile-name"]', 'After reconciliation')
  await publishProfile()
  await retryProfile()
  await main.waitForFunction(() => !document.querySelector('[data-testid="profile"] fieldset').disabled)
  assert.equal(published.name, 'After reconciliation')
  // Immediate publication, including a retained legacy URL, refreshes the shell.
  deferPrincipal = false
  await main.getByTestId('profile-import').getByRole('button').click()
  await main.click('[data-testid="profile-use-legacy"]')
  await main.waitForFunction(() => document.querySelector('[data-testid="profile-name"]').value === 'Old Panda')
  await publishProfile()
  await main.waitForFunction(() => document.querySelector('[data-testid="account-switcher"]')?.textContent.includes('Old Panda') && !!document.querySelector('[data-testid="account-switcher"] img'))
  assert.equal(published.avatar_url, legacyAvatarUrl)
  assert.deepEqual(latest('profile/avatar_image').params, { avatar_url: legacyAvatarUrl })
  // Removing the avatar clears the shell's image. A late image for an older
  // publication is rejected by the daemon, which binds it to the published
  // URL and version (daemon display tests); identical reads are coalesced.
  await main.click('[data-testid="avatar-remove"]')
  await main.fill('[data-testid="profile-name"]', 'Avatar removed')
  await publishProfile()
  await main.waitForFunction(() => document.querySelector('[data-testid="account-switcher"]')?.textContent.includes('Avatar removed') && !document.querySelector('[data-testid="account-switcher"] img'))
  await assert.rejects(main.evaluate(() => window.dmsg.call('profile/avatar', { path: '/etc/hosts' })), /FORBIDDEN/)
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="profile"]', { state: 'detached' })
  // A daemon hint only refreshes; owner notifications come from the
  // daemon's queue, so a hint never notifies by itself.
  const notesBeforeHints = (await app.evaluate(() => globalThis.__notes)).length
  emit('hint', { kind: 'inbox' })
  emit('hint', { kind: 'channel' })
  await new Promise((r) => setTimeout(r, 300))
  assert.equal((await app.evaluate(() => globalThis.__notes)).length, notesBeforeHints)
  await main.click('[data-testid="settings-security"]')
  // Fast unlock turns on in Settings; the locked account then opens from the
  // keychain instead of a login.
  const logins = calls.filter((c) => c.method === 'session/login').length
  await main.click('[data-testid="fast-unlock-toggle"]')
  await waitFor(() => latest('session/fast_unlock'))
  assert.deepEqual(latest('session/fast_unlock').params, { enable: true })
  await main.waitForSelector('[data-testid="fast-unlock"] >> text=On')
  const pairingReads = calls.filter((c) => c.method === 'connect/pairings').length
  const finishOldApproval = hold('approval/show')
  emit('approval/changed')
  await waitFor(() => held.get('approval/show'))
  session = 'locked'
  emit('session/changed', { state: 'locked' })
  await main.waitForSelector('[data-testid="gate-unlock"] >> text=Fast unlock')
  // Locked, the approval window shows nothing of its request, and offers the unlock.
  await approval.waitForSelector('[data-testid="approval-locked"]')
  await finishOldApproval()
  assert.equal(await approval.locator('[data-testid="approval-title"]').count(), 0)
  assert.equal(await approval.locator('[data-testid="approval-title"]').count(), 0)
  await approval.waitForSelector('[data-testid="approval-unlock"]')
  // The hidden Browsers section does not read on a session change.
  assert.equal(calls.filter((c) => c.method === 'connect/pairings').length, pairingReads)
  await main.click('[data-testid="settings-browsers"]')
  await waitFor(() => calls.filter((c) => c.method === 'connect/pairings').length > pairingReads)
  await new Promise((r) => setTimeout(r, 300))
  assert.equal(await main.locator('text=/Error: LOCKED/').count(), 0)
  const releaseUnlock = hold('session/unlock')
  const beforeUnlock = calls.filter((c) => c.method === 'session/unlock').length
  await main.click('[data-testid="gate-unlock"]')
  await waitFor(() => typeof held.get('session/unlock') === 'function')
  await main.waitForFunction(() => document.querySelector('[data-testid="gate-unlock"]')?.disabled)
  assert.match(await main.textContent('[data-testid="gate-unlock"]'), /Unlocking/)
  await main.evaluate(() => {
    window.dispatchEvent(new Event('focus'))
    document.querySelector('[data-testid="gate-unlock"]')?.click()
  })
  assert.equal(calls.filter((c) => c.method === 'session/unlock').length, beforeUnlock + 1)
  await main.screenshot({ path: join(shots, 'unlocking.png') })
  syncing = true
  await releaseUnlock()
  assert.deepEqual(latest('session/unlock').params, { fast: true })
  await main.waitForSelector('[data-testid="gate-lock"]')
  await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('Syncing'))
  assert.equal(await main.locator('[data-testid="gate-sync"]').isDisabled(), true)
  // Local content is usable while the automatic sync is still running.
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="vault-list"]')
  await main.screenshot({ path: join(shots, 'unlock-syncing.png') })
  syncing = false
  // A network failure retries quietly for about a minute before it says so.
  lastSync = { at: Date.now(), error: 'UNAVAILABLE', failures: 1 }
  emit('sync/changed')
  await main.waitForFunction(() => !document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('Syncing'))
  assert.ok(!(await main.textContent('[data-testid="gate-sync"]')).includes('Temporarily unable to update'))
  lastSync = { at: Date.now(), error: 'UNAVAILABLE', failures: 4 }
  emit('sync/changed')
  await main.waitForFunction(() => document.querySelector('[data-testid="gate-sync"]')?.textContent.includes('Temporarily unable to update'))
  assert.equal(await main.locator('[data-testid="gate-sync"]').isDisabled(), false)
  lastSync = { at: Date.now(), error: null }
  emit('sync/changed')
  await main.keyboard.press(`${mod}+,`)
  await main.click('[data-testid="settings-session"]')
  // Unlocked again, the request comes back.
  await approval.waitForSelector('[data-testid="approval-title"]')
  assert.equal(calls.filter((c) => c.method === 'session/login').length, logins)
  // Where the Secure Enclave keeps the key, the locked window asks for Touch
  // ID once when it comes to the front; declined, it stays locked without a
  // login, and the gate asks again on request.
  fastPresence = 'biometrics'
  declineUnlock = true
  session = 'locked'
  emit('session/changed', { state: 'locked' })
  await main.waitForSelector('[data-testid="gate-unlock"] >> text=Unlock with Touch ID')
  const unlocks = calls.filter((c) => c.method === 'session/unlock').length
  await main.evaluate(() => window.dispatchEvent(new Event('focus')))
  await waitFor(() => calls.filter((c) => c.method === 'session/unlock').length === unlocks + 1)
  await main.evaluate(() => window.dispatchEvent(new Event('focus')))
  await new Promise((r) => setTimeout(r, 300))
  assert.equal(calls.filter((c) => c.method === 'session/unlock').length, unlocks + 1)
  assert.equal(await main.textContent('[data-testid="gate-state"]'), 'Locked')
  declineUnlock = false
  await main.click('[data-testid="gate-unlock"]')
  await main.waitForSelector('[data-testid="gate-lock"]')
  assert.equal(calls.filter((c) => c.method === 'session/login').length, logins)
  await main.click('[data-testid="settings-security"]')
  assert.equal(await main.textContent('[data-testid="fast-unlock-method"]'), 'Touch ID or the Mac password')
  await main.click('[data-testid="settings-session"]')
  // A workspace copied from another Mac never unlocks: the gate leads to
  // Settings, which sets it aside as a new device and keeps the copy until
  // the person deletes it.
  let movedCopies = []
  methods['device/moved_list'] = () => movedCopies
  methods['device/moved_set_aside'] = () => {
    movedCopies = [{ id: `${account}-11111111`, account, device_id: '11'.repeat(32), moved_at: Date.now(), reason: 'anchor' }]
    session = 'logged_out'
    return status()
  }
  methods['device/moved_discard'] = (p) => {
    movedCopies = movedCopies.filter((c) => c.id !== p.id)
    return null
  }
  session = 'moved'
  emit('session/changed', { state: 'moved' })
  await main.waitForSelector('[data-testid="gate-unlock"] >> text=Review copied workspace')
  assert.equal(await main.textContent('[data-testid="gate-state"]'), 'Copied from another Mac')
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('text=This workspace was copied from another Mac')
  await main.click('[data-testid="gate-unlock"]')
  await main.waitForSelector('[data-testid="moved"]')
  await formMatrix(app, main, shots, 'moved', '[data-testid="moved"]')
  await main.focus('[data-testid="moved-set-aside"]')
  await main.keyboard.press('Enter')
  await waitFor(() => latest('device/moved_set_aside'))
  await main.waitForSelector('[data-testid="moved"]', { state: 'detached' })
  await main.waitForSelector('[data-testid="moved-copies"]')
  await main.click('[data-testid="moved-discard"]')
  await main.waitForSelector('[data-testid="moved-discard-dialog"]')
  await formMatrix(app, main, shots, 'moved-discard', '[data-testid="moved-discard-dialog"]')
  await main.keyboard.press('Escape')
  await main.waitForSelector('[data-testid="moved-discard-dialog"]', { state: 'detached' })
  assert.equal(calls.filter((c) => c.method === 'device/moved_discard').length, 0)
  await main.click('[data-testid="moved-discard"]')
  await main.click('[data-testid="moved-discard-dialog-confirm"]')
  await waitFor(() => latest('device/moved_discard'))
  assert.deepEqual(latest('device/moved_discard').params, { id: `${account}-11111111` })
  await main.waitForSelector('[data-testid="moved-copies"]', { state: 'detached' })
  session = 'unlocked'
  emit('session/changed', { state: 'unlocked' })
  await main.waitForSelector('[data-testid="gate-lock"]')
  await main.getByTestId('account-switcher').click()
  await main.locator(`[data-testid="account-menu"] [data-value="${other}"]`).click()
  await waitFor(() => calls.some((c) => c.method === 'session/switch'))
  assert.deepEqual(calls.find((c) => c.method === 'session/switch').params, { account: other })
  assert.equal(calls.filter((c) => c.method === 'approval/respond').length, 1)

  // Logged out, the gate rail, the account menu and the locked vault offer
  // the login. Its dialog says why a start failed, opens the page on a
  // retry, and follows the browser's answer to the end.
  await main.click('[data-testid="account-switcher"]')
  await main.click('[data-testid="account-logout"]')
  await waitFor(() => latest('session/logout'))
  await main.waitForSelector('[data-testid="gate-unlock"] >> text=Log in')
  await main.click('[data-testid="account-switcher"]')
  assert.equal((await main.textContent('[data-testid="account-login"]')).trim(), 'Log in')
  assert.equal(await main.locator('[data-testid="account-logout"]').count(), 0)
  await main.keyboard.press('Escape')
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="vault-locked"] >> text=Log in to use dMsg on this device.')
  failLogin = true
  await main.click('[data-testid="vault-locked"] [data-testid="locked-step"]')
  await main.waitForSelector('[data-testid="login-error"] >> text=This service is temporarily unavailable')
  await settled(main, '[data-testid="login-dialog"]')
  await main.screenshot({ path: join(shots, 'login-failed.png') })
  await main.click('[data-testid="login-retry"]')
  await main.waitForSelector('[data-testid="login-steps"][data-phase="browser"]')
  assert.deepEqual(await app.evaluate(() => globalThis.__opened), ['https://dmsg.net/_/login#smoke'])
  await main.screenshot({ path: join(shots, 'login-browser.png') })
  await main.click('[data-testid="login-reopen"]')
  for (let i = 0; i < 50 && (await app.evaluate(() => globalThis.__opened.length)) < 2; i++) await new Promise((r) => setTimeout(r, 100))
  assert.equal(await app.evaluate(() => globalThis.__opened.length), 2)
  loginResult = { ...loginResult, checking: true }
  emit('login/changed', null)
  await main.waitForSelector('[data-testid="login-steps"][data-phase="checking"]')
  session = 'unlocked'
  loginResult = { pending: false, checking: false, done: true, error: null, approval: null }
  emit('session/changed', { state: 'unlocked' })
  emit('login/changed', null)
  await main.waitForSelector('[data-testid="login-dialog"]', { state: 'detached' })
  await main.waitForSelector('text=Smoke note')
  assert.equal(await main.locator('[data-testid="gate-state"]').count(), 0)
  assert.equal(await main.locator('[data-testid="gate-lock"]').count(), 1)

  // The language is picked in the main window's Settings only, kept in the
  // profile, and both windows follow it; Arabic reads right to left.
  await assert.rejects(approval.evaluate(() => window.dmsg.setLocale('fr')), /FORBIDDEN/)
  await main.keyboard.press(`${mod}+,`)
  await main.click('[data-testid="settings-appearance"]')
  await main.click('[data-testid="settings-language"]')
  await main.waitForSelector('[data-testid="settings-language-menu"]')
  await main.screenshot({ path: join(shots, 'locale-menu.png') })
  await main.click('[data-testid="settings-language-menu"] [data-value="ar"]')
  await main.waitForSelector('html[lang="ar"][dir="rtl"]')
  await approval.waitForSelector('html[lang="ar"][dir="rtl"]')
  await main.waitForSelector('nav >> text=الإعدادات')
  assert.equal(await readFile(join(profile, 'locale'), 'utf8'), 'ar')
  // The traffic lights stay at the top left, over the title bar's end.
  if (process.platform === 'darwin') assert.equal(await main.$eval('header', (el) => getComputedStyle(el).paddingLeft), '84px')
  await main.screenshot({ path: join(shots, 'locale-ar.png') })
  // The panes mirror right to left; IDs and code keep their own order.
  await main.keyboard.press(`${mod}+3`)
  await main.waitForSelector('[data-testid="vault-inspector"]')
  await main.screenshot({ path: join(shots, 'vault-ar.png') })
  await main.keyboard.press(`${mod}+1`)
  await main.click('[data-testid="channel-list"] button >> nth=0')
  // The panel stays as the person left it.
  await main.waitForSelector('[data-testid="channel-members"]')
  await main.screenshot({ path: join(shots, 'channels-ar.png') })
  await main.click('[data-testid="sidebar-wallet"]')
  await main.waitForSelector('[data-testid="wallet-deposits"]')
  await main.locator('[data-testid="wallet-deposits"]').screenshot({ path: join(shots, 'wallet-deposits-ar.png') })
  await main.waitForSelector(WALLET_CREATION_PAUSED ? '[data-testid="wallet-creation-paused"]' : '[data-testid="wallet-new-form"]')
  await main.locator(WALLET_CREATION_PAUSED ? '[data-testid="wallet-creation-paused"]' : '[data-testid="wallet-new"]').screenshot({ path: join(shots, `wallet-${WALLET_CREATION_PAUSED ? 'creation-paused' : 'new'}-ar.png`) })
  await main.keyboard.press(`${mod}+,`)
  await main.click('[data-testid="settings-appearance"]')
  await choose(main, 'settings-language', 'fr')
  await approval.waitForSelector('html[lang="fr"][dir="ltr"]')
  await main.waitForSelector('nav >> text=Paramètres')
  await main.screenshot({ path: join(shots, 'locale-fr.png') })
  await languagesFlow({ app, main, approval, shots, profile })

  // The appearance is picked in the main window's Settings only and kept in
  // the profile; both windows follow it through nativeTheme.
  await assert.rejects(approval.evaluate(() => window.dmsg.setAppearance('dark')), /FORBIDDEN/)
  assert.ok(!(await main.evaluate(() => matchMedia('(prefers-color-scheme: dark)').matches)))
  await main.click('[data-testid="appearance-dark"]')
  await main.waitForFunction(() => matchMedia('(prefers-color-scheme: dark)').matches)
  await approval.waitForFunction(() => matchMedia('(prefers-color-scheme: dark)').matches)
  assert.equal(await readFile(join(profile, 'appearance'), 'utf8'), 'dark')
  await main.screenshot({ path: join(shots, 'appearance-dark.png') })
  await main.click('[data-testid="sidebar-wallet"]')
  await main.waitForSelector(WALLET_CREATION_PAUSED ? '[data-testid="wallet-creation-paused"]' : '[data-testid="wallet-new-form"]')
  await main.locator(WALLET_CREATION_PAUSED ? '[data-testid="wallet-creation-paused"]' : '[data-testid="wallet-new"]').screenshot({ path: join(shots, `wallet-${WALLET_CREATION_PAUSED ? 'creation-paused' : 'new'}-dark.png`) })

  // Revoking a device takes a hold: a short press decides nothing, a second's hold approves.
  // Re-select a fresh high-risk request: the intervening lock/unlock and queue
  // navigation can select a different request. Test the hold, not that selection.
  const freshRevoke = await main.evaluate(async () => {
    const ticket = await window.dmsg.call('device/revoke', { device: '12'.repeat(32), source: 'gui' })
    await window.dmsg.openApproval(ticket.id)
    return ticket.id
  })
  await approval.waitForURL(url => url.hash === '#/approval/' + freshRevoke)
  await approval.waitForSelector('[data-testid="approve"] span.absolute', {state:'attached'})
  // The hold uses animation frames, which macOS may suspend in an occluded window.
  await app.evaluate(({ app }) => app.focus({ steal: true }))
  await (await app.browserWindow(approval)).evaluate((window) => { window.show(); window.focus() })
  await approval.waitForFunction(() => {
    const button = document.querySelector('[data-testid="approve"]')
    return button && !button.disabled
  })
  const decisions = () => calls.filter((c) => c.method === 'approval/respond').length
  const before = decisions()
  await approval.click('[data-testid="approve"]')
  await new Promise((r) => setTimeout(r, 300))
  assert.equal(decisions(), before)
  const box = await approval.locator('[data-testid="approve"]').boundingBox()
  await approval.mouse.move(box.x + box.width / 2, box.y + box.height / 2)
  await approval.mouse.down()
  await waitFor(() => decisions() === before + 1)
  await approval.mouse.up()
  await approval.waitForSelector('[data-testid="approval-outcome"]')
  await approval.screenshot({ path: join(shots, 'approval-held.png') })

  assert.deepEqual(pageErrors, [])

  const nativeFullscreen = await windowLifecycle(app, main, shots)
  await checkTransitions()
  await checkNavigation()
  await checkConfirmations()
  assert.deepEqual(pageErrors, [])
  // A launcher can disappear while Electron still reports an IPC failure.
  // Closing the real output pipes must leave the main process responsive.
  app.process().stdout?.destroy()
  app.process().stderr?.destroy()
  assert.equal(await app.evaluate(async () => {
    process.stdout.write('closed launcher output\n')
    process.stderr.write('closed launcher error output\n')
    await new Promise(resolve => setTimeout(resolve, 50))
    return 'alive'
  }), 'alive')
  console.log(process.platform === 'darwin' && !nativeFullscreen ? 'desktop smoke test passed (native fullscreen checks explicitly skipped)' : 'desktop smoke test passed')
} catch (error) {
  for (const [index, page] of app.windows().entries()) {
    await page.screenshot({ path: join(shots, `failure-${index}.png`) }).catch(() => {})
    console.error('Window:', page.url(), await page.locator('body').innerText().catch(() => ''))
  }
  console.error('Last fixture calls:', calls.slice(-12).map(call => ({ method: call.method, id: call.params?.id })))
  throw error
} finally {
  await closeTest()
}
