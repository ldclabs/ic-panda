import { contextBridge, ipcRenderer, webUtils } from 'electron'
import { isAppearance } from '../shared/appearance'
import type { DaemonEvent, DesktopBridge } from '../shared/contract'
import { defaultLocale, isLocale, type Locale } from '../shared/locales'

const unwrap = <T>(promise: Promise<T>) =>
  promise.catch((error: Error) => {
    // "CODE: message" from the main process, without Electron's prefix.
    throw new Error(String(error.message).replace(/^Error invoking remote method '[^']+': (Error: )?/, ''))
  })

const role = process.argv.includes('--dmsg-role=approval') ? 'approval' : 'main'
const locale = process.argv.find((a) => a.startsWith('--dmsg-locale='))?.slice('--dmsg-locale='.length)
const appearance = process.argv.find((a) => a.startsWith('--dmsg-appearance='))?.slice('--dmsg-appearance='.length)

const api: DesktopBridge = {
  shortcuts: () => unwrap(ipcRenderer.invoke('dmsg:shortcuts')),
  setShortcuts: (bindings) => unwrap(ipcRenderer.invoke('dmsg:set-shortcuts', bindings)),
  captureShortcut: (active) => unwrap(ipcRenderer.invoke('dmsg:shortcuts-capture', active)),
  setFilePreviewOpen: (open) => unwrap(ipcRenderer.invoke('dmsg:file-preview-open', open)),
  cameraAccess: () => unwrap(ipcRenderer.invoke('dmsg:camera-access')),
  deviceQrImage: (source, invitation) => unwrap(ipcRenderer.invoke('dmsg:device-qr-image', source, invitation)),
  notificationPermission: () => unwrap(ipcRenderer.invoke('dmsg:notification-permission')),
  notificationSettings: () => unwrap(ipcRenderer.invoke('dmsg:notification-settings')),
  notificationTest: () => unwrap(ipcRenderer.invoke('dmsg:notification-test')),
  notificationOpen: (account, id, version) => unwrap(ipcRenderer.invoke('dmsg:notification-open', account, id, version)),
  notificationActive: (value) => unwrap(ipcRenderer.invoke('dmsg:notification-active', value)),
  role,
  platform: process.platform,
  locale: isLocale(locale) ? locale : defaultLocale,
  setLocale: (next) => unwrap(ipcRenderer.invoke('dmsg:set-locale', next)),
  appearance: isAppearance(appearance) ? appearance : 'system',
  setAppearance: (next) => unwrap(ipcRenderer.invoke('dmsg:set-appearance', next)),
  call: (method, params) => unwrap(ipcRenderer.invoke('dmsg:call', method, params ?? null)),
  decide: (id, digest, approve, password) => unwrap(ipcRenderer.invoke('dmsg:decide', id, digest, approve, password)),
  grant: (invite, pairing) => unwrap(ipcRenderer.invoke('dmsg:grant', invite, pairing)),
  login: (origin, bind, options) => unwrap(ipcRenderer.invoke('dmsg:login', origin, bind === true, options)),
  openLogin: (url) => unwrap(ipcRenderer.invoke('dmsg:open-login', url)),
  stripeCheckout: (params) => unwrap(ipcRenderer.invoke('dmsg:stripe-checkout', params)),
  stripePortal: (flow) => unwrap(ipcRenderer.invoke('dmsg:stripe-portal', flow)),
  runtime: () => unwrap(ipcRenderer.invoke('dmsg:runtime')),
  filesAdd: (folder, dropped, directory, attach) => {
    if (dropped === undefined) return unwrap(ipcRenderer.invoke('dmsg:files-add', folder, null, directory === true, attach === true))
    // Only a file the person dropped or picked has a path; one a page made has none.
    const paths: string[] = []
    for (const file of dropped) {
      try {
        const path = webUtils.getPathForFile(file)
        if (path) paths.push(path)
      } catch {
        /* not a file */
      }
    }
    return paths.length === dropped.length && paths.length
      ? unwrap(ipcRenderer.invoke('dmsg:files-add', folder, paths, false, attach === true))
      : Promise.reject(new Error('INVALID_INPUT: Not files on this device'))
  },
  filesPaste: (folder, pasted) => {
    // A copied file has a path. Anything else, a screenshot for one, is read
    // from the system clipboard by the main process, never taken from the page.
    const path = (file: File) => {
      try {
        return webUtils.getPathForFile(file)
      } catch {
        return ''
      }
    }
    const paths = pasted.map(path)
    return paths.length > 0 && paths.every(Boolean)
      ? unwrap(ipcRenderer.invoke('dmsg:files-add', folder, paths, false, true))
      : unwrap(ipcRenderer.invoke('dmsg:files-paste-image', folder))
  },
  saveEmailAttachment: (id, index, digest) => unwrap(ipcRenderer.invoke('dmsg:email-save-attachment', id, index, digest)),
  exportVcard: () => unwrap(ipcRenderer.invoke('dmsg:contacts-export-vcard')),
  pickVcard: () => unwrap(ipcRenderer.invoke('dmsg:contacts-pick-vcard')),
  filesExport: (id, version, name) => unwrap(ipcRenderer.invoke('dmsg:files-export', id, version, name)),
  filesExportMany: (items) => unwrap(ipcRenderer.invoke('dmsg:files-export-many', items)),
  filesDrag: (id, name) => unwrap(ipcRenderer.invoke('dmsg:files-drag', id, name)),
  closeApproval: () => unwrap(ipcRenderer.invoke('dmsg:close-approval')),
  filesPreferences: (changes) => unwrap(ipcRenderer.invoke('dmsg:files-preferences', changes)),
  filesOpen: (id, version) => unwrap(ipcRenderer.invoke('dmsg:files-open', id, version)),
  avatar: () => unwrap(ipcRenderer.invoke('dmsg:avatar')),
  payerPem: (login) => unwrap(ipcRenderer.invoke('dmsg:payer-pem', login === true)),
  copySecret: (id, field, revision) => unwrap(ipcRenderer.invoke('dmsg:copy-secret', id, field ?? null, revision ?? null)),
  copyShareLink: (url) => unwrap(ipcRenderer.invoke('dmsg:copy-share-link', url)),
  secretScanDirectory: () => unwrap(ipcRenderer.invoke('dmsg:secret-scan')),
  secretMountPrepare: (input, windowMs) => unwrap(ipcRenderer.invoke('dmsg:secret-mount-prepare', input, windowMs)),
  secretMountSave: (session) => unwrap(ipcRenderer.invoke('dmsg:secret-mount-save', session)),
  openExtensionSettings: () => unwrap(ipcRenderer.invoke('dmsg:open-extension-settings')),
  vaultImportPreview: () => unwrap(ipcRenderer.invoke('dmsg:vault-import-preview')),
  vaultBackup: (action, params = {}) => unwrap(ipcRenderer.invoke('dmsg:vault-backup', action, params)),
  vaultImport: (session, picks, attachments = [], folder = 'root') => unwrap(ipcRenderer.invoke('dmsg:vault-import', session, picks, attachments, folder)),
  vaultImportCancel: () => unwrap(ipcRenderer.invoke('dmsg:vault-import-cancel')),
  vaultOtpScan: (source) => unwrap(ipcRenderer.invoke('dmsg:vault-otp-scan', source)),
  openUrl: (url) => unwrap(ipcRenderer.invoke('dmsg:open-url', url)),
  channelDownload: (id, seq, name) => unwrap(ipcRenderer.invoke('dmsg:channel-download', id, seq, name)),
  attestAction: () => unwrap(ipcRenderer.invoke('dmsg:attest-action')),
  attestFile: (statement) => unwrap(ipcRenderer.invoke('dmsg:attest-file', statement)),
  checkFile: (id) => unwrap(ipcRenderer.invoke('dmsg:check-file', id)),
  showMain: (route) => unwrap(ipcRenderer.invoke('dmsg:show-main', route)),
  verifyBundle: (withFile) => unwrap(ipcRenderer.invoke('dmsg:verify-bundle', withFile === true)),
  verifyDropped: (bundle, original) => {
    // Only files the person dropped have paths; one a page made has none.
    const path = (file?: File) => {
      try {
        return file ? webUtils.getPathForFile(file) || null : null
      } catch {
        return null
      }
    }
    const bundlePath = path(bundle)
    if (!bundlePath || (original && !path(original))) return Promise.reject(new Error('INVALID_INPUT: Not files on this device'))
    return unwrap(ipcRenderer.invoke('dmsg:verify-dropped', bundlePath, path(original)))
  },
  verifyEntry: (execution) => unwrap(ipcRenderer.invoke('dmsg:verify-entry', execution)),
  saveReport: (report) => unwrap(ipcRenderer.invoke('dmsg:save-report', report)),
  exportBundle: (execution) => unwrap(ipcRenderer.invoke('dmsg:export-bundle', execution)),
  openLegacy: (link) => unwrap(ipcRenderer.invoke('dmsg:open-legacy', link)),
  legacyImport: (nonce, fingerprint, principal) =>
    unwrap(ipcRenderer.invoke('dmsg:legacy-import', nonce, fingerprint, principal)),
  legacyFrozen: (id) => unwrap(ipcRenderer.invoke('dmsg:legacy-frozen', id)),
  legacyFile: (id, source, name) => unwrap(ipcRenderer.invoke('dmsg:legacy-file', id, source, name)),
  pair: (copyLink) => unwrap(ipcRenderer.invoke('dmsg:pair', copyLink)),
  openApproval: (id) => unwrap(ipcRenderer.invoke('dmsg:open-approval', id)),
  connection: () => unwrap(ipcRenderer.invoke('dmsg:connection')),
  reconnect: () => unwrap(ipcRenderer.invoke('dmsg:reconnect')),
  quit: () => unwrap(ipcRenderer.invoke('dmsg:quit')),
  restartLockedService: session => unwrap(ipcRenderer.invoke('dmsg:restart-locked-service', session)),
  desktopSettings: () => unwrap(ipcRenderer.invoke('dmsg:desktop-settings')),
  setDesktopSettings: (change) => unwrap(ipcRenderer.invoke('dmsg:set-desktop-settings', change)),
  openLink: (url) => unwrap(ipcRenderer.invoke('dmsg:open-link', url)),
  copyImage: (image) => unwrap(ipcRenderer.invoke('dmsg:copy-image', image)),
  previewFile: (source, requestId) => unwrap(ipcRenderer.invoke('dmsg:preview-file', source, requestId)),
  previewCancel: (requestId) => unwrap(ipcRenderer.invoke('dmsg:preview-cancel', requestId)),
  updates: () => unwrap(ipcRenderer.invoke('dmsg:updates')),
  setUpdateChannel: (channel) => unwrap(ipcRenderer.invoke('dmsg:set-update-channel', channel)),
  checkUpdates: () => unwrap(ipcRenderer.invoke('dmsg:check-updates')),
  applyUpdate: () => unwrap(ipcRenderer.invoke('dmsg:apply-update')),
  onEvent: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, data: DaemonEvent) => listener(data)
    ipcRenderer.on('dmsg:event', handler)
    return () => ipcRenderer.removeListener('dmsg:event', handler)
  },
  onNavigate: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, route: string) => listener(route)
    ipcRenderer.on('dmsg:navigate', handler)
    return () => ipcRenderer.removeListener('dmsg:navigate', handler)
  },
  onMailLink: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, fragment: string) => listener(fragment)
    ipcRenderer.on('dmsg:mail-link', handler)
    return () => ipcRenderer.removeListener('dmsg:mail-link', handler)
  },
  onLocale: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, next: Locale) => listener(next)
    ipcRenderer.on('dmsg:locale', handler)
    return () => ipcRenderer.removeListener('dmsg:locale', handler)
  },
  onFullScreen: (listener) => {
    const handler = (_event: Electron.IpcRendererEvent, fullScreen: boolean) => listener(fullScreen === true)
    ipcRenderer.on('dmsg:fullscreen', handler)
    // A reloaded window asks where it stands; the events tell each change.
    ipcRenderer.invoke('dmsg:fullscreen').then(listener, () => {})
    return () => ipcRenderer.removeListener('dmsg:fullscreen', handler)
  }
}
contextBridge.exposeInMainWorld('dmsg', api)
