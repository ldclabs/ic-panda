import { t } from '../i18n/index.svelte'
import { bridge, errorText } from '../rpc'
import { toast } from './toast.svelte'

/**
 * Copy text the window already shows, such as a user name or an invitation;
 * secrets go through the main process instead. `notice: null` leaves the
 * success to the control that copied, which shows its own check.
 */
export async function copyText(text: string, notice: (() => string) | null = () => t('copiedText')): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    if (notice) toast(notice)
    return true
  } catch {
    toast(() => t('copyFailed'))
    return false
  }
}

export async function copyShareLink(url: string) {
  try {
    await window.dmsg.copyShareLink(url)
    toast(() => t('copiedText'))
  } catch {
    toast(() => t('copyFailed'))
  }
}

/** Copy a vault secret or OTP code via the main-process concealed clipboard with countdown toast. */
export async function copyVaultSecret(
  id: string,
  field?: string | null,
  revision?: string | null,
  options?: { testid?: string; guard?: () => boolean; showError?: () => boolean }
): Promise<boolean> {
  try {
    const { clear_after_ms } = await bridge<{ clear_after_ms: number }>(() =>
      window.dmsg.copySecret(id, field ?? null, revision ?? null)
    )
    if (options?.guard && !options.guard()) return false
    toast((seconds) => t('copied', { seconds }), {
      ms: clear_after_ms,
      countdown: true,
      testid: options?.testid ?? 'secret-copied'
    })
    return true
  } catch (error) {
    if (!options?.showError || options.showError()) toast(() => errorText(error))
    return false
  }
}
