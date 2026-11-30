import type { Glyph } from '../components/glyphs'
import { toast } from '../components/toast.svelte'
import { get, writable } from 'svelte/store'
import type { Label } from '../i18n/index.svelte'
import { call, code, errorText } from '../rpc'
import { closeLogin, login, startLogin } from './login.svelte'
import { feedback } from '../feedback.svelte'
import { showUnlockRecovery } from './UnlockRecovery.svelte'

/**
 * The session actions the sidebar, the locked pages and the command palette
 * share. Their outcome reaches the windows as daemon events; a failure shows
 * as a notice, and a login follows its own dialog.
 */
async function attempt(work: () => Promise<unknown>) {
  try {
    await work()
  } catch (error) {
    toast(() => errorText(error))
  }
}

/** Drop the login and every key now, as the idle lock would. */
export const lock = () => attempt(async () => { await feedback.flush(); await call('session/lock') })

/** Forget the saved login too; opening this account again takes a browser login. */
export const logout = () =>
  attempt(async () => {
    await feedback.flush()
    await call('session/logout')
    closeLogin()
  })

/** Whether this lock has asked for its fast unlock; a new lock asks again. */
let offered = false

/** Shared by automatic unlock, the locked view and the account menu. */
export const unlocking = writable(false)
/** Route a request to the one account menu, including when the rail is collapsed. */
export const accountMenuRequested = writable(false)
export const accountJoinRequested = writable(false)
export const deviceRequestQr = writable<{ state: 'no_account' | 'pairing_required'; principal?: string } | null>(null)
export const openAccounts = () => accountMenuRequested.set(true)
let opening: Promise<void> | null = null

function openOnce(work: () => Promise<unknown>): Promise<void> {
  if (opening) return opening
  unlocking.set(true)
  opening = Promise.resolve().then(work).then(() => {}).finally(() => {
    opening = null
    unlocking.set(false)
  })
  return opening
}

/**
 * Open the account again: fast unlock when it is on (the daemon asks for
 * Touch ID or the device password where the Secure Enclave keeps its key),
 * else a login in the system browser. Only fast unlock without hardware
 * presence has a thirty-day login deadline. A lost key leads to a login;
 * a declined Touch ID leaves the device locked.
 */
export function unlock(status: any) {
  if (status?.state === 'unlocked') return
  const local = status?.account_kind === 'local'
  if (local && status.local_unlock_method !== 'hardware') return
  if (!local && !status?.fast_unlock && !status?.login_renewable) return startLogin()
  // The system's question takes the focus; the window it returns to does not ask again.
  if (!local) offered = true
  return openOnce(async () => {
    try {
      if (local) await call('session/local_unlock')
      else await call('session/unlock', { fast: !!status.fast_unlock })
    } catch (error) {
      if (showUnlockRecovery(error, status.session)) return
      if (!local && ['AUTH_REQUIRED', 'NOT_FOUND'].includes(code(error))) return startLogin()
      if (local || code(error) !== 'FORBIDDEN') toast(() => errorText(error))
    }
  })
}

/**
 * A device locked with fast unlock that asks for the person offers it once,
 * when its window comes to the front; never right after the person locked
 * it in front of the window, and not again once it asked.
 */
export function offerUnlock(status: any) {
  if (get(accountJoinRequested) || status?.account_kind === 'local' || status?.setup_pending || opening || offered || login.phase !== 'idle' || status?.state !== 'locked' || !status.fast_presence) return
  void unlock(status)
}

/** A status that is not locked lets the next lock offer again. */
export function settleOffer(status: any) {
  // `offerUnlock` itself waits for `opening`, so an unlock under way must not
  // keep a later lock from offering.
  if (status && status.state !== 'locked') offered = false
}

/** The step that opens the device from its session state; null once unlocked. */
export function nextStep(status: any): { label: Label; icon: Glyph; run: () => unknown } | null {
  const state = status?.state
  if (state === 'logged_out') return { label: 'login', icon: 'login', run: () => startLogin() }
  if (state === 'locked') {
    const label: Label = !status.fast_unlock && !status.login_renewable ? 'login' : status.fast_presence === 'biometrics' || status.login_renewable ? 'touchIdUnlock' : 'fastUnlock'
    return { label, icon: 'unlock', run: () => unlock(status) }
  }
  if (state === 'moved') return { label: 'movedReview', icon: 'device', run: () => (location.hash = '/settings/session') }
  return null
}

export const sync = () => attempt(() => call('sync/run'))

/** Another account's workspace opens locked; its fast unlock or a login opens it. */
export const switchAccount = (account: string, fast: boolean) =>
  openOnce(() => attempt(async () => {
    if (!fast) return call('session/switch', { account })
    try {
      await call('session/unlock', { fast: true, account })
    } catch (error) {
      // The switch can succeed before the keychain read fails.
      if (code(error) === 'KEYCHAIN_UNAVAILABLE') {
        const readStatus = () => call('daemon/status')
        // The switch event can invalidate this read while it is in flight.
        const current = await readStatus().catch(e => code(e) === 'LOCKED' ? readStatus() : null).catch(() => null)
        if (current?.account === account && current.state === 'locked' && showUnlockRecovery(error, current.session)) return
      }
      throw error
    }
  }))

/** An account ID shortened for display; the full ID stays one copy away. */
export const shortId = (id: string) => (id.length > 12 ? `${id.slice(0, 4)}…${id.slice(-4)}` : id)
