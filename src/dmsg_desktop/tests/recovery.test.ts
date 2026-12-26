import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { WebSocketServer } from 'ws'
import { Daemon } from '../src/main/daemon.ts'
import { ReadRecovery } from '../src/main/recovery.ts'
import { isRead } from '../src/shared/requests.ts'

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))
async function until(check: () => boolean) {
  for (let i = 0; i < 200; i++) { if (check()) return; await wait(5) }
  assert.fail('recovery did not finish')
}
const unavailable = () => Object.assign(new Error('private URL'), { code: 'NETWORK_UNAVAILABLE' })

test('route changes forget display retries and reject late failures without dropping session reads', async () => {
  const reads: string[] = []
  const recovery = new ReadRecovery(async method => { reads.push(method) }, () => {}, () => {})
  const view = recovery.viewGeneration
  recovery.add('email/settings_get', { mode: 'fresh' }, 0, view)
  assert.equal(recovery.state, 'recovering')
  recovery.add('channel/list', {}, 0)
  recovery.leaveView(false)
  recovery.add('profile/display', { mode: 'fresh' }, 0)
  recovery.leaveView(true)
  recovery.add('profile/display', { mode: 'fresh' }, 0, view)
  await recovery.retry()
  assert.deepEqual(reads, ['channel/list'])
  assert.equal(recovery.state, 'idle')
})

test('offline snapshots recover with a fresh read and never replay an editor or send', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  const modes: string[] = []
  server.on('connection', socket => socket.on('message', bytes => {
    const { id, method, params } = JSON.parse(String(bytes))
    if (method === 'email/settings_get') modes.push(params.mode)
    const result = { state: 'present', data: {}, error: params?.mode === 'local' ? 'NETWORK_UNAVAILABLE' : null }
    socket.send(JSON.stringify({ id, result }))
  }))
  const daemon = new Daemon({ binary: '', home: '', fixed: { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, token: 'test' } })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  await daemon.connect()
  await daemon.call('email/settings_get', { mode: 'local' })
  await daemon.recovery.retry()
  assert.deepEqual(modes, ['local', 'fresh'])
  assert.equal(daemon.recovery.state, 'idle')
  for (const method of ['email/queue', 'email/editor_checkpoint_save', 'email/cancel_queued', 'channel/composer_queue',
    'channel/composer_save', 'channel/deliver', 'vault/draft_save', 'vault/draft_commit', 'vault/draft_discard']) {
    assert.equal(isRead(method), false, method)
  }
})

test('cold start retries the shared runtime and validates it before opening a socket', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  let installs = 0, sockets = 0
  server.on('connection', socket => {
    sockets++
    socket.on('message', raw => socket.send(JSON.stringify({ id: JSON.parse(String(raw)).id, result: {} })))
  })
  const daemon = new Daemon({
    home: '', binary: 'unprepared', minimumVersion: '1.6.1',
    fixed: { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, token: 'test' },
    resolveRuntime: async () => {
      if (++installs === 1) throw new Error('shared binary is busy')
      return { binary: 'verified', version: installs === 2 ? '1.6.0' : '1.6.1' }
    },
  })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  await daemon.connect()
  assert.match(daemon.lastError!, /shared binary is busy/)
  await daemon.connect()
  assert.match(daemon.lastError!, /needs daemon/)
  assert.equal(sockets, 0)
  assert.equal(daemon.options.binary, 'unprepared')
  // Let the real backoff drive the successful install. Reopening the same
  // verified runtime later needs only a new authenticated connection.
  await new Promise<void>((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error('automatic runtime retry did not connect')), 5000)
    daemon.once('state', () => { clearTimeout(timeout); resolve() })
  })
  assert.equal(daemon.connected, true)
  assert.equal(daemon.options.binary, 'verified')
  daemon.close()
  await daemon.connect()
  assert.equal(installs, 3)
  assert.equal(sockets, 2)
})

test('connecting runs dmsg start beside a running daemon, so an outdated one is replaced', { skip: process.platform === 'win32' }, async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  server.on('connection', socket => socket.on('message', raw => socket.send(JSON.stringify({ id: JSON.parse(String(raw)).id, result: {} }))))
  const home = mkdtempSync(join(tmpdir(), 'dmsg-start-'))
  const binary = join(home, 'dmsg'), log = join(home, 'calls')
  writeFileSync(join(home, 'daemon.json'), '{}')
  writeFileSync(binary, `#!${process.execPath}
const args = process.argv.slice(4)
require('node:fs').appendFileSync(${JSON.stringify(log)}, args.join(' ') + '\\n')
console.log(JSON.stringify(args.includes('start') ? { version: '2.2.8' } : { url: 'http://127.0.0.1:${(server.address() as { port: number }).port}', token: 'test' }))
`, { mode: 0o755 })
  const daemon = new Daemon({ binary, home, minimumVersion: '2.2.8' })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close(); rmSync(home, { recursive: true, force: true }) })
  await daemon.connect()
  assert.equal(daemon.lastError, undefined)
  assert.equal(daemon.connected, true)
  assert.equal(readFileSync(log, 'utf8'), '--json start\napp-token\n')
})

test('initialization owns the connection attempt and business calls are refused until it finishes', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  let initialize: (() => void) | undefined
  const methods: string[] = []
  server.on('connection', socket => socket.on('message', bytes => {
    const { id, method } = JSON.parse(String(bytes))
    methods.push(method)
    const reply = () => socket.send(JSON.stringify({ id, result: {} }))
    if (method === 'app/initialize') initialize = reply
    else reply()
  }))
  const daemon = new Daemon({ binary: '', home: '', fixed: { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, token: 'test' } })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  const opening = daemon.connect()
  assert.equal(daemon.connect(), opening)
  await until(() => !!initialize)
  assert.equal(daemon.connected, false)
  await assert.rejects(daemon.call('vault/list'), { code: 'DAEMON_DISCONNECTED' })
  assert.deepEqual(methods, ['app/initialize'])
  initialize!()
  await opening
  assert.equal(daemon.connected, true)
  await daemon.call('vault/list')
  assert.deepEqual(methods, ['app/initialize', 'vault/list'])
})

test('closing an initializing connection cannot revive it or close its replacement', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  let initialized = 0, resyncs = 0
  server.on('connection', socket => socket.on('message', bytes => {
    const { id, method } = JSON.parse(String(bytes))
    if (method === 'app/initialize' && ++initialized > 1) socket.send(JSON.stringify({ id, result: {} }))
  }))
  const daemon = new Daemon({ binary: '', home: '', fixed: { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, token: 'test' } })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  daemon.on('event', event => { if (event.type === 'resync') resyncs++ })
  const old = daemon.connect()
  await until(() => initialized === 1)
  daemon.close()
  await Promise.all([old, daemon.connect()])
  assert.equal(initialized, 2)
  assert.equal(resyncs, 1)
  assert.equal(daemon.connected, true)
  const read = assert.rejects(daemon.call('vault/list'), { code: 'DAEMON_DISCONNECTED' })
  const write = assert.rejects(daemon.call('vault/add', { title: 'fixture' }), { code: 'EXECUTION_UNKNOWN' })
  daemon.close()
  await Promise.all([read, write])
  assert.equal(daemon.connected, false)
  await wait(30)
  assert.equal(resyncs, 1)
})

test('close clears stale disconnect errors and connecting tracks active startup attempts', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  let releaseRuntime!: () => void
  let states = 0
  server.on('connection', socket => socket.on('message', raw => {
    socket.send(JSON.stringify({ id: JSON.parse(String(raw)).id, result: {} }))
  }))
  const daemon = new Daemon({
    home: '', binary: 'unprepared',
    fixed: { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, token: 'test' },
    resolveRuntime: async () => {
      await new Promise<void>(resolve => { releaseRuntime = resolve })
      return { binary: 'verified', version: '1.6.1' }
    }
  })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  daemon.on('state', () => states++)
  const opening = daemon.connect()
  await until(() => !!releaseRuntime)
  assert.equal(daemon.connected, false)
  assert.equal(daemon.connecting, true)
  releaseRuntime()
  await opening
  assert.equal(daemon.connected, true)
  assert.equal(daemon.connecting, false)

  // Simulate the daemon closing its socket right before `applyUpdate` calls `daemon.close()`.
  for (const socket of server.clients) socket.terminate()
  await until(() => daemon.lastError === 'connection closed')
  assert.equal(daemon.connected, false)
  assert.equal(daemon.connecting, false)
  const beforeClose = states
  daemon.close()
  assert.equal(daemon.lastError, undefined)
  assert.equal(daemon.connecting, false)
  assert.equal(states, beforeClose + 1)
})

test('only reviewed reads recover; account changes discard an old retry result', async () => {
  for (const method of ['feedback/get', 'secrets/mounts/list', 'wallet/rpc']) assert.equal(isRead(method), true, method)
  for (const method of ['feedback/save', 'feedback/send', 'secrets/mounts/start', 'wallet/rpc_set']) assert.equal(isRead(method), false, method)
  for (const method of ['plan/quote','wallet/quote','approval/respond','approval/quote','wallet/execute','wallet/propose','plan/checkout','agent/grant','ap/call','channel/send','inbox/ack','new/method']) assert.equal(isRead(method), false, method)
  let finish!: () => void
  let reads = 0, refreshes = 0
  const recovery = new ReadRecovery(async () => { reads++; await new Promise<void>((resolve) => { finish = resolve }) }, () => {}, () => refreshes++, 1)
  recovery.add('agent/principal', {}, recovery.generation)
  await until(() => reads === 1)
  recovery.reset()
  finish()
  await wait(10)
  assert.equal(recovery.state, 'idle')
  assert.equal(refreshes, 0)
  recovery.add('approval/respond', {}, recovery.generation)
  await wait(10)
  assert.equal(reads, 1)
  recovery.reset()
})

test('simultaneous read failures share recovery and continue after transient errors', async () => {
  let calls = 0, refreshes = 0
  const recovery = new ReadRecovery(async () => { if (++calls === 1) throw unavailable() }, () => {}, () => refreshes++, 1)
  recovery.add('agent/principal', { a: 1, b: 2 }, 0)
  recovery.add('agent/principal', { b: 2, a: 1 }, 0)
  await until(() => recovery.state === 'idle')
  assert.equal(calls, 2)
  assert.equal(refreshes, 1)
  // A later outage starts again from the first delay, not as still offline.
  recovery.add('agent/principal', {}, 0)
  assert.equal(recovery.state, 'recovering')
  await until(() => recovery.state === 'idle')
  recovery.reset()
})

test('desktop RPC recovers reads but never replays timed-out, uncertain or disconnected writes', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>((resolve) => server.on('listening', resolve))
  const address = server.address() as { port: number }
  const counts: Record<string, number> = {}
  server.on('connection', (socket) => socket.on('message', (raw) => {
    const { id, method } = JSON.parse(String(raw))
    counts[method] = (counts[method] ?? 0) + 1
    if (method === 'wallet/execute') return // Submitted, but reply lost.
    if (method === 'channel/send') { socket.close(); return }
    if (method === 'session/login_result' || method === 'profile/show') {
      socket.send(JSON.stringify({ method: 'event', params: { type: 'session/changed', data: { state: 'unlocked' } } }))
    }
    const code = method === 'approval/respond' ? 'EXECUTION_UNKNOWN' : method === 'agent/grant' || (method === 'agent/principal' && counts[method] === 1) ? 'NETWORK_UNAVAILABLE' : null
    socket.send(JSON.stringify(code ? { id, error: { message: 'private URL', data: { code } } } : { id, result: {} }))
  }))
  const daemon = new Daemon({ binary: '', home: '', fixed: { url: `http://127.0.0.1:${address.port}`, token: 'test' }, timing: { read: 100, write: 20, recovery: 1 } })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  await daemon.connect()
  let transportChanges = 0, recoveryChanges = 0
  daemon.on('state', () => transportChanges++)
  daemon.on('event', event => { if (event.type === 'network/recovery') recoveryChanges++ })
  await assert.rejects(daemon.call('agent/principal'), { code: 'NETWORK_UNAVAILABLE' })
  await until(() => counts['agent/principal'] === 2 && daemon.recovery.state === 'idle')
  assert.equal(transportChanges, 0)
  assert.ok(recoveryChanges >= 2)
  // Account data is fenced, while the login's own completion survives unlock.
  await assert.rejects(daemon.call('profile/show'), { code: 'LOCKED' })
  assert.deepEqual(await daemon.call('session/login_result'), {})
  const first = daemon.call('wallet/execute', { id: 'same-operation' })
  const second = daemon.call('wallet/execute', { id: 'same-operation' })
  assert.equal(first, second)
  await assert.rejects(first, { code: 'EXECUTION_UNKNOWN' })
  await assert.rejects(daemon.call('approval/respond', { id: 'approved' }), { code: 'EXECUTION_UNKNOWN' })
  // A write whose own reads failed is not retried, so it does not say it will be.
  await assert.rejects(daemon.call('agent/grant', { id: 'grant' }), { code: 'UNAVAILABLE' })
  assert.equal(daemon.recovery.state, 'idle')
  await assert.rejects(daemon.call('channel/send', { id: 'channel' }), { code: 'EXECUTION_UNKNOWN' })
  await assert.rejects(daemon.call('agent/grant', { id: 'offline' }), { code: 'DAEMON_DISCONNECTED' })
  await wait(50)
  assert.equal(counts['agent/grant'], 1)
  assert.equal(counts['wallet/execute'], 1)
  assert.equal(counts['approval/respond'], 1)
  assert.equal(counts['channel/send'], 1)
})

test('entitlement updates and secret-revealing reads are never queued as ordinary read recovery', () => {
  assert.equal(isRead('plan/status'), false)
  assert.equal(isRead('plan/status', { refresh: true }), false)
  assert.equal(isRead('plan/status', { refresh: false }), true)
  assert.equal(isRead('plan/status', { mode: 'local' }), true)
  for (const secretRead of ['vault/reveal', 'vault/otp', 'contacts/export_vcard', 'device/pair_scan']) {
    assert.equal(isRead(secretRead), true, secretRead)
  }
  const recovery = new ReadRecovery(async () => assert.fail('must not replay an update or secret reveal'), () => {}, () => {}, 1)
  recovery.add('plan/status', { refresh: true }, recovery.generation)
  recovery.add('email/render_markdown', { text: 'private draft' }, recovery.generation)
  recovery.add('recovery/verify_pq_kit', { card_text: 'private readback' }, recovery.generation)
  recovery.add('vault/reveal', { id: 'item-1', field: 'password' }, recovery.generation)
  recovery.add('vault/otp', { id: 'item-1', field: 'totp' }, recovery.generation)
  recovery.add('contacts/export_vcard', {}, recovery.generation)
  recovery.add('device/pair_scan', { image: 'base64' }, recovery.generation)
  assert.equal(recovery.state, 'idle')
  recovery.reset()
})

test('account setup, file downloads and local imports outlive the normal write deadline without replay', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' })
  await new Promise<void>(resolve => server.on('listening', resolve))
  const counts: Record<string, number> = {}
  server.on('connection', socket => socket.on('message', raw => {
    const { id, method } = JSON.parse(String(raw))
    counts[method] = (counts[method] ?? 0) + 1
    setTimeout(() => socket.send(JSON.stringify({ id, result: { verified: true } })), method === 'app/initialize' ? 0 : 80)
  }))
  const port = (server.address() as { port: number }).port
  const daemon = new Daemon({ binary: '', home: '', fixed: { url: `http://127.0.0.1:${port}`, token: 'test' }, timing: { write: 20, read: 100 } })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  await daemon.connect()
  for (const [method, params] of [
    ['account/create', null],
    ['files/cloud_fetch', { upload_id: 'same-backup' }],
    ['files/cloud_verify', { upload_id: 'same-backup' }],
    ['local_import/commit', { id: 'reviewed-plan', items: [], files: [0], folder: 'root' }]
  ] as const) {
    assert.deepEqual(await daemon.call(method, params), { verified: true })
    assert.equal(counts[method], 1)
  }
})

test('WebSocket heartbeat tears down an unresponsive socket and reconnects cleanly', async (t) => {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1', autoPong: false })
  await new Promise<void>(resolve => server.on('listening', resolve))
  let connections = 0
  server.on('connection', socket => {
    const index = ++connections
    socket.on('ping', () => {
      // First connection goes unresponsive after initialization; second answers pings normally.
      if (index >= 2) socket.pong()
    })
    socket.on('message', raw => {
      const { id } = JSON.parse(String(raw))
      socket.send(JSON.stringify({ id, result: { connection: index } }))
    })
  })
  const port = (server.address() as { port: number }).port
  const daemon = new Daemon({
    binary: '', home: '',
    fixed: { url: `http://127.0.0.1:${port}`, token: 'test' },
    timing: { pingInterval: 20, pingTimeout: 20 }
  })
  t.after(() => { daemon.close(); for (const socket of server.clients) socket.terminate(); server.close() })
  await daemon.connect()
  assert.equal(connections, 1)
  await until(() => !daemon.connected && daemon.lastError === 'daemon heartbeat timed out')
  await daemon.connect()
  assert.equal(daemon.connected, true)
  assert.deepEqual(await daemon.call('daemon/status'), { connection: 2 })
})
