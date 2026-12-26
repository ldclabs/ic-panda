import { failureLabel } from '../../failure'
import { hasLabel, t } from '../../i18n/index.svelte'
import { CallError, errorText } from '../../rpc'
import { deviceCapabilityName } from '../security'

export function w(key: string): string {
  if (key === 'WALLET_APPROVE_REQUIRED') {
    return t('wallet.WALLET_APPROVE_REQUIRED', { capability: deviceCapabilityName('WalletApprove', t) })
  }
  const label = `wallet.${key}`
  return hasLabel(label) ? t(label) : key
}

/** Wallet forms keep the daemon's actionable field/reason, without losing its error code. */
export function walletError(error: unknown): string {
  if (error instanceof CallError) {
    if (['FORBIDDEN', 'PERMISSION_DENIED'].includes(error.code)) return t('confirmForbidden')
    const message = errorText(error)
    if (failureLabel(error.code)) return message
    return error.message && error.message !== error.code && !message.includes(error.message) ? `${message} · ${error.message}` : message
  }
  return error instanceof Error ? error.message : String(error)
}
