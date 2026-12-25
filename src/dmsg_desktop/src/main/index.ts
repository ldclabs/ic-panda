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
  systemPreferences,
  Tray,
  type IpcMainInvokeEvent
} from 'electron'
import { createHash } from 'node:crypto'
import { existsSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { mkdtemp, readFile, rename, rm, stat, writeFile } from 'node:fs/promises'
import { homedir, tmpdir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { isAppearance, type Appearance } from '../shared/appearance'
import type { DaemonEvent, PreviewSource } from '../shared/contract'
import { webDestination } from '../shared/links'
import { isLocale, resolveLocale, type Locale } from '../shared/locales'
import { windowsMovedState } from '../shared/session-state'
import { single } from '../shared/single'
import { walletHistoryCsv } from '../shared/wallet-report'
import { Daemon, reasonOf } from './daemon'
import { DaemonError } from './error'
import { PreparedOperation } from './prepared-operation'
import { preferencesWriter } from './preferences'
import { allowPermissionCheck, allowPermissionRequest, APPROVAL_MAIN_ROUTES, APPROVAL_METHODS, externalAllowed, legacyAllowed, parseLink, safeFileName, stripeCheckoutAllowed, stripePortalAllowed, windowParams } from './policy'
import { resolveRuntime, type Runtime } from './runtime'
import { Notifications } from './notifications'
import { isNoticeAccount, isNoticeHash, isNoticeSequence, isNoticeTarget, noticeCategories, noticeRoute, type NoticeCategory, type NoticeBatch, type NoticeItem, type NoticePreferences, type NoticeStatus, type NoticeTarget } from '../shared/notifications'
import { quietUntil, validTimeZone } from '../shared/notification-time'
import { notificationBody, notificationText } from '../shared/notification-text'
import type { NoticeActive } from '../shared/contract'
import { textFor } from './text'
import { boundsOnScreen, isViewRoute, readDesktopState, type DesktopState } from './desktop-state'
import { trayVariant } from './tray-state'
import { waitForDaemonExit } from './update'
import { Updates } from './updater'
import { handleBrokenOutput } from './stdio'
import { Shortcuts } from './shortcuts'
import { defaultShortcuts, validBindings } from '../shared/shortcuts'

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
  resolveRuntime: () => resolveRuntime(app.isPackaged, process.resourcesPath),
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
/** A copied secret leaves the clipboard after this long, unless something replaced it; locking or quitting clears it sooner. */
const CLEAR_MS = 30_000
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

const MAX_BRIDGE_BYTES = 8 * 1024 * 1024
const MAX_PASTE_IMAGE_BYTES = 50 * 1024 * 1024

function activeWindow(window: BrowserWindow | null): BrowserWindow {
  if (!window || window.isDestroyed()) throw new DaemonError('UNAVAILABLE', 'Window closed')
  return window
}

function pathInside(dir: string, target: string): boolean {
  const base = resolve(dir)
  const resolved = resolve(target)
  return resolved !== base && dirname(resolved) === base
}

/** A file the person picks in the main window's open dialog; null when cancelled. */
async function pickFile(options: Electron.OpenDialogOptions = {}): Promise<string | null> {
  const picked = await dialog.showOpenDialog(activeWindow(main), { properties: ['openFile'], ...options })
  return picked.canceled ? null : (picked.filePaths[0] ?? null)
}

/** Where the person saves, from the main window's save dialog; null when cancelled. */
async function pickSave(options: Electron.SaveDialogOptions): Promise<string | null> {
  const picked = await dialog.showSaveDialog(activeWindow(main), options)
  return picked.canceled ? null : picked.filePath || null
}

// Native file dialogs may outlive the unlocked workspace that opened them.
let fileSession = 0

handle('dmsg:email-save-attachment', 'main', async (_event, id: string, index: number, digest: string) => {
  const session = fileSession
  const detail = await daemon.call('email/get', { email_id: id, allow_remote_images: false }) as {
    attachments: { filename: string; sha256: string; size: number; data_b64?: string }[]
  }
  const file = detail.attachments[index]
  if (session !== fileSession) return false
  if (!file || file.sha256 !== digest || typeof file.data_b64 !== 'string') throw new DaemonError('NOT_FOUND', 'Attachment unavailable')
  const bytes = Buffer.from(file.data_b64, 'base64url')
  if (bytes.length !== file.size || createHash('sha256').update(bytes).digest('hex') !== digest) throw new DaemonError('INTEGRITY_FAILED', 'Attachment verification failed')
  const path = await pickSave({ defaultPath: safeFileName(file.filename, 'attachment') })
  if (!path || session !== fileSession) return false
  await writeFile(path, bytes, { mode: 0o600 })
  return true
})

handle('dmsg:contacts-export-vcard', 'main', async () => {
  const session = fileSession
  const path = await pickSave({ defaultPath: 'dmsg-contacts.vcf', filters: [{ name: 'vCard', extensions: ['vcf'] }] })
  if (!path || session !== fileSession) return null
  const { vcard } = await daemon.call('contacts/export_vcard', {}) as { vcard: string }
  if (session !== fileSession) return null
  await writeFile(path, vcard, { mode: 0o600 })
  return vcard
})

handle('dmsg:contacts-pick-vcard', 'main', async () => {
  const session = fileSession
  const path = await pickFile({ filters: [{ name: 'vCard', extensions: ['vcf', 'vcard'] }] })
  if (!path || session !== fileSession) return null
  if ((await stat(path)).size > MAX_BRIDGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'vCard exceeds 8 MiB')
  const text = await readFile(path, 'utf8')
  return session === fileSession ? text : null
})

handle('dmsg:call', 'any', (event, method: string, params: unknown) => {
  const fromApproval = !!approval && !approval.isDestroyed() && event.sender === approval.webContents
  if (fromApproval && !APPROVAL_METHODS.has(method)) throw new DaemonError('FORBIDDEN', 'Not allowed from approval window')
  if (['notifications/settings_set', 'notifications/snooze'].includes(method)) trust(event, 'main')
  if (method === 'notifications/settings_set') {
    const zone = (params as { settings?: { quiet_hours?: { timezone?: unknown } } })?.settings?.quiet_hours?.timezone
    if (zone !== undefined && (typeof zone !== 'string' || !validTimeZone(zone))) throw new DaemonError('INVALID_INPUT', 'Time zone')
  }
  if (['notifications/settings_set', 'notifications/snooze', 'channel/settings'].includes(method)) noticeEpoch++
  return daemon.call(method, windowParams(method, params))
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
/**
 * Files reach the daemon only by paths the person picked in a system dialog
 * or dropped on the window: the preload resolves a dropped file to its path,
 * which a window cannot name. A name already in the folder is asked about
 * first: a new version of that file (or the files into that folder), or both
 * kept. The window then hears the names, and the paths of the folders among
 * them, before the import starts, for its progress; the daemon's
 * `files/progress` events follow. The answer names them again, since a
 * folder's files carry their own names.
 */
handle('dmsg:files-add', 'main', async (event, folder: string, dropped: string[] | null, directory: boolean, attach: boolean) => {
  const session = fileSession
  let paths = Array.isArray(dropped) ? dropped.filter((p): p is string => typeof p === 'string' && !!p) : []
  if (!paths.length) {
    const picked = await dialog.showOpenDialog(activeWindow(main), {
      title: directory === true ? text.pickFolder : text.pickFiles,
      properties: directory === true ? ['openDirectory'] : ['openFile', 'multiSelections']
    })
    if (picked.canceled || !picked.filePaths.length || session !== fileSession) return null
    paths = picked.filePaths
  }
  const target = String(folder || 'root')
  const folders: string[] = []
  for (const path of paths) if ((await stat(path).catch(() => null))?.isDirectory()) folders.push(path)
  if (session !== fileSession) return null
  const listing = (await daemon.call('files/list', { folder: target })) as { files: { name: string }[]; folders: { name: string }[] }
  if (session !== fileSession) return null
  const taken = paths.filter((p) => (folders.includes(p) ? listing.folders : listing.files).some((f) => f.name === basename(p)))
  // Files attached to a message never ask: both are kept, under the channel attachments folder.
  let keepBoth = attach === true
  if (taken.length && !keepBoth) {
    const { response } = await dialog.showMessageBox(activeWindow(main), {
      type: 'question',
      message: text.nameTaken(taken.length, basename(taken[0])),
      detail: text.nameTakenDetail,
      buttons: [text.asNewVersion, text.keepBoth, text.cancel],
      defaultId: 0,
      cancelId: 2
    })
    if (response === 2 || session !== fileSession) return null
    keepBoth = response === 1
  }
  const names = paths.map((p) => basename(p))
  if (event.sender.isDestroyed()) return null
  event.sender.send('dmsg:event', { type: 'files/adding', data: { names, folders } })
  return { names, files: await daemon.call('files/import', { paths, folder: target, keep_both: keepBoth }) }
})
/**
 * The image on the clipboard (a screenshot has no path), read by the main
 * process itself, so a page cannot pass off bytes it made as something pasted.
 * It enters the library through a temporary file, removed once imported.
 */
handle('dmsg:files-paste-image', 'main', async (_event, folder: string) => {
  const session = fileSession
  const item = (await clipboard.read()).find((entry) => entry.types.includes('image/png'))
  if (!item) throw new DaemonError('NOT_FOUND', 'No image on the clipboard')
  const blob = (await item.getType('image/png')) as Blob
  if (blob.size > MAX_PASTE_IMAGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'Pasted image too large')
  const bytes = Buffer.from(await blob.arrayBuffer())
  if (bytes.length > MAX_PASTE_IMAGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'Pasted image too large')
  if (session !== fileSession) return null
  const dir = await mkdtemp(join(tmpdir(), 'dmsg-paste-'))
  try {
    const stamp = new Date().toISOString().replace(/\.\d+Z$/, '').replace(/[-:]/g, '').replace('T', '-')
    const path = join(dir, `Pasted-${stamp}.png`)
    await writeFile(path, bytes, { mode: 0o600 })
    if (session !== fileSession) return null
    return { names: [basename(path)], files: await daemon.call('files/import', { paths: [path], folder: String(folder || 'root'), keep_both: true }) }
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})
/** Decrypted copies handed to the system: each goes after a while, and all of them when the session changes or the app quits. */
const systemCopies = new Set<string>()
function dropSystemCopies() {
  for (const dir of systemCopies) {
    try { rmSync(dir, { recursive: true, force: true }) } catch { /* Best-effort cleanup if the OS still holds a handle. */ }
  }
  systemCopies.clear()
}
async function systemCopy(id: string, name: string, session = fileSession): Promise<string | null> {
  if (session !== fileSession) return null
  const dir = await mkdtemp(join(tmpdir(), 'dmsg-copy-'))
  if (session !== fileSession) {
    await rm(dir, { recursive: true, force: true }).catch(() => {})
    return null
  }
  systemCopies.add(dir)
  const forget = () => {
    systemCopies.delete(dir)
    return rm(dir, { recursive: true, force: true })
  }
  try {
    const path = join(dir, safeFileName(name, 'file'))
    if (!pathInside(dir, path)) throw new DaemonError('INVALID_INPUT', 'Invalid file name')
    await daemon.call('files/export', { id, version: null, path })
    if (session !== fileSession) {
      await forget().catch(() => {})
      return null
    }
    setTimeout(() => void forget().catch(() => {}), 10 * 60_000).unref()
    return path
  } catch (error) {
    await forget().catch(() => {})
    throw error
  }
}
app.on('will-quit', dropSystemCopies)
/** The file's icon dragged out of the window: the system moves a copy to where it is dropped. */
handle('dmsg:files-drag', 'main', async (event, id: string, name: string) => {
  const session = fileSession
  const path = await systemCopy(String(id), String(name), session)
  if (!path || session !== fileSession) return
  const icon = await app.getFileIcon(path)
  if (session !== fileSession || event.sender.isDestroyed()) return
  event.sender.startDrag({ file: path, icon })
})
/** `name` in `dir`, or `name (2)` and so on when taken. */
async function freePath(dir: string, name: string): Promise<string> {
  const clean = safeFileName(name, 'file')
  const dot = clean.lastIndexOf('.')
  const [stem, extension] = dot > 0 ? [clean.slice(0, dot), clean.slice(dot)] : [clean, '']
  for (let n = 1; ; n++) {
    const path = join(dir, n === 1 ? clean : `${stem} (${n})${extension}`)
    if (!pathInside(dir, path)) throw new DaemonError('INVALID_INPUT', 'Invalid file name')
    if (!(await stat(path).catch(() => null))) return path
  }
}
/** Several library files at once, into a folder the person picks; null when cancelled. */
handle('dmsg:files-export-many', 'main', async (_event, items: { id: string; name: string }[]) => {
  const session = fileSession
  const list = Array.isArray(items) ? items : []
  const picked = await dialog.showOpenDialog(activeWindow(main), { title: text.pickExportFolder, properties: ['openDirectory', 'createDirectory'] })
  const dir = picked.canceled ? null : picked.filePaths[0]
  if (!dir || session !== fileSession) return null
  let exported = 0
  for (const item of list) {
    if (session !== fileSession) break
    const path = await freePath(dir, item.name)
    if (session !== fileSession) break
    await daemon.call('files/export', { id: String(item.id), version: null, path })
    exported++
  }
  return exported ? { dir, count: exported } : null
})
/**
 * The file library's settings and the idle time, kept in the home's
 * `preferences.json`, which the daemon reads and never takes from a request. Allowing the disk mount
 * asks in a system dialog first, which no window can answer.
 */
const savePreferences = preferencesWriter(home, async () => {
  const { response } = await dialog.showMessageBox(activeWindow(main), {
    type: 'warning', message: text.mountAllow, detail: text.mountAllowDetail,
    buttons: [text.allow, text.cancel], defaultId: 1, cancelId: 1
  })
  return response === 0
}, () => daemon.call('files/preferences_reload'))
handle('dmsg:files-preferences', 'main', (_event, changes) => savePreferences(changes))
handle('dmsg:files-export', 'main', async (_event, id: string, version: string | null, name: string) => {
  const session = fileSession
  const path = await pickSave({ defaultPath: safeFileName(name, 'file') })
  if (!path || session !== fileSession) return null
  return daemon.call('files/export', { id: String(id), version: version ? String(version) : null, path })
})
/** A temporary copy for the file's program; the daemon removes it later and asks before a change is lost. */
handle('dmsg:files-open', 'main', async (_event, id: string, version: string | null) => {
  const opened = (await daemon.call('files/open', { id: String(id), version: version ? String(version) : null })) as { path: string }
  const failure = await shell.openPath(opened.path)
  if (failure) throw new DaemonError('UNAVAILABLE', failure)
  return opened
})
handle('dmsg:open-legacy', 'main', async (_event, link: string) => {
  if (!legacyAllowed(String(link))) throw new DaemonError('INVALID_INPUT', 'Not an old-site migration link')
  await shell.openExternal(String(link))
})
handle('dmsg:legacy-import', 'main', async (_event, nonce: string, fingerprint: string, principal: string) => {
  const session = fileSession
  const path = await pickFile({
    filters: [
      { name: text.migrationFile, extensions: ['dmsg-migration'] },
      { name: text.allFiles, extensions: ['*'] }
    ]
  })
  if (!path || session !== fileSession) return null
  return daemon.call('legacy/import', { path, nonce: String(nonce), fingerprint: String(fingerprint), principal: String(principal) })
})
handle('dmsg:legacy-frozen', 'main', async (_event, id: string) => {
  const session = fileSession
  const path = await pickFile({
    filters: [
      { name: text.frozenFile, extensions: ['cbor'] },
      { name: text.allFiles, extensions: ['*'] }
    ]
  })
  if (!path || session !== fileSession) return null
  return daemon.call('legacy/frozen', { id: String(id), path })
})
handle('dmsg:legacy-file', 'main', async (_event, id: string, source: string, name: string) => {
  const session = fileSession
  const path = await pickSave({ defaultPath: safeFileName(name, 'file') })
  if (!path || session !== fileSession) return null
  return daemon.call('legacy/file', { id: String(id), source: String(source), path })
})
/**
 * A copied secret: the text, and when it leaves the clipboard unless
 * something replaced it. Locking dMsg or quitting the app clears it at once.
 */
let copied: { text: string; timer: ReturnType<typeof setTimeout> } | null = null

/** Clear the clipboard if it still holds the secret dMsg copied. */
async function forgetCopied() {
  const last = copied
  copied = null
  if (!last) return
  clearTimeout(last.timer)
  if ((await clipboard.readText().catch(() => '')) === last.text) clipboard.clear()
}

/**
 * Formats that keep a copied secret out of clipboard histories and the
 * universal clipboard: macOS's `org.nspasteboard` markers, Windows'
 * history and cloud exclusions, and KDE's password-manager hint.
 */
function concealing(): Record<string, string> {
  const raw = (format: string) => `electron application/osclipboard;format="${format}"`
  if (process.platform === 'darwin') return { [raw('org.nspasteboard.ConcealedType')]: '', [raw('org.nspasteboard.TransientType')]: '' }
  if (process.platform === 'win32')
    return { [raw('ExcludeClipboardContentFromMonitorProcessing')]: '', [raw('CanIncludeInClipboardHistory')]: '\0\0\0\0', [raw('CanUploadToCloudClipboard')]: '\0\0\0\0' }
  return { [raw('x-kde-passwordManagerHint')]: 'secret' }
}

/**
 * A hidden field goes from the daemon to the clipboard (a one-time
 * password as its current code); the window that asked never holds it.
 * `field` defaults to the item's main secret, `revision` to the current
 * version.
 */
handle('dmsg:copy-secret', 'main', async (_event, id: string, field: string | null, revision: string | null) => {
  const params = { id: String(id), field: field ? String(field) : undefined, revision: revision ? String(revision) : undefined }
  const shown = (await daemon.call('vault/reveal', params)) as { type: string; value: string; field: string }
  let secret = shown.value
  let expiresAt = Infinity
  if (shown.type === 'otp') {
    const read = async () => {
      const requestedAt = Date.now()
      const otp = (await daemon.call('vault/otp', { id: params.id, field: shown.field })) as { code: string; remaining_ms: number }
      // Count RPC latency too: a copied code must never outlive its validity.
      return { code: otp.code, expiresAt: requestedAt + otp.remaining_ms }
    }
    let otp = await read()
    // A code that expired on the way has a successor, so the click still copies a valid one.
    if (otp.expiresAt <= Date.now()) otp = await read()
    secret = otp.code
    expiresAt = otp.expiresAt
  }
  return copyConcealed(secret, expiresAt)
})

handle('dmsg:copy-share-link', 'main', (_event, url: string) => copyConcealed(url))

async function copyConcealed(secret: string, expiresAt = Infinity) {
  if (!secret) throw new DaemonError('NOT_FOUND', 'No value to copy')
  await forgetCopied()
  if (expiresAt <= Date.now()) throw new DaemonError('UNAVAILABLE', 'Code expired; copy the current code')
  try {
    await clipboard.write([new ClipboardItem({ 'text/plain': secret, ...concealing() })])
  } catch {
    // A platform that refuses a marker still gets the text.
    await clipboard.writeText(secret)
  }
  const clearAfter = Math.max(0, Math.min(CLEAR_MS, expiresAt - Date.now()))
  copied = { text: secret, timer: setTimeout(() => void forgetCopied(), clearAfter) }
  if (!clearAfter) {
    await forgetCopied()
    throw new DaemonError('UNAVAILABLE', 'Code expired; copy the current code')
  }
  return { clear_after_ms: clearAfter }
}
/** The export last previewed, by the path the person picked; the window never names a path. */
const importing = new PreparedOperation<{ path: string; digest: string }>()
const preparedSecretMount = new PreparedOperation<any>()
let importSession = 0
let backupSession: { id: string; path?: string } | null = null
let backupEpoch = 0
function closeBackup() {
  backupEpoch++
  const old = backupSession
  backupSession = null
  if (old) void daemon.call('vault/backup_cancel', { id: old.id }).catch(() => {})
}
handle('dmsg:vault-backup', 'main', async (_event, action: string, input: Record<string, unknown>) => {
  if (action === 'password') return daemon.call('vault/backup_password', {})
  if (action === 'begin') {
    closeBackup()
    const epoch = backupEpoch
    const id = String(await daemon.call('vault/backup_begin', { import: input.import === true }))
    if (epoch !== backupEpoch) {
      await daemon.call('vault/backup_cancel', { id }).catch(() => {})
      return null
    }
    backupSession = { id }
    return id
  }
  const id = String(input.id)
  if (action === 'status') return daemon.call('vault/backup_status', { id })
  const session = backupSession
  if (!session || session.id !== id) throw new DaemonError('EXPIRED', 'Backup session expired')
  const filters = [{ name: 'dMsg', extensions: ['dmsgvault'] }]
  switch (action) {
    case 'cancel': closeBackup(); return null
    case 'inventory': return daemon.call('vault/backup_inventory', { id })
    case 'request': return daemon.call('vault/backup_request', { id, items: input.items, attachments: input.attachments, password: input.password, confirmation: input.confirmation })
    case 'export': return daemon.call('vault/backup_export', { id, approval: input.approval })
    case 'pick': {
      delete session.path
      const path = await pickFile({ filters: [...filters, { name: text.allFiles, extensions: ['*'] }] })
      if (!path || session !== backupSession) return null
      session.path = path
      return basename(path)
    }
    case 'inspect':
      if (!session.path) throw new DaemonError('INVALID_INPUT', 'Choose a file')
      return daemon.call('vault/backup_inspect', { id, path: session.path, password: input.password })
    case 'commit': return daemon.call('vault/backup_commit', { id, digest: input.digest, items: input.items, folder: input.folder })
    case 'save': {
      const path = await pickSave({ filters, defaultPath: `dmsg-vault-${new Date().toLocaleDateString('sv-SE')}.dmsgvault` })
      if (!path || session !== backupSession) return null
      const result = await daemon.call('vault/backup_save', { id, path })
      return { ...result as object, name: basename(path) }
    }
    default: throw new DaemonError('INVALID_INPUT', 'Backup action')
  }
})
function cancelImport() {
  importSession += 1
  importing.cancel()
  preparedSecretMount.cancel()
}
handle('dmsg:secret-scan', 'main', async () => {
  const session = importSession
  const selected = await dialog.showOpenDialog(activeWindow(main), { title: text.pickScanDirectory, properties: ['openDirectory'] })
  if (selected.canceled || !selected.filePaths[0] || session !== importSession) return null
  return daemon.call('secrets/discovery/start', { path: selected.filePaths[0] })
})
handle('dmsg:secret-mount-prepare', 'main', async (_event, input: any, windowMs: number) => {
  const session = preparedSecretMount.begin()
  try {
    if (!input || typeof input.project_label !== 'string' || !Array.isArray(input.entries)) throw new DaemonError('INVALID_INPUT', 'Mapping')
    const selected = await dialog.showOpenDialog(activeWindow(main), { title: text.pickProject, properties: ['openDirectory'] })
    if (selected.canceled || !selected.filePaths[0] || !preparedSecretMount.preparing(session)) return null
    const project = selected.filePaths[0]
    const params = { input: { project_label: input.project_label, project_directory: project, mount_point: join(project, '.dmsg-secrets'), entries: input.entries, aliases: input.aliases ?? [] }, ...(process.platform === 'darwin' ? { window_ms: windowMs } : {}) }
    const prepared: any = await daemon.call('secrets/mounts/prepare', params)
    if (!preparedSecretMount.ready(session, { ...params, input: prepared.input, source: 'gui' })) return null
    return { ...prepared, session }
  } finally { preparedSecretMount.finish(session) }
})
handle('dmsg:secret-mount-save', 'main', async (_event, session: number) => {
  const params = preparedSecretMount.take(session)
  if (!params) throw new DaemonError('VERSION_CONFLICT', 'Mapping preview expired')
  try { return await daemon.call('secrets/mounts/save_request', params) }
  finally { preparedSecretMount.finish(session) }
})
/** A fixed System Settings pane; a window never names what to open. */
handle('dmsg:open-extension-settings', 'main', async () => {
  if (process.platform !== 'darwin') throw new DaemonError('UNSUPPORTED_PROTOCOL', 'macOS only')
  await shell.openExternal('x-apple.systempreferences:com.apple.LoginItems-Settings.extension')
})
handle('dmsg:vault-import-cancel', 'main', cancelImport)
handle('dmsg:vault-import-preview', 'main', async () => {
  cancelImport()
  const session = importing.begin()
  try {
    const path = await pickFile({
      title: text.pickExport,
      filters: [
        { name: text.exportFile, extensions: ['1pux', 'csv', 'json'] },
        { name: text.allFiles, extensions: ['*'] }
      ]
    })
    if (!path || !importing.preparing(session)) return null
    const preview = (await daemon.call('vault/import_preview', { path })) as { digest: string }
    if (!importing.ready(session, { path, digest: preview.digest })) return null
    return { ...preview, session }
  } finally { importing.finish(session) }
})
handle('dmsg:vault-import', 'main', async (_event, session: number, picks: number[], attachments: string[] = [], folder = 'root') => {
  if (!Array.isArray(picks) || picks.some((n) => !Number.isInteger(n) || n < 0) || !Array.isArray(attachments) || attachments.some((v) => typeof v !== 'string') || typeof folder !== 'string') throw new DaemonError('INVALID_INPUT', 'Import selection')
  // Consume before awaiting: two clicks must never submit the same batch twice.
  const source = importing.take(session)
  if (!source) throw new DaemonError('VERSION_CONFLICT', 'Preview expired')
  try { return await daemon.call('vault/import', { ...source, picks, attachments, folder }) }
  finally { importing.finish(session) }
})
/** Camera permission and picked images stay behind the main-process bridge. */
handle('dmsg:camera-access', 'main', () => process.platform === 'darwin' ? systemPreferences.askForMediaAccess('camera') : true)
handle('dmsg:device-qr-image', 'main', async (_event, source: string, invitation?: boolean) => {
  const session = fileSession
  const limit = MAX_BRIDGE_BYTES
  let bytes: Buffer
  if (source === 'clipboard') {
    const items = await clipboard.read()
    const item = items.find((item) => item.types.includes('image/png'))
    if (!item) throw new DaemonError('NOT_FOUND', 'No image on the clipboard')
    const blob = (await item.getType('image/png')) as Blob
    if (blob.size > limit) throw new DaemonError('QUOTA_EXCEEDED', 'QR image too large')
    bytes = Buffer.from(await blob.arrayBuffer())
  } else if (source === 'file') {
    const path = await pickFile({ title: text.pickQrImage, filters: [{ name: text.images, extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }] })
    if (!path || session !== fileSession) return null
    if ((await stat(path)).size > limit) throw new DaemonError('QUOTA_EXCEEDED', 'QR image too large')
    bytes = await readFile(path)
  } else throw new DaemonError('INVALID_INPUT', 'QR image source')
  if (bytes.length > limit) throw new DaemonError('QUOTA_EXCEEDED', 'QR image too large')
  if (session !== fileSession) return null
  return daemon.call('device/pair_scan', { image: bytes.toString('base64'), ...(invitation === true ? { invitation: true } : {}) })
})

/** The text of a QR code, from an image the person picks or the one on the clipboard. */
handle('dmsg:vault-otp-scan', 'main', async (_event, source: string) => {
  const session = fileSession
  if (source === 'clipboard') {
    const items = await clipboard.read()
    const item = items.find((i) => i.types.includes('image/png'))
    if (!item) throw new DaemonError('NOT_FOUND', 'No image on the clipboard')
    const blob = (await item.getType('image/png')) as Blob
    if (blob.size > MAX_BRIDGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'QR image too large')
    const bytes = Buffer.from(await blob.arrayBuffer())
    if (bytes.length > MAX_BRIDGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'QR image too large')
    if (session !== fileSession) return null
    return daemon.call('vault/otp_scan', { image: bytes.toString('base64') })
  }
  const path = await pickFile({ title: text.pickQrImage, filters: [{ name: text.images, extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }] })
  if (!path || session !== fileSession) return null
  return daemon.call('vault/otp_scan', { path })
})
/** An item's web address, in the system browser: only uncredentialed http and https destinations. */
handle('dmsg:open-url', 'main', async (_event, url: string) => {
  const destination = webDestination(String(url))
  if (!destination) throw new DaemonError('INVALID_INPUT', 'Not a web address')
  await shell.openExternal(destination.url)
})
handle('dmsg:channel-download', 'main', async (_event, id: string, seq: number, name: string) => {
  const session = fileSession
  const path = await pickSave({ defaultPath: safeFileName(name, 'file') })
  if (!path || session !== fileSession) return null
  return daemon.call('channel/download', { id: String(id), seq: Number(seq), path })
})
/** The public avatar: an image the person picks. */
handle('dmsg:avatar', 'main', async () => {
  const session = fileSession
  const path = await pickFile({ title: text.pickAvatar, filters: [{ name: text.imageFile, extensions: ['png', 'jpg', 'jpeg', 'webp'] }] })
  if (!path || session !== fileSession) return null
  return daemon.call('profile/avatar', { path })
})
/** Who pays: the key of a PEM file the person picks, or with `login` the login again; null when cancelled. */
handle('dmsg:payer-pem', 'main', async (_event, login: boolean) => {
  if (login === true) return daemon.call('payer/use', {})
  const session = fileSession
  const path = await pickFile({ title: text.pickPayerPem, filters: [{ name: text.pemFile, extensions: ['pem'] }] })
  if (!path || session !== fileSession) return null
  return daemon.call('payer/use', { pem: path })
})
/** An application action its product prepared, as the canonical CBOR in a file the person picks. */
handle('dmsg:attest-action', 'main', async () => {
  const session = fileSession
  const path = await pickFile({ title: text.pickAction })
  if (!path || session !== fileSession) return null
  if ((await stat(path)).size > MAX_BRIDGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'Action file exceeds 8 MiB')
  const bytes = await readFile(path)
  if (bytes.length > MAX_BRIDGE_BYTES || session !== fileSession) return null
  return daemon.call('attest/action', { action: bytes.toString('base64url'), source: 'gui' })
})
/** A digest or file statement over a local file the person picks; only this path names a local file for one. */
handle('dmsg:attest-file', 'main', async (_event, statement: unknown) => {
  const session = fileSession
  const fields = statement && typeof statement === 'object' && !Array.isArray(statement) ? { ...(statement as Record<string, unknown>) } : {}
  if (fields.profile !== 'digest' && fields.profile !== 'file_statement') throw new DaemonError('INVALID_INPUT', 'Not a file statement')
  delete fields.sha256
  const path = await pickFile({ title: text.pickSignFile })
  if (!path || session !== fileSession) return null
  return daemon.call('attest/request', { statement: fields, file: path, source: 'gui' })
})
/** Compare a file the person picks with the digest of the request the approval window shows; null when cancelled. */
handle('dmsg:check-file', 'approval', async (_event, id: string) => {
  const session = fileSession
  const picked = await dialog.showOpenDialog(activeWindow(approval), { properties: ['openFile'], title: text.pickCompare })
  if (picked.canceled || !picked.filePaths[0] || session !== fileSession) return null
  return daemon.call('approval/check_file', { id: String(id), path: picked.filePaths[0] })
})
/** The views the approval window sends the person to: a login, the signatures, the account's security, the plan. */
handle('dmsg:show-main', 'approval', (_event, route: string) => {
  if (!APPROVAL_MAIN_ROUTES.has(String(route))) throw new DaemonError('INVALID_INPUT', 'Not a view')
  showMain(String(route))
})

/** A bundle's JSON from a file. */
async function readBundle(path: string): Promise<unknown> {
  if ((await stat(path)).size > MAX_BRIDGE_BYTES) throw new DaemonError('QUOTA_EXCEEDED', 'Attestation bundle exceeds 8 MiB')
  try {
    return JSON.parse(await readFile(path, 'utf8'))
  } catch {
    throw new DaemonError('INVALID_INPUT', 'Not an attestation bundle')
  }
}

/** Verify a bundle the person picks, with the original file of a digest or file statement when asked. */
handle('dmsg:verify-bundle', 'main', async (_event, withFile: boolean) => {
  const session = fileSession
  const path = await pickFile({
    title: text.pickBundle,
    filters: [
      { name: text.bundleFile, extensions: ['json'] },
      { name: text.allFiles, extensions: ['*'] }
    ]
  })
  if (!path || session !== fileSession) return null
  const bundle = await readBundle(path)
  if (session !== fileSession) return null
  const file = withFile === true ? await pickFile({ title: text.pickOriginal }) : undefined
  if (file === null || session !== fileSession) return null
  return daemon.call('attest/verify', { bundle, file })
})
/** Verify a bundle the person dropped on the window, with the original file dropped with it; the preload resolves both. */
handle('dmsg:verify-dropped', 'main', async (_event, bundlePath: string, filePath: string | null) => {
  const session = fileSession
  const bundle = await readBundle(String(bundlePath))
  if (session !== fileSession) return null
  const result = await daemon.call('attest/verify', { bundle, file: typeof filePath === 'string' ? filePath : undefined })
  return session === fileSession ? result : null
})
/** Verify one of the account's own attestations as a recipient would its bundle. */
handle('dmsg:verify-entry', 'main', async (_event, execution: string) => {
  const bundle = await daemon.call('attest/export', { execution: String(execution) })
  return daemon.call('attest/verify', { bundle })
})
/** Save a verification report where the person picks; null when cancelled. */
handle('dmsg:save-report', 'main', async (_event, report: unknown) => {
  const session = fileSession
  if ((report as { format?: string })?.format === 'dmsg-wallet-history/1') {
    const csv = walletHistoryCsv(report)
    const path = await pickSave({ defaultPath: 'dmsg-wallet-history.csv', filters: [{ name: 'CSV', extensions: ['csv'] }] })
    if (!path || session !== fileSession) return null
    await writeFile(path, csv, { mode: 0o600 })
    return { path }
  }
  const path = await pickSave({ defaultPath: 'dmsg-verification.json', filters: [{ name: text.reportFile, extensions: ['json'] }] })
  if (!path || session !== fileSession) return null
  await writeFile(path, JSON.stringify(report, null, 2), { mode: 0o600 })
  return { path }
})
handle('dmsg:export-bundle', 'main', async (_event, execution: string) => {
  const session = fileSession
  const bundle = await daemon.call('attest/export', { execution: String(execution) })
  if (session !== fileSession) return null
  const path = await pickSave({
    defaultPath: `dmsg-attestation-${safeFileName(String(execution).slice(0, 12), 'bundle')}.json`,
    filters: [{ name: text.bundleFile, extensions: ['json'] }]
  })
  if (!path || session !== fileSession) return null
  await writeFile(path, JSON.stringify(bundle, null, 2), { mode: 0o600 })
  return { path }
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
  if (event.type === 'session/changed') { fileSession++; closeBackup() }
  if (event.type === 'session/changed' || event.type === 'resync') cancelImport()
  if (event.type === 'session/changed') { cancelAllPreviews(); dropSystemCopies(); void updates.sessionChanged() }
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
    fileSession++
    cancelAllPreviews()
    closeBackup()
    cancelImport()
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
  if (copied) {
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
  // Opened at login, the app starts in the tray.
  if (!process.argv.includes('--hidden') && !app.getLoginItemSettings().wasOpenedAtLogin) showMain(noticeActivation ? '/reminders' : undefined)
  await daemon.connect()
  const link = pendingLink ?? process.argv.find((a) => a.startsWith('dmsg://'))
  if (link) void openLink(link)
})
