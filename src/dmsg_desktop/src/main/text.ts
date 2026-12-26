/**
 * Resolve text for native menus, notifications, update prompts and OS dialogs.
 * Page text belongs to renderer/i18n; both use the shared locale selection.
 */
import { defaultLocale, matchLocale, type Locale } from '../shared/locales.ts'
import mainCatalogs from './messages.json' with { type: 'json' }

type RawEntry = (typeof mainCatalogs)['en']

export type Text = RawEntry['strings'] & {
  state: (state: string) => string
  waiting: (n: number) => string
  tooltip: (version: string, state: string, n: number) => string
  restartToUpdate: (version: string) => string
  downloadUpdate: (version: string) => string
  upToDate: (version: string) => string
  updateAvailable: (version: string) => string
  updateBusy: (busy: string) => string
  inFlightApprovals: (n: number) => string
  nameTaken: (n: number, name: string) => string
}

const built = new Map<Locale, Text>()

function buildText(locale: Locale): Text {
  const existing = built.get(locale)
  if (existing) return existing
  const entry = mainCatalogs[locale]
  const table: Text = {
    ...entry.strings,
    state: (s) => (entry.states as Record<string, string>)[s] ?? s,
    waiting: (n) => entry.templates.waiting.replace('{n}', String(n)),
    tooltip: (version, state, n) =>
      entry.templates.tooltipBase.replace('{version}', version).replace('{state}', state) +
      (n ? entry.templates.tooltipWaiting.replace('{n}', String(n)) : ''),
    restartToUpdate: (version) => entry.templates.restartToUpdate.replace('{version}', version),
    downloadUpdate: (version) => entry.templates.downloadUpdate.replace('{version}', version),
    upToDate: (version) => entry.templates.upToDate.replace('{version}', version),
    updateAvailable: (version) => entry.templates.updateAvailable.replace('{version}', version),
    updateBusy: (busy) => entry.templates.updateBusy.replace('{busy}', busy),
    inFlightApprovals: (n) => entry.templates.inFlightApprovals.replace('{n}', String(n)),
    nameTaken: (n, name) =>
      n === 1
        ? entry.templates.nameTakenOne.replace('{name}', name)
        : entry.templates.nameTakenMany.replace('{n}', String(n))
  }
  built.set(locale, table)
  return table
}

/** The table for a locale such as `fr` or `zh-CN`; English for any other. */
export function textFor(locale: string): Text {
  return buildText(matchLocale(locale) ?? defaultLocale)
}
