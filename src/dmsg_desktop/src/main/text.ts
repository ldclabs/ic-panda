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

/** A template with its `{name}` places filled; the values, such as file names, are taken as they are. */
const fill = (template: string, values: Record<string, string | number>) =>
  template.replace(/\{(\w+)\}/g, (place, name: string) => String(values[name] ?? place))

function buildText(locale: Locale): Text {
  const existing = built.get(locale)
  if (existing) return existing
  const { strings, states, templates } = mainCatalogs[locale]
  const table: Text = {
    ...strings,
    state: (s) => (states as Record<string, string>)[s] ?? s,
    waiting: (n) => fill(templates.waiting, { n }),
    tooltip: (version, state, n) =>
      fill(templates.tooltipBase, { version, state }) + (n ? fill(templates.tooltipWaiting, { n }) : ''),
    restartToUpdate: (version) => fill(templates.restartToUpdate, { version }),
    downloadUpdate: (version) => fill(templates.downloadUpdate, { version }),
    upToDate: (version) => fill(templates.upToDate, { version }),
    updateAvailable: (version) => fill(templates.updateAvailable, { version }),
    updateBusy: (busy) => fill(templates.updateBusy, { busy }),
    inFlightApprovals: (n) => fill(templates.inFlightApprovals, { n }),
    nameTaken: (n, name) => (n === 1 ? fill(templates.nameTakenOne, { name }) : fill(templates.nameTakenMany, { n }))
  }
  built.set(locale, table)
  return table
}

/** The table for a locale such as `fr` or `zh-CN`; English for any other. */
export function textFor(locale: string): Text {
  return buildText(matchLocale(locale) ?? defaultLocale)
}
