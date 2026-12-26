import { clipboard, dialog, shell, systemPreferences, type BrowserWindow, type IpcMainInvokeEvent } from 'electron'
import { createHash } from 'node:crypto'
import { mkdtemp, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join, resolve } from 'node:path'
import { webDestination } from '../shared/links'
import { walletHistoryCsv } from '../shared/wallet-report'
import { copyConcealed } from './clipboard-secret'
import type { Daemon } from './daemon'
import { DaemonError } from './error'
import { readRegularFile, readRegularText } from './local-file'
import { legacyAllowed, safeFileName } from './policy'
import { preferencesWriter } from './preferences'
import { PreparedOperation } from './prepared-operation'
import type { Text } from './text'

const MAX_BRIDGE_BYTES = 8 * 1024 * 1024
const MAX_PASTE_IMAGE_BYTES = 50 * 1024 * 1024

export type BridgeRole = 'main' | 'approval' | 'any'
export type HandleRegister = (channel: string, role: BridgeRole, work: (event: IpcMainInvokeEvent, ...args: any[]) => unknown) => void

export interface FileBridgeContext {
  home: string
  daemon: Daemon
  handle: HandleRegister
  getMainWindow: () => BrowserWindow | null
  getApprovalWindow: () => BrowserWindow | null
  getText: () => Text
}

function activeWindow(window: BrowserWindow | null): BrowserWindow {
  if (!window || window.isDestroyed()) throw new DaemonError('UNAVAILABLE', 'Window closed')
  return window
}

function pathInside(dir: string, target: string): boolean {
  const base = resolve(dir)
  const resolved = resolve(target)
  return resolved !== base && dirname(resolved) === base
}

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

async function readClipboardPng(maxBytes: number, quotaMessage: string): Promise<Buffer> {
  const item = (await clipboard.read()).find((entry) => entry.types.includes('image/png'))
  if (!item) throw new DaemonError('NOT_FOUND', 'No image on the clipboard')
  const blob = (await item.getType('image/png')) as Blob
  if (blob.size > maxBytes) throw new DaemonError('QUOTA_EXCEEDED', quotaMessage)
  const bytes = Buffer.from(await blob.arrayBuffer())
  if (bytes.length > maxBytes) throw new DaemonError('QUOTA_EXCEEDED', quotaMessage)
  return bytes
}

async function readBundle(path: string): Promise<unknown> {
  const raw = await readRegularText(path, MAX_BRIDGE_BYTES, 'Attestation bundle exceeds 8 MiB')
  try {
    return JSON.parse(raw)
  } catch {
    throw new DaemonError('INVALID_INPUT', 'Not an attestation bundle')
  }
}

/** Register OS dialog, file, vault backup/import, QR, and attestation handlers fenced by session epoch. */
export function registerFileBridge(ctx: FileBridgeContext) {
  const { home, daemon, handle, getMainWindow, getApprovalWindow, getText } = ctx
  let fileSession = 0
  let importSession = 0
  let backupSession: { id: string; path?: string } | null = null
  let backupEpoch = 0
  const importing = new PreparedOperation<{ path: string; digest: string }>()
  const preparedSecretMount = new PreparedOperation<any>()

  const pickOpen = async (options: Electron.OpenDialogOptions = {}, target = getMainWindow()): Promise<string | null> => {
    const picked = await dialog.showOpenDialog(activeWindow(target), { properties: ['openFile'], ...options })
    return picked.canceled ? null : (picked.filePaths[0] ?? null)
  }

  const pickSave = async (options: Electron.SaveDialogOptions): Promise<string | null> => {
    const picked = await dialog.showSaveDialog(activeWindow(getMainWindow()), options)
    return picked.canceled ? null : picked.filePath || null
  }

  /** Session-fenced bridge helper: dialog helpers return null automatically if the workspace locked or switched. */
  function handleFenced(
    channel: string,
    role: BridgeRole,
    work: (
      fence: {
        alive: () => boolean
        open: (options?: Electron.OpenDialogOptions, target?: BrowserWindow | null) => Promise<string | null>
        openDir: (title: string, create?: boolean) => Promise<string | null>
        save: (options: Electron.SaveDialogOptions) => Promise<string | null>
      },
      event: IpcMainInvokeEvent,
      ...args: any[]
    ) => Promise<unknown>
  ) {
    handle(channel, role, async (event, ...args) => {
      const session = fileSession
      const alive = () => session === fileSession
      const fence = {
        alive,
        open: async (options: Electron.OpenDialogOptions = {}, target = getMainWindow()) => {
          const path = await pickOpen(options, target)
          return path && alive() ? path : null
        },
        openDir: async (title: string, create = false) => {
          const properties: Electron.OpenDialogOptions['properties'] = create ? ['openDirectory', 'createDirectory'] : ['openDirectory']
          const picked = await dialog.showOpenDialog(activeWindow(getMainWindow()), { title, properties })
          return !picked.canceled && picked.filePaths[0] && alive() ? picked.filePaths[0] : null
        },
        save: async (options: Electron.SaveDialogOptions) => {
          const path = await pickSave(options)
          return path && alive() ? path : null
        }
      }
      return work(fence, event, ...args)
    })
  }

  function closeBackup() {
    backupEpoch++
    const old = backupSession
    backupSession = null
    if (old) void daemon.call('vault/backup_cancel', { id: old.id }).catch(() => {})
  }

  function cancelImport() {
    importSession += 1
    importing.cancel()
    preparedSecretMount.cancel()
  }

  handleFenced('dmsg:email-save-attachment', 'main', async (fence, _event, id: string, index: number, digest: string) => {
    const detail = (await daemon.call('email/get', { email_id: id, allow_remote_images: false })) as {
      attachments: { filename: string; sha256: string; size: number; data_b64?: string }[]
    }
    const file = detail.attachments[index]
    if (!fence.alive()) return false
    if (!file || file.sha256 !== digest || typeof file.data_b64 !== 'string') throw new DaemonError('NOT_FOUND', 'Attachment unavailable')
    const bytes = Buffer.from(file.data_b64, 'base64url')
    if (bytes.length !== file.size || createHash('sha256').update(bytes).digest('hex') !== digest) {
      throw new DaemonError('INTEGRITY_FAILED', 'Attachment verification failed')
    }
    const path = await fence.save({ defaultPath: safeFileName(file.filename, 'attachment') })
    if (!path) return false
    await writeFile(path, bytes, { mode: 0o600 })
    return true
  })

  handleFenced('dmsg:contacts-export-vcard', 'main', async (fence) => {
    const path = await fence.save({ defaultPath: 'dmsg-contacts.vcf', filters: [{ name: 'vCard', extensions: ['vcf'] }] })
    if (!path) return null
    const { vcard } = (await daemon.call('contacts/export_vcard', {})) as { vcard: string }
    if (!fence.alive()) return null
    await writeFile(path, vcard, { mode: 0o600 })
    return vcard
  })

  handleFenced('dmsg:contacts-pick-vcard', 'main', async (fence) => {
    const path = await fence.open({ filters: [{ name: 'vCard', extensions: ['vcf', 'vcard'] }] })
    if (!path) return null
    const text = await readRegularText(path, MAX_BRIDGE_BYTES, 'vCard exceeds 8 MiB')
    return fence.alive() ? text : null
  })

  handleFenced('dmsg:files-add', 'main', async (fence, event, folder: string, dropped: string[] | null, directory: boolean, attach: boolean) => {
    const text = getText()
    let paths = Array.isArray(dropped) ? dropped.filter((p): p is string => typeof p === 'string' && !!p) : []
    if (!paths.length) {
      const picked = await dialog.showOpenDialog(activeWindow(getMainWindow()), {
        title: directory === true ? text.pickFolder : text.pickFiles,
        properties: directory === true ? ['openDirectory'] : ['openFile', 'multiSelections']
      })
      if (picked.canceled || !picked.filePaths.length || !fence.alive()) return null
      paths = picked.filePaths
    }
    const target = String(folder || 'root')
    const folders: string[] = []
    for (const path of paths) if ((await stat(path).catch(() => null))?.isDirectory()) folders.push(path)
    if (!fence.alive()) return null
    const listing = (await daemon.call('files/list', { folder: target })) as { files: { name: string }[]; folders: { name: string }[] }
    if (!fence.alive()) return null
    const taken = paths.filter((p) => (folders.includes(p) ? listing.folders : listing.files).some((f) => f.name === basename(p)))
    let keepBoth = attach === true
    if (taken.length && !keepBoth) {
      const { response } = await dialog.showMessageBox(activeWindow(getMainWindow()), {
        type: 'question',
        message: text.nameTaken(taken.length, basename(taken[0])),
        detail: text.nameTakenDetail,
        buttons: [text.asNewVersion, text.keepBoth, text.cancel],
        defaultId: 0,
        cancelId: 2
      })
      if (response === 2 || !fence.alive()) return null
      keepBoth = response === 1
    }
    const names = paths.map((p) => basename(p))
    if (event.sender.isDestroyed()) return null
    event.sender.send('dmsg:event', { type: 'files/adding', data: { names, folders } })
    return { names, files: await daemon.call('files/import', { paths, folder: target, keep_both: keepBoth }) }
  })

  handleFenced('dmsg:files-paste-image', 'main', async (fence, _event, folder: string) => {
    const bytes = await readClipboardPng(MAX_PASTE_IMAGE_BYTES, 'Pasted image too large')
    if (!fence.alive()) return null
    const dir = await mkdtemp(join(tmpdir(), 'dmsg-paste-'))
    try {
      const stamp = new Date().toISOString().replace(/\.\d+Z$/, '').replace(/[-:]/g, '').replace('T', '-')
      const path = join(dir, `Pasted-${stamp}.png`)
      await writeFile(path, bytes, { mode: 0o600 })
      if (!fence.alive()) return null
      return { names: [basename(path)], files: await daemon.call('files/import', { paths: [path], folder: String(folder || 'root'), keep_both: true }) }
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  })

  handleFenced('dmsg:files-export-many', 'main', async (fence, _event, items: { id: string; name: string }[]) => {
    const list = Array.isArray(items) ? items : []
    const dir = await fence.openDir(getText().pickExportFolder, true)
    if (!dir) return null
    let exported = 0
    for (const item of list) {
      if (!fence.alive()) break
      const path = await freePath(dir, item.name)
      if (!fence.alive()) break
      await daemon.call('files/export', { id: String(item.id), version: null, path })
      exported++
    }
    return exported ? { dir, count: exported } : null
  })

  const savePreferences = preferencesWriter(
    home,
    async () => {
      const text = getText()
      const { response } = await dialog.showMessageBox(activeWindow(getMainWindow()), {
        type: 'warning',
        message: text.mountAllow,
        detail: text.mountAllowDetail,
        buttons: [text.allow, text.cancel],
        defaultId: 1,
        cancelId: 1
      })
      return response === 0
    },
    () => daemon.call('files/preferences_reload')
  )
  handle('dmsg:files-preferences', 'main', (_event, changes) => savePreferences(changes))

  handleFenced('dmsg:files-export', 'main', async (fence, _event, id: string, version: string | null, name: string) => {
    const path = await fence.save({ defaultPath: safeFileName(name, 'file') })
    return path ? daemon.call('files/export', { id: String(id), version: version ? String(version) : null, path }) : null
  })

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

  handleFenced('dmsg:legacy-import', 'main', async (fence, _event, nonce: string, fingerprint: string, principal: string) => {
    const text = getText()
    const path = await fence.open({ filters: [{ name: text.migrationFile, extensions: ['dmsg-migration'] }, { name: text.allFiles, extensions: ['*'] }] })
    return path ? daemon.call('legacy/import', { path, nonce: String(nonce), fingerprint: String(fingerprint), principal: String(principal) }) : null
  })

  handleFenced('dmsg:legacy-frozen', 'main', async (fence, _event, id: string) => {
    const text = getText()
    const path = await fence.open({ filters: [{ name: text.frozenFile, extensions: ['cbor'] }, { name: text.allFiles, extensions: ['*'] }] })
    return path ? daemon.call('legacy/frozen', { id: String(id), path }) : null
  })

  handleFenced('dmsg:legacy-file', 'main', async (fence, _event, id: string, source: string, name: string) => {
    const path = await fence.save({ defaultPath: safeFileName(name, 'file') })
    return path ? daemon.call('legacy/file', { id: String(id), source: String(source), path }) : null
  })

  handle('dmsg:copy-secret', 'main', async (_event, id: string, field: string | null, revision: string | null) => {
    const params = { id: String(id), field: field ? String(field) : undefined, revision: revision ? String(revision) : undefined }
    const shown = (await daemon.call('vault/reveal', params)) as { type: string; value: string; field: string }
    let secret = shown.value
    let expiresAt = Infinity
    if (shown.type === 'otp') {
      const read = async () => {
        const requestedAt = Date.now()
        const otp = (await daemon.call('vault/otp', { id: params.id, field: shown.field })) as { code: string; remaining_ms: number }
        return { code: otp.code, expiresAt: requestedAt + otp.remaining_ms }
      }
      let otp = await read()
      if (otp.expiresAt <= Date.now()) otp = await read()
      secret = otp.code
      expiresAt = otp.expiresAt
    }
    return copyConcealed(secret, expiresAt)
  })

  handle('dmsg:copy-share-link', 'main', (_event, url: string) => copyConcealed(url))

  handle('dmsg:vault-backup', 'main', async (_event, action: string, input: Record<string, unknown>) => {
    const text = getText()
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
        const path = await pickOpen({ filters: [...filters, { name: text.allFiles, extensions: ['*'] }] })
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
        return { ...(result as object), name: basename(path) }
      }
      default: throw new DaemonError('INVALID_INPUT', 'Backup action')
    }
  })

  handle('dmsg:secret-scan', 'main', async () => {
    const session = importSession
    const selected = await dialog.showOpenDialog(activeWindow(getMainWindow()), { title: getText().pickScanDirectory, properties: ['openDirectory'] })
    if (selected.canceled || !selected.filePaths[0] || session !== importSession) return null
    return daemon.call('secrets/discovery/start', { path: selected.filePaths[0] })
  })

  handle('dmsg:secret-mount-prepare', 'main', async (_event, input: any, windowMs: number) => {
    const session = preparedSecretMount.begin()
    try {
      if (!input || typeof input.project_label !== 'string' || !Array.isArray(input.entries)) throw new DaemonError('INVALID_INPUT', 'Mapping')
      const selected = await dialog.showOpenDialog(activeWindow(getMainWindow()), { title: getText().pickProject, properties: ['openDirectory'] })
      if (selected.canceled || !selected.filePaths[0] || !preparedSecretMount.preparing(session)) return null
      const project = selected.filePaths[0]
      const params = {
        input: { project_label: input.project_label, project_directory: project, mount_point: join(project, '.dmsg-secrets'), entries: input.entries, aliases: input.aliases ?? [] },
        ...(process.platform === 'darwin' ? { window_ms: windowMs } : {})
      }
      const prepared: any = await daemon.call('secrets/mounts/prepare', params)
      if (!preparedSecretMount.ready(session, { ...params, input: prepared.input, source: 'gui' })) return null
      return { ...prepared, session }
    } finally {
      preparedSecretMount.finish(session)
    }
  })

  handle('dmsg:secret-mount-save', 'main', async (_event, session: number) => {
    const params = preparedSecretMount.take(session)
    if (!params) throw new DaemonError('VERSION_CONFLICT', 'Mapping preview expired')
    try {
      return await daemon.call('secrets/mounts/save_request', params)
    } finally {
      preparedSecretMount.finish(session)
    }
  })

  handle('dmsg:open-extension-settings', 'main', async () => {
    if (process.platform !== 'darwin') throw new DaemonError('UNSUPPORTED_PROTOCOL', 'macOS only')
    await shell.openExternal('x-apple.systempreferences:com.apple.LoginItems-Settings.extension')
  })

  handle('dmsg:vault-import-cancel', 'main', cancelImport)

  handle('dmsg:vault-import-preview', 'main', async () => {
    cancelImport()
    const text = getText()
    const session = importing.begin()
    try {
      const path = await pickOpen({
        title: text.pickExport,
        filters: [{ name: text.exportFile, extensions: ['1pux', 'csv', 'json'] }, { name: text.allFiles, extensions: ['*'] }]
      })
      if (!path || !importing.preparing(session)) return null
      const preview = (await daemon.call('vault/import_preview', { path })) as { digest: string }
      if (!importing.ready(session, { path, digest: preview.digest })) return null
      return { ...preview, session }
    } finally {
      importing.finish(session)
    }
  })

  handle('dmsg:vault-import', 'main', async (_event, session: number, picks: number[], attachments: string[] = [], folder = 'root') => {
    if (
      !Array.isArray(picks) ||
      picks.some((n) => !Number.isInteger(n) || n < 0) ||
      !Array.isArray(attachments) ||
      attachments.some((v) => typeof v !== 'string') ||
      typeof folder !== 'string'
    ) {
      throw new DaemonError('INVALID_INPUT', 'Import selection')
    }
    const source = importing.take(session)
    if (!source) throw new DaemonError('VERSION_CONFLICT', 'Preview expired')
    try {
      return await daemon.call('vault/import', { ...source, picks, attachments, folder })
    } finally {
      importing.finish(session)
    }
  })

  handle('dmsg:camera-access', 'main', () => (process.platform === 'darwin' ? systemPreferences.askForMediaAccess('camera') : true))

  handleFenced('dmsg:device-qr-image', 'main', async (fence, _event, source: string, invitation?: boolean) => {
    const text = getText()
    let bytes: Buffer
    if (source === 'clipboard') {
      bytes = await readClipboardPng(MAX_BRIDGE_BYTES, 'QR image too large')
    } else if (source === 'file') {
      const path = await fence.open({ title: text.pickQrImage, filters: [{ name: text.images, extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }] })
      if (!path) return null
      bytes = await readRegularFile(path, MAX_BRIDGE_BYTES, 'QR image too large')
    } else {
      throw new DaemonError('INVALID_INPUT', 'QR image source')
    }
    return fence.alive()
      ? daemon.call('device/pair_scan', { image: bytes.toString('base64'), ...(invitation === true ? { invitation: true } : {}) })
      : null
  })

  handleFenced('dmsg:vault-otp-scan', 'main', async (fence, _event, source: string) => {
    if (source === 'clipboard') {
      const bytes = await readClipboardPng(MAX_BRIDGE_BYTES, 'QR image too large')
      return fence.alive() ? daemon.call('vault/otp_scan', { image: bytes.toString('base64') }) : null
    }
    const text = getText()
    const path = await fence.open({ title: text.pickQrImage, filters: [{ name: text.images, extensions: ['png', 'jpg', 'jpeg', 'gif', 'webp'] }] })
    return path ? daemon.call('vault/otp_scan', { path }) : null
  })

  handle('dmsg:open-url', 'main', async (_event, url: string) => {
    const destination = webDestination(String(url))
    if (!destination) throw new DaemonError('INVALID_INPUT', 'Not a web address')
    await shell.openExternal(destination.url)
  })

  handleFenced('dmsg:channel-download', 'main', async (fence, _event, id: string, seq: number, name: string) => {
    const path = await fence.save({ defaultPath: safeFileName(name, 'file') })
    return path ? daemon.call('channel/download', { id: String(id), seq: Number(seq), path }) : null
  })

  handleFenced('dmsg:avatar', 'main', async (fence) => {
    const text = getText()
    const path = await fence.open({ title: text.pickAvatar, filters: [{ name: text.imageFile, extensions: ['png', 'jpg', 'jpeg', 'webp'] }] })
    return path ? daemon.call('profile/avatar', { path }) : null
  })

  handleFenced('dmsg:payer-pem', 'main', async (fence, _event, login: boolean) => {
    if (login === true) return daemon.call('payer/use', {})
    const text = getText()
    const path = await fence.open({ title: text.pickPayerPem, filters: [{ name: text.pemFile, extensions: ['pem'] }] })
    return path ? daemon.call('payer/use', { pem: path }) : null
  })

  handleFenced('dmsg:attest-action', 'main', async (fence) => {
    const path = await fence.open({ title: getText().pickAction })
    if (!path) return null
    const bytes = await readRegularFile(path, MAX_BRIDGE_BYTES, 'Action file exceeds 8 MiB')
    return fence.alive() ? daemon.call('attest/action', { action: bytes.toString('base64url'), source: 'gui' }) : null
  })

  handleFenced('dmsg:attest-file', 'main', async (fence, _event, statement: unknown) => {
    const fields = statement && typeof statement === 'object' && !Array.isArray(statement) ? { ...(statement as Record<string, unknown>) } : {}
    if (fields.profile !== 'digest' && fields.profile !== 'file_statement') throw new DaemonError('INVALID_INPUT', 'Not a file statement')
    delete fields.sha256
    const path = await fence.open({ title: getText().pickSignFile })
    return path ? daemon.call('attest/request', { statement: fields, file: path, source: 'gui' }) : null
  })

  handleFenced('dmsg:check-file', 'approval', async (fence, _event, id: string) => {
    const path = await fence.open({ title: getText().pickCompare }, getApprovalWindow())
    return path ? daemon.call('approval/check_file', { id: String(id), path }) : null
  })

  handleFenced('dmsg:verify-bundle', 'main', async (fence, _event, withFile: boolean) => {
    const text = getText()
    const path = await fence.open({ title: text.pickBundle, filters: [{ name: text.bundleFile, extensions: ['json'] }, { name: text.allFiles, extensions: ['*'] }] })
    if (!path) return null
    const bundle = await readBundle(path)
    if (!fence.alive()) return null
    const file = withFile === true ? await fence.open({ title: text.pickOriginal }) : undefined
    if (file === null || !fence.alive()) return null
    return daemon.call('attest/verify', { bundle, file })
  })

  handleFenced('dmsg:verify-dropped', 'main', async (fence, _event, bundlePath: string, filePath: string | null) => {
    const bundle = await readBundle(String(bundlePath))
    if (!fence.alive()) return null
    const result = await daemon.call('attest/verify', { bundle, file: typeof filePath === 'string' ? filePath : undefined })
    return fence.alive() ? result : null
  })

  handle('dmsg:verify-entry', 'main', async (_event, execution: string) => {
    const bundle = await daemon.call('attest/export', { execution: String(execution) })
    return daemon.call('attest/verify', { bundle })
  })

  handleFenced('dmsg:save-report', 'main', async (fence, _event, report: unknown) => {
    if ((report as { format?: string })?.format === 'dmsg-wallet-history/1') {
      const csv = walletHistoryCsv(report)
      const path = await fence.save({ defaultPath: 'dmsg-wallet-history.csv', filters: [{ name: 'CSV', extensions: ['csv'] }] })
      if (!path) return null
      await writeFile(path, csv, { mode: 0o600 })
      return { path }
    }
    const path = await fence.save({ defaultPath: 'dmsg-verification.json', filters: [{ name: getText().reportFile, extensions: ['json'] }] })
    if (!path) return null
    await writeFile(path, JSON.stringify(report, null, 2), { mode: 0o600 })
    return { path }
  })

  handleFenced('dmsg:export-bundle', 'main', async (fence, _event, execution: string) => {
    const bundle = await daemon.call('attest/export', { execution: String(execution) })
    if (!fence.alive()) return null
    const path = await fence.save({
      defaultPath: `dmsg-attestation-${safeFileName(String(execution).slice(0, 12), 'bundle')}.json`,
      filters: [{ name: getText().bundleFile, extensions: ['json'] }]
    })
    if (!path) return null
    await writeFile(path, JSON.stringify(bundle, null, 2), { mode: 0o600 })
    return { path }
  })

  return {
    invalidateSession(cancelImports = true) {
      fileSession++
      closeBackup()
      if (cancelImports) cancelImport()
    },
    cancelImport
  }
}
