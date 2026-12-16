import type { Glyph } from '../components/glyphs'
import type { Label } from '../i18n/messages/en'

/** A view of the main window: its route, name, icon and its ⌘ shortcut. */
export interface View {
  path: string
  label: Label
  icon: Glyph
  key?: string
}

export const views = {
  reminders: { path: '/reminders', label: 'noticeTitle', icon: 'bell' },
  channels: { path: '/channels', label: 'channels', icon: 'channels', key: '1' },
  files: { path: '/files', label: 'files', icon: 'folder', key: '2' },
  vault: { path: '/vault', label: 'vault', icon: 'vault', key: '3' },
  inbox: { path: '/inbox', label: 'emailTitle', icon: 'mail', key: '4' },
  contacts: { path: '/contacts', label: 'contacts', icon: 'profile', key: '5' },
  approvals: { path: '/approvals', label: 'approvals', icon: 'approvals', key: '6' },
  agents: { path: '/agents', label: 'agents', icon: 'agents', key: '7' },
  plan: { path: '/plan', label: 'planAndNames', icon: 'plan', key: '8' },
  wallet: { path: '/wallet', label: 'twNav', icon: 'coins' },
  settings: { path: '/settings', label: 'settings', icon: 'settings', key: ',' },
  legacy: { path: '/settings/legacy', label: 'legacy', icon: 'legacy' }
} satisfies Record<string, View>

/** The sidebar's groups (PRD §4); devices, recovery and migration live in Settings. */
export const groups: { label: Label; views: View[] }[] = [
  { label: 'navWork', views: [views.channels, views.files, views.vault, views.inbox, views.contacts] },
  { label: 'navAuthorization', views: [views.approvals, views.agents] },
  { label: 'navAccount', views: [views.plan] }
]

/** The views with a ⌘ shortcut, in sidebar order, so ⌘1 is the first entry there. */
export const shortcuts: View[] = [...groups.flatMap((g) => g.views), views.settings]

/** Settings' own pages, each with its route under /settings. */
export type SettingsPage = 'session' | 'security' | 'recovery' | 'devices' | 'profile' | 'email' | 'browsers' | 'files' | 'notifications' | 'shortcuts' | 'appearance' | 'legacy' | 'about' | 'feedback'

interface SettingsEntry { value: SettingsPage; label: Label; icon: Glyph }

export const settingsGroups: { label: Label; pages: SettingsEntry[] }[] = [
  { label: 'account', pages: [
    { value: 'session', label: 'sessionAccounts', icon: 'account' },
    { value: 'profile', label: 'publicProfile', icon: 'profile' },
    { value: 'email', label: 'emailAndDomains', icon: 'mail' },
    { value: 'security', label: 'security', icon: 'security' },
    { value: 'devices', label: 'devices', icon: 'device' },
    { value: 'recovery', label: 'recovery', icon: 'recovery' },
    { value: 'browsers', label: 'browsers', icon: 'browser' }
  ] },
  { label: 'settingsPreferences', pages: [
    { value: 'appearance', label: 'languageAppearance', icon: 'system' },
    { value: 'notifications', label: 'noticeSettings', icon: 'bell' },
    { value: 'files', label: 'files', icon: 'folder' },
    { value: 'shortcuts', label: 'shortcutsTitle', icon: 'system' }
  ] },
  { label: 'settingsHelp', pages: [
    { value: 'legacy', label: 'legacy', icon: 'legacy' },
    { value: 'about', label: 'aboutApp', icon: 'info' },
    { value: 'feedback', label: 'feedbackTitle', icon: 'mail' }
  ] }
]
export function settingsGroupsFor(local: boolean) {
  if (!local) return settingsGroups
  return settingsGroups.map(group => ({
    ...group,
    pages: group.pages.filter(page => ['session', 'appearance', 'shortcuts', 'about'].includes(page.value))
      .map(page => page.value === 'session' ? { ...page, label: 'offlineAccount' as const } : page)
  }))
}

/** The view a route shows; Settings' own pages keep Settings selected in the sidebar. */
export function viewOf(route: string): View {
  if (route.startsWith('/email')) return views.inbox
  if (route.startsWith(views.reminders.path)) return views.reminders
  if (route.startsWith(views.legacy.path)) return views.legacy
  if (route.startsWith(views.wallet.path)) return views.wallet
  return shortcuts.find((view) => route.startsWith(view.path)) ?? views.channels
}

/** The sidebar entry a route belongs to. */
export const entryOf = (route: string): View => (route.startsWith(views.settings.path) ? views.settings : viewOf(route))
