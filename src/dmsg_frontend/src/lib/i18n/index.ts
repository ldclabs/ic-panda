import { derived, get, writable } from 'svelte/store'
import { catalogCacheName, isCatalogResponse } from './catalog-cache'
import {
  defaultLocale,
  LOCALE_STORAGE_KEY,
  localeDir,
  normalizeLocale,
  resolveLocale,
  type Locale
} from './locales'
import en from './messages/en'
import type { Messages, MessageKey } from './messages/en'
export * from './locales'
export type { Messages, MessageKey } from './messages/en'

const catalogUrls = import.meta.glob<string>('./messages/locale-*.json', {
  eager: true,
  import: 'default',
  query: '?url&no-inline'
})
const catalogs = new Map<Locale, Messages>([['en', en]])
const pending = new Map<Locale, Promise<Messages>>()

async function fetchCatalog(locale: Locale): Promise<Messages> {
  const url = catalogUrls[`./messages/locale-${locale}.json`]
  if (!url) throw new Error(`No catalog for locale ${locale}`)

  const response = await fetch(url)
  if (!isCatalogResponse(response)) {
    throw new Error(`Could not load the ${locale} catalog`)
  }

  // Keep catalogs fetched before the current worker takes control.
  const cacheResponse =
    import.meta.env.PROD &&
    navigator.serviceWorker &&
    typeof caches !== 'undefined'
      ? response.clone()
      : undefined
  const messages: Messages = await response.json()
  if (cacheResponse) {
    await caches
      .open(catalogCacheName)
      .then(async (cache) => {
        if (!(await cache.match(url))) await cache.put(url, cacheResponse)
      })
      .catch(() => {
        // Online language switching still works when the cache is unavailable.
      })
  }
  return messages
}

export async function loadCatalog(locale: Locale): Promise<Messages> {
  const cached = catalogs.get(locale)
  if (cached) return cached
  let request = pending.get(locale)
  if (!request) {
    request = fetchCatalog(locale)
      .then((messages) => {
        catalogs.set(locale, messages)
        return messages
      })
      .finally(() => pending.delete(locale))
    pending.set(locale, request)
  }
  return request
}

// Both frontends are client-only SPAs (root +layout.ts). No browser globals are
// accessed on import, so build tools and tests can safely import this module.
const selected = writable<Locale>(defaultLocale)
export const locale = { subscribe: selected.subscribe }
export type Params = Record<string, string | number | bigint>
export function translate(
  locale: Locale,
  key: MessageKey,
  params: Params = {}
): string {
  const catalog = catalogs.get(locale) ?? en
  const template = Object.hasOwn(catalog, key)
    ? catalog[key]
    : Object.hasOwn(en, key)
      ? en[key]
      : key
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    Object.hasOwn(params, name) ? String(params[name]) : match
  )
}
export const t = derived(
  locale,
  ($locale) => (key: MessageKey, params?: Params) =>
    translate($locale, key, params)
)
/** For event-time messages outside components; UI uses the reactive $t store. */
export function tr(key: MessageKey, params?: Params): string {
  return get(t)(key, params)
}
export function currentLocale(): Locale {
  return get(locale)
}

// Known English error messages thrown by local stores and helpers.
// Unknown remote/canister error strings stay verbatim.
const knownErrors: Record<string, MessageKey> = {
  'Permissions not granted': 'errPermissionsNotGranted',
  'No account found': 'errNoAccountFound',
  'Wallet not connected': 'errWalletNotConnected',
  'Master key not ready': 'errMasterKeyNotReady',
  'Master key not opened': 'errMasterKeyNotOpened',
  'Master key not found': 'errMasterKeyNotFound',
  'Channel encryption key not ready': 'errChannelKeyNotReady',
  'Channel encryption key not found': 'errChannelKeyNotFound',
  'Channel not found': 'errChannelNotFound',
  'Invalid username': 'errInvalidUsername',
  'Invalid password': 'errInvalidPassword',
  'username is required to continue': 'errUsernameRequired',
  'User not exists': 'errUserNotExists',
  'Profile not exists': 'errProfileNotExists',
  'No signed identity found': 'errNoSignedIdentity',
  'Identity expired, please sign in again': 'errIdentityExpired',
  'Invalid message format': 'errInvalidMessageFormat',
  'The legacy app is read-only. New messages, uploads, account changes, and payments are disabled.':
    'errLegacyReadOnly',
  'Token not found': 'errTokenNotFound'
}

// These prefixes are produced by the legacy decoder, not by user messages.
// Keep the diagnostic detail verbatim while localizing its explanatory label.
const errorPrefixes: readonly [string, MessageKey][] = [
  ['Failed to decrypt message: ', 'errDecryptMessage'],
  ['Failed to decode message: ', 'errDecodeMessage'],
  ['Failed to decode payload: ', 'errDecodePayload']
]

/** Translate a known local error or message key; preserve unknown remote errors verbatim. */
export function translateError(locale: Locale, message: string): string {
  for (const [prefix, key] of errorPrefixes) {
    if (message.startsWith(prefix)) {
      return translate(locale, key, { error: message.slice(prefix.length) })
    }
  }
  if (Object.hasOwn(knownErrors, message)) {
    return translate(locale, knownErrors[message]!)
  }
  if (Object.hasOwn(en, message)) {
    return translate(locale, message as MessageKey)
  }
  return message
}

export function trError(message: string): string {
  return translateError(currentLocale(), message)
}

let revision = 0
function applyDocument(locale: Locale) {
  if (typeof document === 'undefined') return
  document.documentElement.lang = locale
  document.documentElement.dir = localeDir(locale)
}
export async function setLocale(value: string, persist = true): Promise<void> {
  const next = normalizeLocale(value)
  const request = ++revision
  try {
    await loadCatalog(next)
  } catch (error) {
    // A superseded failure must not trigger initLocale's English fallback.
    if (request !== revision) return
    throw error
  }
  // A slow earlier download must not overwrite the most recent choice.
  if (request !== revision) return
  selected.set(next)
  applyDocument(next)
  if (persist) {
    try {
      localStorage.setItem(LOCALE_STORAGE_KEY, next)
    } catch {
      /* Session only when storage is blocked. */
    }
  }
}
/** The saved choice, else the browser's languages. Call only in a browser. */
export function preferredLocale(): Locale {
  let stored: string | null = null
  try {
    stored = localStorage.getItem(LOCALE_STORAGE_KEY)
  } catch {
    /* Private browsing. */
  }
  return resolveLocale(
    stored,
    navigator.languages?.length ? navigator.languages : [navigator.language]
  )
}
export async function initLocale(): Promise<void> {
  if (typeof navigator === 'undefined') return
  const next = preferredLocale()
  const initialization = revision + 1
  try {
    await setLocale(next, false)
  } catch {
    if (revision === initialization) await setLocale(defaultLocale, false)
  }
}

export const errorText = derived(
  locale,
  ($locale) =>
    (error: string): string =>
      translateError($locale, error)
)
