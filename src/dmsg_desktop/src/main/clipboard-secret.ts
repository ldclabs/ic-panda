import { clipboard, ClipboardItem } from 'electron'
import { DaemonError } from './error'

/** A copied secret leaves the clipboard after 30s unless replaced; locking or quitting clears it sooner. */
const CLEAR_MS = 30_000

let copied: { text: string; timer: ReturnType<typeof setTimeout> } | null = null

export const hasCopiedSecret = () => copied !== null

/** Clear the clipboard if it still holds the secret dMsg copied. */
export async function forgetCopied() {
  const last = copied
  copied = null
  if (!last) return
  clearTimeout(last.timer)
  if ((await clipboard.readText().catch(() => '')) === last.text) clipboard.clear()
}

/**
 * Formats that keep a copied secret out of clipboard histories and the
 * universal clipboard: macOS `org.nspasteboard` markers, Windows history/cloud
 * exclusions, and KDE's password-manager hint.
 */
function concealing(): Record<string, string> {
  const raw = (format: string) => `electron application/osclipboard;format="${format}"`
  if (process.platform === 'darwin') {
    return { [raw('org.nspasteboard.ConcealedType')]: '', [raw('org.nspasteboard.TransientType')]: '' }
  }
  if (process.platform === 'win32') {
    return {
      [raw('ExcludeClipboardContentFromMonitorProcessing')]: '',
      [raw('CanIncludeInClipboardHistory')]: '\0\0\0\0',
      [raw('CanUploadToCloudClipboard')]: '\0\0\0\0'
    }
  }
  return { [raw('x-kde-passwordManagerHint')]: 'secret' }
}

export async function copyConcealed(secret: string, expiresAt = Infinity) {
  if (!secret) throw new DaemonError('NOT_FOUND', 'No value to copy')
  await forgetCopied()
  if (expiresAt <= Date.now()) throw new DaemonError('UNAVAILABLE', 'Code expired; copy the current code')
  try {
    await clipboard.write([new ClipboardItem({ 'text/plain': secret, ...concealing() })])
  } catch {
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
