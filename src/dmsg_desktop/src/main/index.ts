/**
 * dMsg desktop, main process. It owns the daemon connection and the owner
 * credential; windows are sandboxed renderers that reach the daemon only
 * through `policy.ts`. The approval window is the only place a request is
 * decided; `dmsg://` links and notifications only open views. A packaged
 * app installs its bundled `dmsg` first (`runtime.ts`) and checks for its
 * updates; the tray and Settings › About dMsg apply one once the daemon
 * stopped for it (`updater.ts`).
 */
import {
  app,
  BrowserWindow,
  clipboard,
  ClipboardItem,
  dialog,
  globalShortcut,
  ipcMain,
  Menu,
  nativeImage,
  nativeTheme,
  net,
  Notification,
  powerMonitor,
  screen,
  shell,
  session as electronSession,
  Tray,
  type IpcMainInvokeEvent
} from 'electron'
import { existsSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs'
import { readFile, rename, rm, writeFile } from 'node:fs/promises'
import { homedir } from 'node:os'
import { join, resolve } from 'node:path'
import { isAppearance, type Appearance } from '../shared/appearance'
import type { DaemonEvent, NoticeActive, PreviewSource } from '../shared/contract'
import { isLocale, resolveLocale, type Locale } from '../shared/locales'
import { notificationBody, notificationText } from '../shared/notification-text'
import { quietUntil, validTimeZone } from '../shared/notification-time'
import { isNoticeAccount, isNoticeHash, isNoticeSequence, isNoticeTarget, noticeCategories, noticeRoute, type NoticeBatch, type NoticeCategory, type NoticeItem, type NoticePreferences, type NoticeStatus, type NoticeTarget } from '../shared/notifications'
import { windowsMovedState } from '../shared/session-state'
import { defaultShortcuts, validBindings } from '../shared/shortcuts'
import { single } from '../shared/single'
import { forgetCopied, hasCopiedSecret } from './clipboard-secret'
import { Daemon, reasonOf } from './daemon'
import { boundsOnScreen, isViewRoute, readDesktopState, trayVariant, type DesktopState } from './desktop-state'
import { DaemonError } from './error'
import { registerFileBridge } from './ipc-files'
import { Notifications } from './notifications'
import { allowPermissionCheck, allowPermissionRequest, APPROVAL_MAIN_ROUTES, APPROVAL_METHODS, externalAllowed, parseLink, stripeCheckoutAllowed, stripePortalAllowed, windowParams } from './policy'
import { resolveRuntime, type Runtime } from './runtime'
import { Shortcuts } from './shortcuts'
import { handleBrokenOutput } from './stdio'
import { textFor } from './text'
import { waitForDaemonExit } from './update'
import { Updates } from './updater'

handleBrokenOutput(process.stdout)
handleBrokenOutput(process.stderr)

const testMode = !app.isPackaged && process.env.DMSG_DESKTOP_TEST === '1'
if (testMode) {
  if (!process.env.DMSG_DESKTOP_USER_DATA) throw new Error('Desktop tests need an isolated profile')
  app.setPath('userData', process.env.DMSG_DESKTOP_USER_DATA)
}
const homeArg = process.argv.find((a) => a.startsWith('--dmsg-home='))?.slice(12)
const home = resolve(homeArg || process.env.DMSG_HOME || join(homedir(), '.dmsg'))
const daemon = new Daemon({
  binary: process.env.DMSG_BIN || 'dmsg',
  minimumVersion: app.isPackaged ? app.getVersion() : undefined,
  resolveRuntime: () => resolveRuntime(app.isPackaged, process.resourcesPath, join(app.getPath('userData'), 'runtime-cache.json')),
  home,
  fixed:
    testMode && process.env.DMSG_DESKTOP_DAEMON
      ? { url: process.env.DMSG_DESKTOP_DAEMON, token: process.env.DMSG_DESKTOP_TOKEN ?? '' }
      : undefined
})

app.setName('dMsg')
if (!app.requestSingleInstanceLock()) app.quit()

let main: BrowserWindow | null = null
/** The main window, closed in macOS full screen, hides once it left full screen; showing it cancels that. */
let hideAfterFullScreen = false
let approval: BrowserWindow | null = null
let tray: Tray | null = null
let trayImages: Record<ReturnType<typeof trayVariant>, Electron.NativeImage> | null = null
let quitting = false
let installingUpdate = false
let waiting = 0
let noticeEpoch = 0
let noticeHistoryLoaded = false
let noticeLegacyAttempted = false
let noticeActivation: string | null = null
let noticeLastResult: 'submitted' | 'shown' | 'failed' | undefined
let screenLocked = false
const noticeActive = new Map<number, { account: string; session: string; target: NoticeTarget }>()
let pendingLink: string | null = null
let trayState = 'connecting'
let trayLocal = false
/** Window bounds, the last view and the desktop's own choices, kept in the app's profile. */
let desktop: DesktopState = { lockOnScreenLock: true }
const keepsDesktopState = !testMode || process.env.DMSG_DESKTOP_TEST_STATE === '1'
const desktopFile = () => join(app.getPath('userData'), 'desktop.json')
let desktopTimer: ReturnType<typeof setTimeout> | undefined

// Bounds and routes are debounced. Commit the small snapshot before acknowledging
// an immediate preference change or quitting, with no older rename left in flight.
function saveDesktop() {
  clearTimeout(desktopTimer)
  desktopTimer = undefined
  try {
    const file = desktopFile()
    writeFileSync(`${file}.tmp`, JSON.stringify(desktop), { mode: 0o600 })
    renameSync(`${file}.tmp`, file)
  } catch { /* Window placement is best effort. */ }
}

let atomicSeq = 0

async function writeAtomic(file: string, content: string) {
  const tmp = `${file}.tmp.${process.pid}.${++atomicSeq}`
  try {
    await writeFile(tmp, content, { mode: 0o600 })
    await rename(tmp, file)
  } catch (error) {
    await rm(tmp, { force: true }).catch(() => {})
    throw error
  }
}

function keepDesktop(change: Partial<DesktopState>, now = false) {
  desktop = { ...desktop, ...change }
  clearTimeout(desktopTimer)
  if (!keepsDesktopState) return
  if (now) saveDesktop()
  else desktopTimer = setTimeout(saveDesktop, 500)
}
app.on('will-quit', () => { if (desktopTimer) saveDesktop() })
/** English until the app is ready and knows its locale. */
let locale: Locale = 'en'
let text = textFor(locale)
let appearance: Appearance = 'system'
const updates = new Updates(() => {
  updateTray(trayState)
  updateMenu()
  broadcast('dmsg:event', { type: 'updates/changed' })
}, async () => {
  const status = await daemon.call('daemon/status', {}) as { account_kind?: string; offline_mode?: boolean }
  return status.account_kind !== 'local' && !status.offline_mode
})
daemon.once('runtime', (runtime: Runtime) => {
  try { updates.start(runtime.action === 'homebrew') }
  catch (error) { console.warn('dMsg update checks could not start:', reasonOf(error)) }
})
/** A person's input in a window is the idle lock's activity, reported at most this often. */
const ACTIVITY_MS = 10_000
const INPUT = new Set(['mouseDown', 'mouseWheel', 'rawKeyDown', 'keyDown', 'touchStart'])
let reported = 0

let cachedPages: { path: string; mtimeMs: number; value: { login: string[]; pairing: string[] } } | null = null

/** Login and pairing pages the desktop may open, from the home's configuration. */
function pages(): { login: string[]; pairing: string[] } {
  const file = join(home, 'config.toml')
  let mtimeMs = -1
  try { mtimeMs = statSync(file).mtimeMs } catch { /* defaults only */ }
  if (cachedPages && cachedPages.path === file && cachedPages.mtimeMs === mtimeMs) return cachedPages.value
  let raw = ''
  if (mtimeMs >= 0) {
    try { raw = readFileSync(file, 'utf8') } catch { /* defaults only */ }
  }
  const value = (name: string) => {
    for (const line of raw.split(/\r?\n/)) {
      // A `#` inside the quoted value belongs to the URL; only one after it is a comment.
      const match = line.trim().match(new RegExp(`^${name}\\s*=\\s*(?:"([^"]+)"|'([^']+)')\\s*(?:#.*)?$`))
      if (match) return match[1] ?? match[2]
    }
    return undefined
  }
  const parsed = {
    login: ['https://dmsg.net/_/login', value('login_url')].filter((v): v is string => !!v),
    pairing: ['https://connect.dmsg.net', value('connect_url')?.replace(/\/$/, '')].filter((v): v is string => !!v)
  }
  cachedPages = { path: file, mtimeMs, value: parsed }
  return parsed
}

function load(window: BrowserWindow, route: string) {
  // Process arguments keep the opening language even after a window reloads.
  // Replay the current choice once its renderer has installed the listeners.
  window.webContents.on('did-finish-load', () => window.webContents.send('dmsg:locale', locale))
  if (process.env.ELECTRON_RENDERER_URL) void window.loadURL(`${process.env.ELECTRON_RENDERER_URL}#${route}`)
  else void window.loadFile(join(__dirname, '../renderer/index.html'), { hash: route })
}

/** Right-click in text: spelling suggestions, then cut, copy, paste and select all in the window's language. */
function textMenu(window: BrowserWindow, params: Electron.ContextMenuParams) {
  const { editFlags, isEditable, selectionText, misspelledWord, dictionarySuggestions } = params
  const items: Electron.MenuItemConstructorOptions[] = []
  if (isEditable && misspelledWord) {
    for (const word of dictionarySuggestions.slice(0, 5)) items.push({ label: word, click: () => window.webContents.replaceMisspelling(word) })
    if (dictionarySuggestions.length) items.push({ type: 'separator' })
  }
  if (isEditable) {
    items.push(
      { role: 'cut', label: text.cut, enabled: editFlags.canCut },
      { role: 'copy', label: text.copy, enabled: editFlags.canCopy },
      { role: 'paste', label: text.paste, enabled: editFlags.canPaste },
      { type: 'separator' },
      { role: 'selectAll', label: text.selectAll, enabled: editFlags.canSelectAll }
    )
  } else if (selectionText.trim()) items.push({ role: 'copy', label: text.copy, enabled: editFlags.canCopy })
  if (items.length) Menu.buildFromTemplate(items).popup({ window })
}

function harden(window: BrowserWindow) {
  window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
  window.webContents.on('will-navigate', (event) => event.preventDefault())
  window.webContents.on('context-menu', (_event, params) => textMenu(window, params))
  // A recorder cannot leave global keys suspended after losing its window.
  const resumeShortcuts = () => { if (window === main) globalShortcut.setSuspended(false) }
  window.on('blur', resumeShortcuts)
  window.on('hide', resumeShortcuts)
  window.on('closed', resumeShortcuts)
  window.webContents.on('did-start-navigation', resumeShortcuts)
  window.webContents.on('render-process-gone', resumeShortcuts)
  const onFocusLoss = () => {
    noticeEpoch++
    scheduleNotices()
  }
  const windowId = window.webContents.id
  window.on('closed', () => { noticeActive.delete(windowId) })
  window.on('blur', onFocusLoss)
  window.on('hide', onFocusLoss)
  window.on('minimize', onFocusLoss)
  window.on('focus', () => {
    noticeEpoch++
    void refreshNotices()
  })
  window.on('show', () => void refreshNotices())
  window.webContents.on('did-navigate', () => {
    noticeActive.delete(windowId)
    noticeEpoch++
    void refreshNotices()
  })
}

/** The language the person picked in the main window, kept in the app's profile. */
const localeFile = () => join(app.getPath('userData'), 'locale')

function applyLocale(next: Locale) {
  locale = next
  text = textFor(next)
  updateTray(trayState)
  updateMenu()
}

/** The appearance the person picked in the main window, kept in the app's profile. */
const appearanceFile = () => join(app.getPath('userData'), 'appearance')

function applyAppearance(next: Appearance) {
  appearance = next
  nativeTheme.themeSource = next
}

/** A window learns its role, the current language and appearance from its arguments. */
function webPreferences(role: 'main' | 'approval') {
  return {
    preload: join(__dirname, '../preload/index.cjs'),
    contextIsolation: true,
    sandbox: true,
    nodeIntegration: false,
    webSecurity: true,
    devTools: !app.isPackaged,
    additionalArguments: [`--dmsg-role=${role}`, `--dmsg-locale=${locale}`, `--dmsg-appearance=${appearance}`]
  }
}

/** The page ground of the current theme, shown before the renderer paints. */
const background = () => (nativeTheme.shouldUseDarkColors ? '#0e1512' : '#f7f8f4')

/** Show the main window; with a route, on that view, else on the one it showed. */
function showMain(route?: string) {
  if (main && !main.isDestroyed()) {
    hideAfterFullScreen = false
    if (route) main.webContents.send('dmsg:navigate', route)
    if (main.isMinimized()) main.restore()
    // A hidden window's page loses first responder, and macOS hands it back
    // on show as if Tab were pressed: the first control, the sidebar toggle,
    // took focus with its ring and tooltip. Focusing the page first keeps
    // whatever it had focused.
    main.webContents.focus()
    main.show()
    main.focus()
    return
  }
  const kept = boundsOnScreen(desktop.bounds, screen.getAllDisplays().map((display) => display.workArea))
  const window = new BrowserWindow({
    width: kept?.width ?? 1180,
    height: kept?.height ?? 760,
    ...(kept ? { x: kept.x, y: kept.y } : {}),
    minWidth: 760,
    minHeight: 540,
    title: 'dMsg',
    autoHideMenuBar: true,
    // On macOS the sidebar sits on the window's own material; the traffic
    // lights sit in the 60px title bar, centred on its line.
    ...(process.platform === 'darwin'
      ? { titleBarStyle: 'hidden', trafficLightPosition: { x: 18, y: 24 }, vibrancy: 'sidebar', backgroundColor: '#00000000' }
      : { backgroundColor: background() }),
    show: false,
    webPreferences: webPreferences('main')
  })
  main = window
  harden(window)
  if (process.platform === 'darwin') {
    // A reload or renderer crash can remove the preview without running its cleanup.
    const restoreWindowButtons = () => window.setWindowButtonVisibility(true)
    window.webContents.on('did-navigate', restoreWindowButtons)
    window.webContents.on('render-process-gone', restoreWindowButtons)
  }
  // Shown once its first frame is ready, in the place it had, never a blank window.
  window.once('ready-to-show', () => {
    if (desktop.maximized && kept) window.maximize()
    if (!testMode || process.env.DMSG_DESKTOP_SHOW === '1') window.show()
  })
  const rememberBounds = () => {
    if (!window.isDestroyed() && !window.isFullScreen() && !window.isMinimized())
      keepDesktop({ bounds: window.isMaximized() ? desktop.bounds : window.getBounds(), maximized: window.isMaximized() })
  }
  window.on('resize', rememberBounds)
  window.on('move', rememberBounds)
  const rememberRoute = (_event: Electron.Event, url: string) => {
    daemon.recovery.leaveView()
    const shown = new URL(url).hash.slice(1).replace(/^\/plan\?tab=(?:membership|names|payments)$/, '/plan')
    if (isViewRoute(shown)) keepDesktop({ route: shown })
  }
  window.webContents.on('did-navigate', rememberRoute)
  window.webContents.on('did-navigate-in-page', (event, url, isMainFrame) => {
    if (isMainFrame) return rememberRoute(event, url)
    // Scriptless mail frames can only signal a link by visiting a local fragment.
    // The reader owns the destinations and still asks for confirmation.
    if (/^about:srcdoc#mail-[a-f0-9-]{36}-\d+$/.test(url)) {
      window.webContents.send('dmsg:mail-link', url)
    }
  })
  load(window, route ?? (isViewRoute(desktop.route) ? desktop.route : '/channels'))
  let leavingFullScreen = false
  // Full screen hides the traffic lights; the title bar takes back their room.
  window.on('enter-full-screen', () => window.webContents.send('dmsg:fullscreen', true))
  window.on('leave-full-screen', () => {
    window.webContents.send('dmsg:fullscreen', false)
    leavingFullScreen = false
    if (!hideAfterFullScreen) return
    hideAfterFullScreen = false
    if (!quitting) window.hide()
  })
  const notifyHidden = () => {
    daemon.recovery.leaveView(false)
    window.webContents.send('dmsg:event', { type: 'window/hidden' })
  }
  window.on('show', () => daemon.recovery.leaveView(true))
  window.on('restore', () => daemon.recovery.leaveView(true))
  window.on('hide', notifyHidden)
  window.on('minimize', notifyHidden)
  window.on('close', (event) => {
    // Closing keeps the tray and the daemon; quitting is explicit.
    if (quitting) return
    event.preventDefault()
    closingHint()
    if (process.platform !== 'darwin' || !(leavingFullScreen || window.isFullScreen())) return window.hide()
    // Hiding a window in full screen leaves its Space behind, black. It hides
    // once the asynchronous exit finished, unless it is shown again first.
    hideAfterFullScreen = true
    if (leavingFullScreen) return
    leavingFullScreen = true
    window.setFullScreen(false)
  })
  window.on('closed', () => {
    cancelAllPreviews()
    main = null
    hideAfterFullScreen = false
  })
}

/** The first time a window closes, say once where dMsg went on running. */
function closingHint() {
  if (desktop.closeHintShown || !keepsDesktopState) return
  keepDesktop({ closeHintShown: true }, true)
  if (Notification.isSupported()) new Notification({ title: 'dMsg', body: process.platform === 'darwin' ? text.stillRunningMenuBar : text.stillRunningTray, silent: true }).show()
}

/** The approval window shows one request from the daemon; it takes no outside parameters but the ID. */
function showApproval(id: string) {
  if (!/^[0-9a-f]{64}$/.test(id)) return
  if (approval && !approval.isDestroyed()) {
    approval.webContents.send('dmsg:navigate', `/approval/${id}`)
    approval.show()
    approval.focus()
    return
  }
  approval = new BrowserWindow({
    width: 460,
    height: 720,
    minWidth: 400,
    minHeight: 560,
    resizable: true,
    title: 'dMsg approval',
    ...(process.platform === 'darwin' ? { titleBarStyle: 'hiddenInset' as const, trafficLightPosition: { x: 12, y: 11 } } : {}),
    backgroundColor: background(),
    autoHideMenuBar: true,
    show: false,
    webPreferences: webPreferences('approval')
  })
  harden(approval)
  const opened = approval
  opened.once('ready-to-show', () => {
    if (!testMode || process.env.DMSG_DESKTOP_SHOW === '1') opened.show()
  })
  load(approval, `/approval/${id}`)
  approval.on('closed', () => (approval = null))
}

/** A `dmsg://` link moves the view; it executes nothing (connect-v1 §8). */
async function openLink(url: string) {
  const link = parseLink(url)
  if (!link) return
  if (link.route === 'browsers') return showMain('/settings/browsers')
  if (link.route === 'redeem') return showMain('/plan?redeem=' + encodeURIComponent(link.code))
  if (link.route === 'billing') return showMain('/plan?billing=' + link.outcome)
  if (link.route === 'join') return showMain(`/channels?join=${link.invitation}`)
  if (link.route === 'wallet') return showMain(`/wallet/${link.wallet}${link.proposal==null?'':`/${link.proposal}`}`)
  if (link.route === 'accept') return showMain(`/plan?accept=${link.token}`)
  // The request ID in a link is only a hint: find the daemon's request for
  // it, by the relay request a page links or by the approval's own ID.
  try {
    await daemon.call('connect/sync')
    const list = (await daemon.call('approval/list', {})) as { id: string; detail?: { requests?: string[] } }[]
    const found = list.find((r) => r.id === link.request || !!r.detail?.requests?.includes(link.request))
    if (found) return showApproval(found.id)
  } catch {
    /* locked or offline: show the main window */
  }
  showMain('/approvals')
}

type Role = 'main' | 'approval' | 'any'

function trust(event: IpcMainInvokeEvent, role: Role) {
  const sender = event.sender
  const isMain = !!main && !main.isDestroyed() && sender === main.webContents
  const isApproval = !!approval && !approval.isDestroyed() && sender === approval.webContents
  const ok = role === 'any' ? isMain || isApproval : role === 'main' ? isMain : isApproval
  if (!ok) throw new DaemonError('FORBIDDEN', 'Not allowed from this window')
}

/** A bridge method only `role`'s window may call; a failure reaches the window as "CODE: message". */
function handle(channel: string, role: Role, work: (event: IpcMainInvokeEvent, ...args: any[]) => unknown) {
  ipcMain.handle(channel, async (event, ...args) => {
    try {
      trust(event, role)
      return await work(event, ...args)
    } catch (error) {
      const code = error instanceof DaemonError ? error.code : 'UNAVAILABLE'
      throw new Error(`${code}: ${error instanceof Error ? error.message : String(error)}`)
    }
  })
}

const fileBridge = registerFileBridge({
  home,
  daemon,
  handle,
  getMainWindow: () => main,
  getApprovalWindow: () => approval,
  getText: () => text
})

handle('dmsg:call', 'any', async (event, method: string, params: unknown) => {
  const fromApproval = !!approval && !approval.isDestroyed() && event.sender === approval.webContents
  if (fromApproval && !APPROVAL_METHODS.has(method)) throw new DaemonError('FORBIDDEN', 'Not allowed from approval window')
  if (['notifications/settings_set', 'notifications/snooze'].includes(method)) trust(event, 'main')
  if (method === 'notifications/settings_set') {
    const zone = (params as { settings?: { quiet_hours?: { timezone?: unknown } } })?.settings?.quiet_hours?.timezone
    if (zone !== undefined && (typeof zone !== 'string' || !validTimeZone(zone))) throw new DaemonError('INVALID_INPUT', 'Time zone')
  }
  if (['notifications/settings_set', 'notifications/snooze', 'channel/settings'].includes(method)) noticeEpoch++
  const validated = windowParams(method, params)
  if (daemon.connecting && !installingUpdate) await daemon.connect()
  return daemon.call(method, validated)
})
handle('dmsg:decide', 'approval', (_event, id: string, digest: string, approve: boolean, password?: string) =>
  daemon.call('approval/respond', { id, digest, password, approve: approve === true, human: true, source: 'gui' })
)
handle('dmsg:grant', 'main', (_event, invite: string, pairing: string) => daemon.call('connect/grant', { invite, pairing, human: true }))
handle('dmsg:login', 'main', async (_event, origin: string, bind: boolean, options?: { provider?: string; action?: string; credentialId?: string }) => {
  if (options?.provider !== undefined && !['ii', 'passkey'].includes(options.provider)) throw new DaemonError('INVALID_INPUT', 'Login provider')
  if (options?.action !== undefined && !['login', 'register', 'logout_all', 'reset_sessions'].includes(options.action)) throw new DaemonError('INVALID_INPUT', 'Login action')
  if (options?.credentialId !== undefined && (typeof options.credentialId !== 'string' || !options.credentialId.length || options.credentialId.length > 1368)) throw new DaemonError('INVALID_INPUT', 'Passkey credential')
  const started = (await daemon.call('session/login', { origin, bind: bind === true, provider: options?.provider, action: options?.action, credential_id: options?.credentialId, source: 'gui' })) as { url: string }
  if (externalAllowed(started.url, pages().login, [])) await shell.openExternal(started.url)
  return started
})
handle('dmsg:open-login', 'main', async (_event, url: string) => {
  if (!externalAllowed(String(url), pages().login, [])) throw new DaemonError('INVALID_INPUT', 'Not a login page')
  await shell.openExternal(String(url))
})
handle('dmsg:stripe-checkout', 'main', async (_event, params: { plan?: unknown; interval?: unknown; mode?: unknown; request_id?: unknown }) => {
  const plan = typeof params?.plan === 'string' ? params.plan : ''
  if (!['Plus', 'Pro', 'Max', 'plus', 'pro', 'max'].includes(plan)) throw new DaemonError('INVALID_INPUT', 'Plan')
  const interval = params?.interval === undefined ? 'Year' : String(params.interval)
  if (!['Year', 'Month'].includes(interval)) throw new DaemonError('INVALID_INPUT', 'Interval')
  const mode = params?.mode === undefined ? 'immediate' : String(params.mode)
  if (!['immediate', 'scheduled'].includes(mode)) throw new DaemonError('INVALID_INPUT', 'Mode')
  const request_id = typeof params?.request_id === 'string' && /^[0-9a-fA-F]{64}$/.test(params.request_id) ? params.request_id : undefined
  const started = (await daemon.call('plan/stripe_checkout', { plan, interval, mode, ...(request_id ? { request_id } : {}) })) as {
    url: string
    session_id: string
    expires_at_ms: number
    scheduled_start_ms?: number | null
  }
  if (!stripeCheckoutAllowed(started.url)) throw new DaemonError('INTEGRITY_FAILED', 'Unexpected Stripe checkout URL')
  let opened = false
  try {
    await shell.openExternal(started.url)
    opened = true
  } catch {
    opened = false
  }
  return { ...started, opened }
})
handle('dmsg:stripe-portal', 'main', async (_event, flow?: unknown) => {
  const target = flow === undefined ? 'manage' : String(flow)
  if (!['manage', 'upgrade', 'payment_method', 'cancel'].includes(target)) throw new DaemonError('INVALID_INPUT', 'Portal flow')
  const started = (await daemon.call('plan/stripe_portal', { flow: target })) as { url: string }
  if (!stripePortalAllowed(started.url)) throw new DaemonError('INTEGRITY_FAILED', 'Unexpected Stripe portal URL')
  await shell.openExternal(started.url)
})
/** The views the approval window sends the person to: a login, the signatures, the account's security, the plan. */
handle('dmsg:show-main', 'approval', (_event, route: string) => {
  if (!APPROVAL_MAIN_ROUTES.has(String(route))) throw new DaemonError('INVALID_INPUT', 'Not a view')
  showMain(String(route))
})
handle('dmsg:pair', 'main', async (_event, copyLink: boolean) => {
  const invite = (await daemon.call('connect/invite')) as { url: string }
  if (!copyLink && externalAllowed(invite.url, [], pages().pairing)) await shell.openExternal(invite.url)
  return invite
})
handle('dmsg:open-approval', 'main', (_event, id: string) => showApproval(id))
/** A language picked in the main window is kept; the tray, dialogs and every window follow it. */
handle('dmsg:set-locale', 'main', async (_event, next: string) => {
  if (!isLocale(next)) throw new DaemonError('INVALID_INPUT', 'Not a supported language')
  await writeAtomic(localeFile(), next)
  applyLocale(next)
  broadcast('dmsg:locale', next)
  void refreshNotices()
})
/** An appearance picked in the main window is kept; every window, menu and dialog follows it. */
handle('dmsg:set-appearance', 'main', async (_event, next: string) => {
  if (!isAppearance(next)) throw new DaemonError('INVALID_INPUT', 'Not a supported appearance')
  await writeAtomic(appearanceFile(), next)
  applyAppearance(next)
})
handle('dmsg:connection', 'any', () => ({
  connected: daemon.connected,
  connecting: daemon.connecting,
  updating: installingUpdate,
  error: installingUpdate ? undefined : daemon.lastError,
  recovery: daemon.recovery.state
}))
handle('dmsg:reconnect', 'any', () => (daemon.connected ? undefined : daemon.connect()))
handle('dmsg:restart-locked-service', 'any', async (_event, session: string) => {
  if (typeof session !== 'string' || !session) throw new DaemonError('INVALID_INPUT', 'Missing locked session')
  // The normal socket reconnect starts a fresh daemon for the same home.
  const result = await daemon.call('daemon/stop', { if_idle: true, locked_session: session }) as { stopped?: boolean } | null
  if (result?.stopped === false) throw new DaemonError('RESTART_BUSY', 'Local service is busy')
  if (result?.stopped !== true) throw new DaemonError('UNAVAILABLE', 'Local service did not confirm shutdown')
})
handle('dmsg:quit', 'any', () => {
  quitting = true
  app.quit()
})
/** What only this app's windows and system integration know. */
const desktopSettings = () => ({ lock_on_screen_lock: desktop.lockOnScreenLock, open_at_login: app.getLoginItemSettings().openAtLogin })
handle('dmsg:desktop-settings', 'main', () => desktopSettings())
const shortcutFile = () => join(app.getPath('userData'), 'shortcuts.json')
let shortcutBindings = defaultShortcuts(process.platform)
try {
  const saved = JSON.parse(readFileSync(shortcutFile(), 'utf8'))
  if (validBindings(saved, process.platform) && (!saved.open || saved.open !== saved.lock)) shortcutBindings = saved
} catch { /* First run or invalid local preferences use the defaults. */ }
let shortcutLocking = false
const globalKeys = new Shortcuts(globalShortcut, process.platform, shortcutBindings, {
  open: () => showMain(),
  lock: () => {
    if (shortcutLocking) return
    shortcutLocking = true
    void daemon.call('session/lock').then(() => {
      main?.close()
      approval?.close()
    }).catch(() => {
      showMain()
      broadcast('dmsg:event', { type: 'shortcuts/lock-failed' })
    }).finally(() => { shortcutLocking = false })
  }
}, async bindings => {
  const file = shortcutFile()
  try {
    await writeFile(`${file}.tmp`, JSON.stringify(bindings))
    await rename(`${file}.tmp`, file)
  } catch {
    throw new DaemonError('LOCAL_STORAGE_UNAVAILABLE', 'Could not save shortcut settings')
  }
})
handle('dmsg:shortcuts', 'main', () => globalKeys.status())
handle('dmsg:shortcuts-capture', 'main', (_event, active: unknown) => {
  if (typeof active !== 'boolean') throw new DaemonError('INVALID_INPUT', 'Shortcut recording')
  if (active && (!main?.isFocused() || !main.isVisible())) throw new DaemonError('FORBIDDEN', 'Shortcut recorder is not focused')
  globalShortcut.setSuspended(active)
})
handle('dmsg:set-shortcuts', 'main', async (_event, bindings: unknown) => {
  globalShortcut.setSuspended(false)
  const result = await globalKeys.configure(bindings)
  broadcast('dmsg:event', { type: 'shortcuts/changed' })
  return result
})
app.on('will-quit', () => globalKeys.dispose())
/** The approval window closes itself once decided. The flows keep it open to look at it, unless they test this. */
handle('dmsg:close-approval', 'approval', () => {
  if (!testMode || process.env.DMSG_DESKTOP_TEST_APPROVAL_CLOSE === '1') approval?.close()
})
handle('dmsg:set-desktop-settings', 'main', (_event, change: { lock_on_screen_lock?: boolean; open_at_login?: boolean }) => {
  if (typeof change?.lock_on_screen_lock === 'boolean') keepDesktop({ lockOnScreenLock: change.lock_on_screen_lock }, true)
  if (typeof change?.open_at_login === 'boolean') {
    app.setLoginItemSettings({ openAtLogin: change.open_at_login, args: ['--hidden'] })
    updateTray(trayState)
  }
  return desktopSettings()
})
/** A `dmsg://` link in a message or letter moves the view, as one from outside the app does. */
handle('dmsg:open-link', 'main', async (_event, url: string) => {
  if (!parseLink(String(url))) throw new DaemonError('INVALID_INPUT', 'Not a dMsg link')
  await openLink(String(url))
})
/** In-flight fullscreen preview fetches; aborted on switch, close, lock or quit. */
const previewControllers = new Map<string, AbortController>()
let previewSeq = 0
function cancelAllPreviews() {
  for (const controller of previewControllers.values()) controller.abort()
  previewControllers.clear()
}
app.on('will-quit', cancelAllPreviews)

function parsePreviewSource(raw: unknown): PreviewSource {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new DaemonError('INVALID_INPUT', 'Preview source')
  const value = raw as Record<string, unknown>
  if (value.source === 'library') {
    if (typeof value.id !== 'string' || !value.id.trim()) throw new DaemonError('INVALID_INPUT', 'Library file ID')
    const version = value.version == null || value.version === '' ? null : typeof value.version === 'string' ? value.version : null
    if (value.version != null && typeof value.version !== 'string') throw new DaemonError('INVALID_INPUT', 'Library version')
    return { source: 'library', id: value.id, version }
  }
  if (value.source === 'channel') {
    if (typeof value.channel !== 'string' || !value.channel.trim()) throw new DaemonError('INVALID_INPUT', 'Channel ID')
    const seq = Number(value.seq)
    if (!Number.isSafeInteger(seq) || seq <= 0) throw new DaemonError('INVALID_INPUT', 'Message sequence')
    return { source: 'channel', channel: value.channel, seq }
  }
  throw new DaemonError('INVALID_INPUT', 'Preview source')
}

handle('dmsg:preview-file', 'main', async (_event, source: unknown, requestId?: unknown) => {
  const parsed = parsePreviewSource(source)
  const key = typeof requestId === 'string' && requestId ? requestId : String(++previewSeq)
  previewControllers.get(key)?.abort()
  const controller = new AbortController()
  previewControllers.set(key, controller)
  try {
    return await daemon.fetchPreview(parsed, controller.signal)
  } finally {
    if (previewControllers.get(key) === controller) previewControllers.delete(key)
  }
})

handle('dmsg:preview-cancel', 'main', (_event, requestId?: unknown) => {
  if (typeof requestId === 'string' && requestId) {
    const controller = previewControllers.get(requestId)
    if (controller) {
      previewControllers.delete(requestId)
      controller.abort()
    }
  } else {
    cancelAllPreviews()
  }
})

/** An image shown in a window, to the clipboard: PNG or JPEG bytes, the formats `nativeImage` decodes. */
handle('dmsg:copy-image', 'main', async (_event, input: Uint8Array) => {
  const image =
    input instanceof Uint8Array && input.byteLength > 0 && input.byteLength <= 80 * 1024 * 1024
      ? nativeImage.createFromBuffer(Buffer.from(input.buffer, input.byteOffset, input.byteLength))
      : null
  if (!image || image.isEmpty()) throw new DaemonError('INVALID_INPUT', 'Not an image')
  await clipboard.write([new ClipboardItem({ 'image/png': new Blob([new Uint8Array(image.toPNG())], { type: 'image/png' }) })])
})
/** What an MCP client runs to reach this daemon: the installed binary and its home. */
handle('dmsg:runtime', 'main', () => ({ binary: daemon.options.binary, home: daemon.options.home }))
handle('dmsg:fullscreen', 'main', () => main?.isFullScreen() === true)
handle('dmsg:file-preview-open', 'main', (_event, open) => {
  if (typeof open !== 'boolean') throw new DaemonError('INVALID_INPUT', 'Expected a boolean')
  if (process.platform === 'darwin') main?.setWindowButtonVisibility(!open)
})
handle('dmsg:updates', 'main', () => updates.info())
handle('dmsg:set-update-channel', 'main', (_event, channel) => updates.setChannel(channel))
handle('dmsg:check-updates', 'main', () => updates.check())
handle('dmsg:apply-update', 'main', () => applyUpdate())

function broadcast(channel: string, payload: unknown) {
  for (const window of [main, approval]) if (window && !window.isDestroyed()) window.webContents.send(channel, payload)
}

/** Actual native focus is required; a hidden or locked screen is never a viewport. */
function noticeForeground() {
  return !screenLocked && [main, approval].some((window) => window && !window.isDestroyed() && window.isVisible() && window.isFocused() && !window.isMinimized())
}

const xmlText = (value: string) => value.replace(/[&<>"']/g, (character) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&apos;' })[character]!)
const nativeNotices = new Notifications({
  create: (options) => new Notification({ ...options, ...(process.platform === 'win32' ? {
    toastXml: `<toast launch="dmsg-notice:${options.id}"><visual><binding template="ToastGeneric"><text>dMsg</text><text>${xmlText(options.body)}</text></binding></visual>${options.silent ? '<audio silent="true"/>' : ''}</toast>`
  } : {}) }),
  body: (category, count) => notificationBody(locale, category, count),
  foreground: noticeForeground,
  inApp: (plan) => {
    const window = [main, approval].find((window) => window && !window.isDestroyed() && window.isFocused() && window.isVisible())
    window?.webContents.send('dmsg:event', { type: 'notifications/present', data: plan })
  },
  open: (plan) => openNotice(plan.account, plan.target, plan.covered.length === 1 ? plan.covered[0].id : undefined, true, plan.covered.length === 1 ? plan.covered[0].version : undefined),
  result: (plan, result) => {
    if (!plan.in_app && result !== 'suppressed') noticePlatformResult(result)
    return daemon.call('notifications/result', { account: plan.account, system_id: plan.system_id, delivery_id: plan.delivery_id, result })
  },
  remove: (id) => { if (process.platform === 'darwin') Notification.remove(id) },
  activation: process.platform === 'win32'
})

function noticePlatformResult(result: 'submitted' | 'shown' | 'failed') {
  noticeLastResult = result
  broadcast('dmsg:event', { type: 'notifications/platform' })
}

async function openNotice(account: string, target: NoticeTarget, id?: string, native = false, version?: string) {
  if (!isNoticeAccount(account) || !isNoticeTarget(target)) throw new DaemonError('INVALID_INPUT', 'Notification target')
  const entry = `/reminders?account=${account}${id ? `&item=${id}` : ''}${version ? `&version=${version}` : ''}`
  const status = await daemon.call('daemon/status').catch(() => null) as { account?: string; state?: string; session?: string } | null
  if (!status) return showMain(entry)
  if (native) {
    const prefs = await daemon.call('notifications/settings', { account }).catch(() => null) as NoticePreferences | null
    if (!prefs?.account?.enabled) return showMain(`${entry}&ended=1`)
  }
  if (status.account !== account || status.state !== 'unlocked') return showMain(entry)
  let resolvedTarget = target
  // Read through the original business interface before navigating. A completed
  // approval still opens that approval's result, never another waiting request.
  try {
    switch (resolvedTarget.kind) {
      case 'approval': await daemon.call('approval/show', { id: resolvedTarget.id }); break
      case 'channel': await daemon.call('channel/show', { id: resolvedTarget.id }); break
      case 'inbox': await daemon.call('inbox/list'); break
      case 'email':
        if (resolvedTarget.id) {
          try { await daemon.call('email/get', { email_id: resolvedTarget.id }) }
          catch (error) {
            if (!(error instanceof DaemonError) || error.code !== 'NOT_FOUND') throw error
            // A push or feed entry can precede this device's mailbox sync.
            await daemon.call('email/sync')
            try { await daemon.call('email/get', { email_id: resolvedTarget.id }) }
            catch (retry) {
              if (!(retry instanceof DaemonError) || retry.code !== 'NOT_FOUND') throw retry
              resolvedTarget = { kind: 'email', id: null }
            }
          }
        }
        break
      case 'recovery': await daemon.call('account/security'); break
      case 'wallet': {
        const proposal = Number(resolvedTarget.id.proposal)
        if (!Number.isSafeInteger(proposal)) return showMain(`${entry}&ended=1`)
        await daemon.call('wallet/proposal', { wallet: resolvedTarget.id.wallet, id: proposal })
        break
      }
      case 'plan': await daemon.call('plan/status', { mode: 'fresh' }); break
    }
  } catch (error) {
    if (error instanceof DaemonError && ['NOT_FOUND', 'FORBIDDEN', 'EXPIRED'].includes(error.code)) return showMain(`${entry}&ended=1&reason=${error.code}`)
    // The original view can show its last trusted state and offer a retry offline.
  }
  const current = await daemon.call('daemon/status').catch(() => null) as { account?: string; state?: string; session?: string } | null
  if (!current || current.account !== account || current.state !== 'unlocked' || current.session !== status.session) return showMain(entry)
  if (resolvedTarget.kind === 'approval') showApproval(resolvedTarget.id)
  else {
    let route = noticeRoute(resolvedTarget)
    if (resolvedTarget.kind === 'summary' && route === '/reminders') route += `?account=${account}`
    showMain(route)
  }
}

/** How often the main process looks for a returning connection; Electron has no event for it. */
const NETWORK_POLL_MS = 10_000

/** A wake or a returning connection ends the daemon's waits for the network. */
function networkReturned() {
  if (daemon.connected) daemon.call('app/network').catch(() => {})
}

let noticeCoalesce: ReturnType<typeof setTimeout> | undefined
function scheduleNotices() {
  if (!daemon.connected || quitting) return
  if (noticeCoalesce) return
  noticeCoalesce = setTimeout(() => {
    noticeCoalesce = undefined
    void refreshNotices()
  }, 50)
}

/** The tray counts the open account, like the bell; the badge follows the owner's preference. */
function showCounts(counts: NoticeStatus | undefined, account: string | undefined, state: string) {
  if (!counts) return
  const actionable = counts.accounts.find((entry) => entry.account === account)?.counts.actionable ?? 0
  if (waiting !== actionable) {
    waiting = actionable
    updateTray(state)
  }
  const badge = Math.max(0, Math.min(2_147_483_647, counts.badge || 0))
  app.setBadgeCount(badge)
  // The daemon applies the badge preference. Pending verification alone is
  // not unread work and must not turn a zero count back into a Dock dot.
  if (process.platform === 'darwin') app.dock?.setBadge(badge > 99 ? '99+' : badge ? String(badge) : '')
}

/** One serialized native consumer; no renderer can call next/result/context. */
const refreshNotices = single(async () => {
  if (!daemon.connected || quitting) return
  clearTimeout(noticeCoalesce)
  noticeCoalesce = undefined
  const epoch = noticeEpoch
  try {
    const status = await daemon.call('daemon/status') as { account?: string; account_kind?: string; offline_mode?: boolean; state?: string; session?: string }
    if (epoch !== noticeEpoch) return
    if (status.state !== 'unlocked') void forgetCopied()
    const state = status.state ?? 'unknown'
    const local = status.account_kind === 'local'
    const quiet = local || !!status.offline_mode
    const hadWaiting = waiting !== 0
    const sessionChanged = state !== trayState || local !== trayLocal || (quiet && hadWaiting)
    trayLocal = local
    if (quiet) {
      waiting = 0
      app.setBadgeCount(0)
      app.dock?.setBadge('')
    }
    // The lock action must follow the session even while notification reads are pending.
    if (sessionChanged) updateTray(state)
    if (quiet) return
    if (!noticeLegacyAttempted) {
      noticeLegacyAttempted = true
      try {
        let plans = {}
        try { plans = JSON.parse(await readFile(join(app.getPath('userData'), 'reminders.json'), 'utf8')) }
        catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error }
        await daemon.call('notifications/migrate', { plans })
      } catch { console.warn('Notification reminder migration is pending') }
    }
    const preferences = await daemon.call('notifications/settings') as NoticePreferences
    if (epoch !== noticeEpoch || !preferences.global || !status.session) return
    const foreground = noticeForeground()
    const focusedWindow = foreground ? [main, approval].find((window) => window && !window.isDestroyed() && window.isFocused() && window.isVisible()) : undefined
    const activeEntry = focusedWindow ? noticeActive.get(focusedWindow.webContents.id) : undefined
    const activeTarget = foreground && status.state === 'unlocked' && activeEntry && activeEntry.account === status.account && activeEntry.session === status.session
      ? activeEntry.target : null
    await daemon.call('notifications/context', { session: status.session, locale, context: {
      now: 0, allowed: Notification.isSupported() && preferences.global.enabled,
      foreground, active_target: activeTarget,
      quiet_until: quietUntil(preferences.global, Date.now()), can_update: false, remote_owner: false
    } })
    if (epoch !== noticeEpoch) return
    // The core has already recorded this batch, so it is always carried out:
    // `present` looks at the current focus, and a later change reads again.
    const batch = await daemon.call('notifications/next', { restore: !noticeHistoryLoaded }) as NoticeBatch
    showCounts(batch.status, status.account, state)
    if (!noticeHistoryLoaded && Array.isArray(batch.history)) {
      const history = !testMode && process.platform === 'darwin' && Notification.isSupported() ? await Notification.getHistory().catch(() => []) : []
      nativeNotices.restore(history, batch.history)
      noticeHistoryLoaded = true
      if (noticeActivation) {
        const id = noticeActivation
        noticeActivation = null
        if (!await nativeNotices.activate(id)) showMain('/reminders?ended=1')
      }
    }
    nativeNotices.remove((batch.remove ?? []).filter(isNoticeHash))
    for (const plan of batch.plans ?? []) nativeNotices.present(plan)
  } catch {
    // Durable projections remain queryable; reconnect/events retry presentation.
  }
})

handle('dmsg:notification-permission', 'main', () => ({
  supported: Notification.isSupported(), permission: Notification.isSupported() ? 'system_managed' : 'unsupported',
  settings_available: ['darwin', 'win32'].includes(process.platform), last_result: noticeLastResult
}))
handle('dmsg:notification-settings', 'main', async () => {
  if (process.platform === 'darwin') await shell.openExternal('x-apple.systempreferences:com.apple.Notifications-Settings.extension')
  else if (process.platform === 'win32') await shell.openExternal('ms-settings:notifications')
})
handle('dmsg:notification-test', 'main', () => {
  if (!Notification.isSupported()) throw new DaemonError('UNSUPPORTED_PROTOCOL', 'System notifications')
  nativeNotices.test(notificationText(locale).noticeTest, noticePlatformResult)
})
handle('dmsg:notification-open', 'any', async (_event, account: string, id: string, version?: string) => {
  if (version !== undefined && (!isNoticeSequence(version) || version === '0')) throw new DaemonError('INVALID_INPUT', 'Notification version')
  if (!isNoticeAccount(account)) throw new DaemonError('INVALID_INPUT', 'Notification identity')
  if (noticeCategories.includes(id as NoticeCategory)) {
    // Validate the original local account before opening its summary. This IPC
    // is available in either window, without granting arbitrary navigation.
    await daemon.call('notifications/settings', { account })
    return openNotice(account, { kind: 'summary', id: id as NoticeCategory })
  }
  if (!isNoticeHash(id)) throw new DaemonError('INVALID_INPUT', 'Notification identity')
  const list = await daemon.call('notifications/list', { account, id }) as { items: NoticeItem[] }
  const item = list.items.find((item) => item.id === id && item.account === account)
  if (!item) return showMain(`/reminders?account=${account}&ended=1`)
  if (version && BigInt(version) > BigInt(item.version)) throw new DaemonError('VERSION_CONFLICT', 'Notification version')
  const target = item.target.kind === 'email' && !item.target.id && item.open && item.unread === 1
    && (!version || version === item.version) && isNoticeHash(item.hint_id)
    ? { kind: 'email' as const, id: item.hint_id } : item.target
  await openNotice(account, target, id, false, version ?? item.version)
})
handle('dmsg:notification-active', 'any', (event, value: NoticeActive | null) => {
  const sender = event.sender.id
  if (!value || value.target === null) {
    if (!noticeActive.delete(sender)) return
  } else {
    if (!isNoticeAccount(value.account) || typeof value.session !== 'string' || !isNoticeTarget(value.target)) {
      throw new DaemonError('INVALID_INPUT', 'Notification target')
    }
    const current = noticeActive.get(sender)
    if (current?.account === value.account && current.session === value.session
      && JSON.stringify(current.target) === JSON.stringify(value.target)) return
    noticeActive.set(sender, { account: value.account, session: value.session, target: value.target })
  }
  noticeEpoch++
  scheduleNotices()
})


/** Restart into a downloaded update, or open the release page of one this package cannot install. */
function applyUpdate() {
  return updates.apply(
    (method, params) => daemon.call(method, params),
    // A copied secret leaves first, so the installing quit is never held.
    async () => {
      quitting = true
      installingUpdate = true
      daemon.close()
      broadcast('dmsg:event', { type: 'connection/changed' })
      await Promise.all([forgetCopied(), waitForDaemonExit(() => existsSync(join(home, 'daemon.json')))])
    },
    async () => {
      quitting = false
      installingUpdate = false
      broadcast('dmsg:event', { type: 'connection/changed' })
      await daemon.connect()
    },
    text
  )
}

/** A check asked for from the tray says what it found; the window shows it in Settings › About dMsg. */
async function checkFromTray() {
  const state = await updates.check()
  if (updates.info().homebrew) return showMain('/settings/about')
  if (state.kind === 'latest') {
    await dialog.showMessageBox({ type: 'info', message: text.upToDate(app.getVersion()) })
  } else if (state.kind === 'error') {
    await dialog.showMessageBox({ type: 'warning', message: text.updateFailed, detail: state.message })
  } else if (state.kind === 'downloading') {
    await dialog.showMessageBox({ type: 'info', message: text.updateAvailable(state.version), detail: text.updateDownloading })
  } else if (state.kind === 'available') {
    const { response } = await dialog.showMessageBox({
      type: 'info',
      message: text.updateAvailable(state.version),
      detail: text.updateManual,
      buttons: [text.downloadUpdate(state.version), text.later],
      defaultId: 0,
      cancelId: 1
    })
    if (response === 0) await applyUpdate()
  }
}

/** The tray's update item: nothing in a development run, else where the update stands. */
function updateItem(): Electron.MenuItemConstructorOptions[] {
  const state = updates.state
  if (updates.info().homebrew) return [{ label: text.checkUpdates, click: () => void checkFromTray() }]
  switch (state.kind) {
    case 'off':
      return []
    case 'ready':
      return [{ label: text.restartToUpdate(state.version), click: () => void applyUpdate() }]
    case 'available':
      return [{ label: text.downloadUpdate(state.version), click: () => void applyUpdate() }]
    case 'checking':
    case 'downloading':
      return [{ label: state.kind === 'checking' ? text.checking : text.downloading, enabled: false }]
    default:
      return [{ label: text.checkUpdates, click: () => void checkFromTray() }]
  }
}

/**
 * The tray shows the Gate with its diamond, and a badge at the top right
 * while a request waits; a separate bottom-right lock marks a locked account.
 * macOS tints template images for the menu bar;
 * elsewhere the mark keeps its tile so it shows on dark and light taskbars.
 */
function trayImage(variant: ReturnType<typeof trayVariant>) {
  const mac = process.platform === 'darwin'
  const badge = variant === 'idle' ? '' : variant[0].toUpperCase() + variant.slice(1)
  const name = `tray${badge}${mac ? 'Template' : ''}.png`
  const image = nativeImage.createFromPath(join(__dirname, '../../resources', name))
  if (mac) image.setTemplateImage(true)
  return image
}

function updateTray(state: string) {
  trayState = state
  if (!tray) return
  if (trayImages) tray.setImage(trayImages[trayVariant(state, waiting)])
  const label = windowsMovedState(state, locale, process.platform) ?? text.state(state)
  tray.setToolTip(text.tooltip(app.getVersion(), label, waiting))
  tray.setContextMenu(
    Menu.buildFromTemplate([
      { label: `dMsg: ${label}`, enabled: false },
      ...(trayLocal ? [] : [{ label: `${notificationText(locale).noticeTitle} (${waiting})`, click: () => showMain('/reminders') }]),
      { type: 'separator' },
      { label: text.open, click: () => showMain() },
      { label: text.lock, enabled: state === 'unlocked', click: () => void daemon.call('session/lock').catch(() => {}) },
      { type: 'separator' },
      ...updateItem(),
      {
        label: text.openAtLogin,
        type: 'checkbox',
        checked: app.getLoginItemSettings().openAtLogin,
        click: (item) => {
          app.setLoginItemSettings({ openAtLogin: item.checked, args: ['--hidden'] })
          broadcast('dmsg:event', { type: 'desktop/changed' })
        }
      },
      { type: 'separator' },
      {
        label: text.quit,
        click: () => {
          quitting = true
          app.quit()
        }
      }
    ])
  )
}

/**
 * The menu bar in the interface language, rebuilt when it changes. Packaged
 * apps have no reload or developer tools; every other command is the system's
 * own, and no accelerator takes a key the windows answer themselves.
 */
function updateMenu() {
  if (!app.isReady()) return
  const mac = process.platform === 'darwin'
  const quit = () => {
    quitting = true
    app.quit()
  }
  const template: Electron.MenuItemConstructorOptions[] = [
    ...(mac
      ? [{
          label: 'dMsg',
          submenu: [
            { role: 'about', label: text.about },
            { type: 'separator' },
            { label: text.settings, accelerator: 'Cmd+,', click: () => showMain('/settings') },
            ...updateItem(),
            { type: 'separator' },
            { role: 'services', label: text.services },
            { type: 'separator' },
            { role: 'hide', label: text.hide },
            { role: 'hideOthers', label: text.hideOthers },
            { role: 'unhide', label: text.showAll },
            { type: 'separator' },
            { label: text.quit, accelerator: 'Cmd+Q', click: quit }
          ]
        } as Electron.MenuItemConstructorOptions]
      : []),
    {
      label: text.menuEdit,
      submenu: [
        { role: 'undo', label: text.undo },
        { role: 'redo', label: text.redo },
        { type: 'separator' },
        { role: 'cut', label: text.cut },
        { role: 'copy', label: text.copy },
        { role: 'paste', label: text.paste },
        { role: 'selectAll', label: text.selectAll }
      ]
    },
    {
      label: text.menuView,
      submenu: [
        ...(app.isPackaged ? [] : ([{ role: 'reload', accelerator: 'CmdOrCtrl+Shift+R' }, { role: 'toggleDevTools' }, { type: 'separator' }] as Electron.MenuItemConstructorOptions[])),
        { role: 'resetZoom', label: text.actualSize },
        { role: 'zoomIn', label: text.zoomIn },
        { role: 'zoomOut', label: text.zoomOut },
        { type: 'separator' },
        { role: 'togglefullscreen', label: text.fullScreen }
      ]
    },
    {
      label: text.menuWindow,
      submenu: [
        { role: 'minimize', label: text.minimize },
        ...(mac ? ([{ role: 'zoom', label: text.zoom }] as Electron.MenuItemConstructorOptions[]) : []),
        { role: 'close', label: text.close },
        ...(mac ? ([{ type: 'separator' }, { role: 'front', label: text.bringToFront }] as Electron.MenuItemConstructorOptions[]) : [])
      ]
    },
    {
      label: text.menuHelp,
      role: 'help',
      submenu: [
        { label: text.website, click: () => void shell.openExternal('https://dmsg.net') },
        ...(mac ? [] : [{ type: 'separator' } as Electron.MenuItemConstructorOptions, ...updateItem(), { label: text.quit, click: quit }])
      ]
    }
  ]
  Menu.setApplicationMenu(Menu.buildFromTemplate(template))
}

daemon.on('event', (event: DaemonEvent) => {
  if (event.type === 'session/changed') fileBridge.invalidateSession(true)
  else if (event.type === 'resync') fileBridge.cancelImport()
  if (event.type === 'session/changed') { cancelAllPreviews(); void updates.sessionChanged() }
  broadcast('dmsg:event', event)
  // Sync projects its own notifications, and the daemon announces those.
  if (['notifications/changed', 'session/changed', 'resync'].includes(event.type)) {
    noticeEpoch++
    if (event.type === 'session/changed' || event.type === 'resync') noticeActive.clear()
    void refreshNotices()
  }
})
// The tray follows the connection: the daemon's state once connected, else connecting again.
daemon.on('state', () => {
  if (!daemon.connected) {
    fileBridge.invalidateSession(true)
    cancelAllPreviews()
  }
  broadcast('dmsg:event', { type: 'connection/changed' })
  if (daemon.connected) {
    noticeHistoryLoaded = false
    noticeEpoch++
    void refreshNotices()
  } else updateTray('connecting')
})

app.on('second-instance', (_event, argv) => {
  const link = argv.find((a) => a.startsWith('dmsg://'))
  if (link) void openLink(link)
  else showMain()
})
app.on('open-url', (event, url) => {
  event.preventDefault()
  if (app.isReady()) void openLink(url)
  else pendingLink = url
})
// The Dock icon brings back the main window that closing hid.
app.on('activate', () => {
  if (app.isReady()) showMain()
})
app.on('web-contents-created', (_event, contents) => {
  contents.on('will-attach-webview', (event) => event.preventDefault())
  contents.on('input-event', (_event, input) => {
    if (!INPUT.has(input.type) || Date.now() - reported < ACTIVITY_MS) return
    reported = Date.now()
    daemon.active()
  })
})
app.on('before-quit', (event) => {
  quitting = true
  noticeEpoch++
  // Whether the clipboard still holds a copied secret is read
  // asynchronously, and Electron does not wait for that: without a window
  // the read finished only after `quit`. The quit waits for it instead.
  if (hasCopiedSecret()) {
    event.preventDefault()
    void forgetCopied().finally(() => app.quit())
    return
  }
  daemon.close()
})
app.on('window-all-closed', () => {
  if (testMode || quitting) app.quit()
})

app.on('ready', (_event, launchInfo) => {
  const info = launchInfo as Partial<Electron.NotificationResponse>
  if (typeof info?.identifier === 'string' && !info.actionIdentifier?.endsWith('DismissActionIdentifier'))
    noticeActivation = /^[A-Za-z0-9_-]{16}$/.test(info.identifier) ? info.identifier : 'unknown'
})

app.whenReady().then(async () => {
  // Default-deny Electron permissions: camera frames belong only to the main app's
  // top frame, never the approval window or an embedded frame. No microphone permission is granted.
  electronSession.defaultSession.setPermissionCheckHandler((contents, permission, _origin, details) =>
    allowPermissionCheck(permission, !!main && !main.isDestroyed() && contents === main.webContents && details.isMainFrame === true, details.mediaType))
  electronSession.defaultSession.setPermissionRequestHandler((contents, permission, respond, details) =>
    respond(allowPermissionRequest(permission, !!main && !main.isDestroyed() && contents === main.webContents && details.isMainFrame === true, 'mediaTypes' in details ? details.mediaTypes : undefined)))
  // A person who stepped away from this computer also left dMsg open; the toggle is under Security.
  const lockForAbsence = () => {
    if (desktop.lockOnScreenLock && daemon.connected) daemon.call('session/lock').catch(() => {})
  }
  powerMonitor.on('lock-screen', () => { screenLocked = true; noticeActive.clear(); noticeEpoch++; lockForAbsence(); void refreshNotices() })
  powerMonitor.on('suspend', lockForAbsence)
  powerMonitor.on('unlock-screen', () => { screenLocked = false; noticeEpoch++; void refreshNotices() })
  powerMonitor.on('resume', () => { noticeEpoch++; void refreshNotices(); networkReturned() })
  let online = net.isOnline()
  setInterval(() => {
    const now = net.isOnline()
    if (now && !online) networkReturned()
    online = now
  }, NETWORK_POLL_MS).unref()
  if (process.platform === 'win32') Notification.handleActivation((details) => {
    const match = /^dmsg-notice:([A-Za-z0-9_-]{16})$/.exec(details.arguments)
    if (!match) { noticeActivation = 'unknown'; showMain('/reminders?ended=1'); return }
    if (!noticeHistoryLoaded) noticeActivation = match[1]
    else void nativeNotices.activate(match[1]).then((opened) => { if (!opened) showMain('/reminders?ended=1') })
  })
  if (keepsDesktopState) {
    try {
      desktop = readDesktopState(readFileSync(desktopFile(), 'utf8'))
    } catch {
      /* the first run */
    }
  }
  let stored: string | null = null
  try {
    stored = readFileSync(localeFile(), 'utf8').trim()
  } catch {
    /* no choice yet */
  }
  applyLocale(resolveLocale(stored, [...app.getPreferredSystemLanguages(), app.getLocale()]))
  if (!testMode || process.env.DMSG_DESKTOP_TEST_SHORTCUTS === '1') globalKeys.start()
  try {
    const kept = readFileSync(appearanceFile(), 'utf8').trim()
    if (isAppearance(kept)) applyAppearance(kept)
  } catch {
    /* the system's appearance */
  }
  if (!testMode) {
    if (process.defaultApp && process.argv[1]) app.setAsDefaultProtocolClient('dmsg', process.execPath, [resolve(process.argv[1])])
    else app.setAsDefaultProtocolClient('dmsg')
  }
  if (!testMode || process.env.DMSG_DESKTOP_TEST_TRAY === '1') {
    trayImages = { idle: trayImage('idle'), waiting: trayImage('waiting'), locked: trayImage('locked'), lockedWaiting: trayImage('lockedWaiting') }
    tray = new Tray(trayImages.idle)
    // On Windows the tray icon's left click is how a closed window comes back.
    if (process.platform === 'win32') tray.on('click', () => showMain())
    updateTray('connecting')
  }
  const connecting = daemon.connect()
  // Opened at login, the app starts in the tray.
  if (!process.argv.includes('--hidden') && !app.getLoginItemSettings().wasOpenedAtLogin) showMain(noticeActivation ? '/reminders' : undefined)
  await connecting
  const link = pendingLink ?? process.argv.find((a) => a.startsWith('dmsg://'))
  if (link) void openLink(link)
})
