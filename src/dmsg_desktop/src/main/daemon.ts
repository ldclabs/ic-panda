/**
 * The desktop's connection to its `dmsg` daemon: `dmsg start` (which starts
 * the daemon unless one runs), the owner credential from `dmsg app-token`,
 * then JSON-RPC and events over `/ws/app/v1`. The daemon holds every key;
 * the desktop never starts a second one. Its calls, many of them reads on
 * events, are not activity for the idle lock; only `active()` is.
 */
import { createHash } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { execFile } from 'node:child_process'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { promisify } from 'node:util'
import WebSocket from 'ws'
import type { DaemonEvent, PreviewJsonPayload, PreviewMeta, PreviewResult, PreviewSource } from '../shared/contract'
import { DaemonError } from './error.ts'
import { ReadRecovery } from './recovery.ts'
import { requireRuntimeVersion, type Runtime } from './runtime.ts'
import { isRead, requestKey } from '../shared/requests.ts'

const run = promisify(execFile)

/** Why a step failed: what a `dmsg` command wrote to stderr, else the error's message. */
export function reasonOf(error: unknown): string {
  const stderr = (error as { stderr?: unknown } | null)?.stderr
  return (typeof stderr === 'string' && stderr.trim()) || (error instanceof Error ? error.message : String(error))
}

/**
 * The code a window shows for a failed call. A reviewed read may publish
 * idempotent security evidence before fetching data, but cannot create a
 * business operation to duplicate. Only reads recover in the background, so
 * a write whose own reads failed asks to be tried again, not to be waited for.
 */
function settled(read: boolean, code: string): string {
  if (read) return code === 'EXECUTION_UNKNOWN' ? 'NETWORK_UNAVAILABLE' : code
  return code === 'NETWORK_UNAVAILABLE' ? 'UNAVAILABLE' : code
}

type Waiting = { method: string; read: boolean; resolve(value: unknown): void; reject(error: Error): void; timer?: NodeJS.Timeout }

type ConnectionAttempt = { task: Promise<void>; socket: WebSocket | null }
type Connection =
  | { kind: 'stopped' }
  | { kind: 'connecting' | 'initializing'; attempt: ConnectionAttempt }
  | { kind: 'ready'; socket: WebSocket }
  | { kind: 'waiting'; timer: NodeJS.Timeout }

/**
 * Bulk transfers and account setup have their own lifetimes. Setup includes
 * an OS prompt and several individually bounded IC and relay operations.
 * A disconnect still settles every pending call.
 */
const UNTIMED = new Set([
  'account/create',
  'files/import', 'files/export', 'files/open', 'files/verify', 'files/cloud_fetch', 'files/cloud_verify', 'files/backup_run',
  'vault/backup_export', 'vault/backup_inspect', 'vault/backup_save', 'local_import/commit'
])

export interface DaemonOptions {
  /** The `dmsg` binary; `runtime.ts` sets the installed one. */
  binary: string
  /** Prepare the shared executable before the first connection; failures retry with it. */
  resolveRuntime?: () => Promise<Runtime>
  /** Packaged desktop version; do not attach to an older daemon still draining its work. */
  minimumVersion?: string
  /** The dMsg home. */
  home: string
  /** Test only: a daemon URL and credential instead of `dmsg app-token`. */
  fixed?: { url: string; token: string }
  /** Bounded test timings; production reads and writes use separate budgets. */
  timing?: { read?: number; write?: number; recovery?: number; pingInterval?: number; pingTimeout?: number }
}

export class Daemon extends EventEmitter {
  readonly options: DaemonOptions
  lastError: string | undefined
  private connection: Connection = { kind: 'stopped' }
  private preparing?: Promise<Runtime>
  private endpoint: { url: string; token: string } | null = null
  private waiting = new Map<number, Waiting>()
  private next = 0
  private delay = 1000
  private inFlight = new Map<string, Promise<unknown>>()
  private pingTimer?: NodeJS.Timeout
  private pongTimer?: NodeJS.Timeout
  readonly recovery: ReadRecovery

  get connected() { return this.connection.kind === 'ready' }

  get connecting() { return this.connection.kind === 'connecting' || this.connection.kind === 'initializing' }

  private get socket(): WebSocket | null {
    const state = this.connection
    return state.kind === 'ready' ? state.socket
      : state.kind === 'initializing' ? state.attempt.socket : null
  }

  private owns(attempt: ConnectionAttempt) {
    const state = this.connection
    return (state.kind === 'connecting' || state.kind === 'initializing') && state.attempt === attempt
  }

  constructor(options: DaemonOptions) {
    super()
    this.options = options
    this.recovery = new ReadRecovery(
      (method, params) => this.requestOnce(method, params),
      () => this.emit('event', { type: 'network/recovery' }),
      () => this.emit('event', { type: 'resync' }),
      options.timing?.recovery,
    )
  }

  /** The daemon's address and owner credential, starting the daemon only if it is not already running. */
  private async credential(forceStart = false): Promise<{ url: string; token: string; started: boolean }> {
    if (this.options.fixed) return { ...this.options.fixed, started: true }
    const home = ['--home', this.options.home]
    if (!forceStart && this.options.home && existsSync(join(this.options.home, 'daemon.json'))) {
      try {
        const { stdout } = await run(this.options.binary, [...home, 'app-token'], { timeout: 15_000, windowsHide: true })
        const parsed = JSON.parse(stdout.trim().split('\n').pop()!) as { url: string; token: string }
        if (parsed?.url && parsed?.token) return { ...parsed, started: false }
      } catch {
        // Stale discovery file or stopped daemon: fall through to `dmsg start`.
      }
    }
    // Returns once the daemon answers; a bad config.toml fails here. Allow
    // time for macOS Keychain permission prompts after a signing-team change.
    const started = await run(this.options.binary, [...home, '--json', 'start'], { timeout: 135_000, windowsHide: true })
    if (this.options.minimumVersion) {
      const status = JSON.parse(started.stdout.trim().split('\n').pop()!) as { version?: string }
      requireRuntimeVersion(status.version, this.options.minimumVersion)
    }
    const { stdout } = await run(this.options.binary, [...home, 'app-token'], { timeout: 120_000, windowsHide: true })
    return { ...(JSON.parse(stdout.trim().split('\n').pop()!) as { url: string; token: string }), started: true }
  }

  /** Connect now; a try already under way, such as the backoff's, is the same try. */
  connect(): Promise<void> {
    const state = this.connection
    if (state.kind === 'ready') return Promise.resolve()
    if (state.kind === 'connecting' || state.kind === 'initializing') return state.attempt.task
    if (state.kind === 'waiting') clearTimeout(state.timer)
    const task = Promise.resolve().then(() => this.tryConnect(attempt))
    const attempt: ConnectionAttempt = { task, socket: null }
    this.connection = { kind: 'connecting', attempt }
    return task
  }

  private async tryConnect(attempt: ConnectionAttempt): Promise<void> {
    try {
      if (this.options.resolveRuntime) {
        this.preparing ??= this.options.resolveRuntime().then(runtime => {
          if (this.options.minimumVersion) requireRuntimeVersion(runtime.version, this.options.minimumVersion)
          return runtime
        }).catch(error => {
          this.preparing = undefined
          throw new Error(`dmsg install failed: ${reasonOf(error)}`)
        })
        const runtime = await this.preparing
        if (!this.owns(attempt)) return
        this.options.binary = runtime.binary
        this.options.resolveRuntime = undefined
        this.preparing = undefined
        this.emit('runtime', runtime)
      }
      let cred = await this.credential(false)
      if (!this.owns(attempt)) return
      const openSocket = async (url: string, token: string) => {
        const ws = url.replace(/^http/, 'ws') + '/ws/app/v1'
        const s = new WebSocket(ws, { handshakeTimeout: 10_000, headers: { authorization: `Bearer ${token}` } })
        attempt.socket = s
        await new Promise<void>((resolve, reject) => {
          s.once('open', () => resolve())
          s.once('error', reject)
          s.once('close', () => reject(new Error('connection closed')))
        })
        return s
      }
      let socket: WebSocket
      try {
        socket = await openSocket(cred.url, cred.token)
      } catch (openError) {
        if (cred.started || !this.owns(attempt)) throw openError
        attempt.socket?.terminate()
        attempt.socket = null
        cred = await this.credential(true)
        if (!this.owns(attempt)) return
        socket = await openSocket(cred.url, cred.token)
      }
      if (!this.owns(attempt)) { socket.terminate(); return }
      this.endpoint = { url: cred.url, token: cred.token }
      this.connection = { kind: 'initializing', attempt }
      socket.on('message', (data) => {
        this.clearPong()
        this.receive(String(data))
      })
      socket.on('pong', () => this.clearPong())
      socket.on('close', () => { if (this.socket === socket) this.lost('connection closed') })
      socket.on('error', (error) => { if (this.socket === socket) this.lost(error.message) })
      // No business call can use this socket before initialization finishes.
      const init = (await this.requestOnce('app/initialize', { activity: 'reported' })) as { daemonVersion?: string } | null
      if (!this.owns(attempt)) return
      if (!cred.started && this.options.minimumVersion) {
        requireRuntimeVersion(init?.daemonVersion, this.options.minimumVersion)
      }
      this.connection = { kind: 'ready', socket }
      this.startHeartbeat(socket)
      this.lastError = undefined
      this.delay = 1000
      // Windows hear of the connection once their reads no longer count as a person's activity.
      this.emit('state')
      this.emit('event', { type: 'resync' })
    } catch (error) {
      if (this.owns(attempt)) this.lost(reasonOf(error))
    }
  }

  private clearPong() {
    if (this.pongTimer) {
      clearTimeout(this.pongTimer)
      this.pongTimer = undefined
    }
  }

  private startHeartbeat(socket: WebSocket) {
    const interval = this.options.timing?.pingInterval ?? 15_000
    const timeout = this.options.timing?.pingTimeout ?? 5_000
    this.pingTimer = setInterval(() => {
      if (this.connection.kind !== 'ready' || this.connection.socket !== socket) return
      if (!this.pongTimer) {
        this.pongTimer = setTimeout(() => {
          this.pongTimer = undefined
          if (this.socket === socket) this.lost('daemon heartbeat timed out')
        }, timeout)
        this.pongTimer.unref?.()
      }
      try {
        socket.ping()
      } catch (error) {
        if (this.socket === socket) this.lost(reasonOf(error))
      }
    }, interval)
    this.pingTimer.unref?.()
  }

  /** Release the current attempt/socket before another one can take its place. */
  private stopConnection() {
    if (this.pingTimer) {
      clearInterval(this.pingTimer)
      this.pingTimer = undefined
    }
    this.clearPong()
    const state = this.connection
    this.connection = { kind: 'stopped' }
    this.endpoint = null
    if (state.kind === 'waiting') clearTimeout(state.timer)
    if (state.kind === 'connecting') {
      // Keep the handshake listeners: termination must settle its promise too.
      state.attempt.socket?.terminate()
    } else if (state.kind === 'initializing' || state.kind === 'ready') {
      const socket = state.kind === 'ready' ? state.socket : state.attempt.socket
      socket?.removeAllListeners().on('error', () => {}).terminate()
    }
    this.inFlight.clear()
    this.recovery.reset()
    for (const [, w] of this.waiting) {
      clearTimeout(w.timer)
      w.reject(new DaemonError(w.read ? 'DAEMON_DISCONNECTED' : 'EXECUTION_UNKNOWN', 'daemon connection lost'))
    }
    this.waiting.clear()
  }

  private lost(reason: string) {
    const was = this.connected
    const changed = this.lastError !== reason
    this.stopConnection()
    this.lastError = reason
    this.connection = { kind: 'waiting', timer: setTimeout(() => void this.connect(), this.delay) }
    this.delay = Math.min(this.delay * 2, 30_000)
    if (was || changed) this.emit('state')
  }

  private receive(text: string) {
    let message: { id?: number; result?: unknown; error?: { message: string; data?: { code?: string } }; method?: string; params?: DaemonEvent }
    try {
      message = JSON.parse(text)
    } catch {
      return
    }
    if (message.method === 'event' && message.params) {
      if (message.params.type === 'session/changed') {
        this.recovery.reset()
        this.inFlight.clear()
        for (const [id, waiting] of this.waiting) {
          // Login completion and socket initialization describe the daemon,
          // not account content; an unlock is expected while they run.
          if (waiting.read && !['session/login_result', 'app/initialize'].includes(waiting.method)) {
            clearTimeout(waiting.timer)
            this.waiting.delete(id)
            waiting.reject(new DaemonError('LOCKED', 'session changed'))
          }
        }
      }
      this.emit('event', message.params)
      return
    }
    const waiting = message.id === undefined ? undefined : this.waiting.get(message.id)
    if (!waiting) return
    this.waiting.delete(message.id!)
    clearTimeout(waiting.timer)
    if (message.error) waiting.reject(new DaemonError(settled(waiting.read, message.error.data?.code ?? 'UNAVAILABLE'), message.error.message))
    else waiting.resolve(message.result)
  }

  /** Coalesce concurrent identical calls, including double-clicked writes.
   * Only safe failed reads enter background recovery. Never replay a write. */
  call(method: string, params: unknown = null): Promise<unknown> {
    // Hash the canonical request key so write secrets and large payloads never
    // remain in heap as map keys while an RPC is in flight.
    const key = `${method}:${createHash('sha256').update(requestKey(method, params)).digest('hex')}`
    const existing = this.inFlight.get(key)
    if (existing) return existing
    const generation = this.recovery.generation
    const view = this.recovery.viewGeneration
    const work = this.requestOnce(method, params).then((result) => {
      // An SWR read can succeed locally while reporting a failed background read.
      const mode = (params as { mode?: string })?.mode
      if (this.connected && (mode === 'local' || mode === 'swr')
        && (result as { error?: string })?.error === 'NETWORK_UNAVAILABLE') {
        this.recovery.add(method, { ...params as object, mode: 'fresh' }, generation, view)
      }
      return result
    }).catch((error: DaemonError) => {
      if (this.connected && error.code === 'NETWORK_UNAVAILABLE') this.recovery.add(method, params, generation, view)
      throw error
    }).finally(() => {
      if (this.inFlight.get(key) === work) this.inFlight.delete(key)
    })
    this.inFlight.set(key, work)
    return work
  }

  /** One RPC only. A timed-out or disconnected write has an unknown result;
   * its daemon journal remains responsible for reconciliation. */
  private requestOnce(method: string, params: unknown = null): Promise<unknown> {
    const socket = this.socket
    if (!socket || (!this.connected && method !== 'app/initialize')) return Promise.reject(new DaemonError('DAEMON_DISCONNECTED', 'daemon disconnected'))
    const id = ++this.next
    // Keep only classification while awaiting a reply, not a write's plaintext
    // parameters for the entire timeout (including after the account locks).
    const read = isRead(method, params)
    return new Promise((resolve, reject) => {
      const timer = UNTIMED.has(method)
        ? undefined
        : setTimeout(() => {
            this.waiting.delete(id)
            reject(new DaemonError(read ? 'NETWORK_UNAVAILABLE' : 'EXECUTION_UNKNOWN', 'daemon response timed out'))
          }, read ? this.options.timing?.read ?? 45_000 : this.options.timing?.write ?? 180_000)
      this.waiting.set(id, { method, read, resolve, reject, timer })
      try {
        socket.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }))
      } catch (error) {
        // Nothing left this process: neither a recoverable read nor a write of unknown result.
        clearTimeout(timer)
        this.waiting.delete(id)
        reject(new DaemonError('DAEMON_DISCONNECTED', error instanceof Error ? error.message : String(error)))
      }
    })
  }

  /** Stream a verified full-resolution preview directly from the local daemon over loopback HTTP. */
  async fetchPreview(source: PreviewSource, signal?: AbortSignal): Promise<PreviewResult> {
    const endpoint = this.endpoint
    if (!this.connected || !endpoint) throw new DaemonError('DAEMON_DISCONNECTED', 'daemon disconnected')
    let response: Response
    try {
      response = await fetch(`${endpoint.url}/app/v1/preview`, {
        method: 'POST',
        headers: {
          authorization: `Bearer ${endpoint.token}`,
          'content-type': 'application/json'
        },
        body: JSON.stringify(source),
        signal
      })
    } catch (error) {
      if (signal?.aborted) throw new DaemonError('CANCELLED', 'preview cancelled')
      throw new DaemonError('NETWORK_UNAVAILABLE', reasonOf(error))
    }
    if (!response.ok) {
      const body = await response.json().catch(() => null) as { error?: { code?: string; message?: string } } | null
      throw new DaemonError(body?.error?.code ?? 'UNAVAILABLE', body?.error?.message ?? (response.statusText || 'preview failed'))
    }
    if (response.headers.get('x-dmsg-preview-kind') === 'image') {
      const rawMeta = response.headers.get('x-dmsg-preview-meta') ?? ''
      let meta: PreviewMeta = { kind: 'image', mime: response.headers.get('content-type') || 'application/octet-stream', name: '', size: 0 }
      if (rawMeta) {
        try {
          meta = JSON.parse(Buffer.from(rawMeta, 'base64url').toString('utf8')) as PreviewMeta
        } catch { /* keep header-derived fallback metadata */ }
      }
      const bytes = new Uint8Array(await response.arrayBuffer())
      if (!meta.size) meta.size = bytes.byteLength
      return { kind: 'image', meta, bytes }
    }
    const payload = (await response.json()) as PreviewJsonPayload
    return { kind: 'json', payload }
  }

  /** A person used a window. */
  active() {
    this.call('app/activity').catch(() => {})
  }

  close() {
    const was = this.connected
    const hadError = this.lastError !== undefined
    this.stopConnection()
    this.lastError = undefined
    this.delay = 1000
    if (was || hadError) this.emit('state')
  }
}
