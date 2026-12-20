/**
 * What windows may ask of the daemon. The desktop holds the owner
 * credential; a window only names a method. Decisions (`approval/respond`)
 * and browser grants carry `human: true`, which the main process adds only
 * for the approval window and the main window's confirmation; no window
 * sends it itself. `dmsg://` links only move the view (connect-v1 §8).
 */
import { validPrincipal } from '../shared/principal.ts'
import { WALLET_CREATION_PAUSED } from '../shared/wallet-availability.ts'
import { DaemonError } from './error.ts'

/**
 * Methods any window may call, and only those its views use; parameters
 * pass through without `human`.
 * Methods that name local files (`payer/use`, `channel/download`,
 * `attest/verify`, `approval/check_file`, the `file` of `attest/request`,
 * which a window's call loses; it names a library version instead) and
 * refunds to named blocks stay with the CLI
 * (`wallet/refund` names only a quote, which the daemon returns to the payer);
 * files enter and leave the library only through the main process's file
 * dialogs or a drop the preload resolves to a path (`files/import`,
 * `files/export`, `files/open`), as do shared channel files, application
 * actions, attestation bundles, legacy transfer files, frozen-history files
 * and old attachments. Vault imports (`vault/import_preview`, `vault/import`)
 * read only the export the person picked in the main process's dialog, and
 * QR codes for one-time passwords (`vault/otp_scan`) come only from a picked
 * image or the clipboard. The file library's settings change only through the
 * main process, which writes `preferences.json` (allowing the disk mount
 * after a system dialog) and has the daemon read it
 * (`files/preferences_reload`).
 * `ap/call` runs only the Mail and Knowledge tools (`DESKTOP_TOOLS`) as a
 * hosted Agent ID; `ap/read` shows what an Agent ID's connector holds
 * (rooms, timelines, held drafts) without fetching or saving anything. The
 * MCP Events methods only manage endpoints, never read or acknowledge
 * deliveries. The agent methods (`mcp/*`) answer only an
 * agent's own credential. The `app/*` methods are the main process's, which
 * declares at `app/initialize` that only a person's input is activity.
 */
export const WINDOW_METHODS = new Set([
  'channel/avatar',
  'notifications/list', 'notifications/status', 'notifications/settings',
  'notifications/settings_set', 'notifications/snooze',
  'secrets/ref',
  'secrets/mounts/list',
  'secrets/mounts/start',
  'secrets/mounts/status',
  'secrets/mounts/revoke_reads',
  'secrets/mounts/stop',
  'secrets/mounts/remove',
  'secrets/discovery/status',
  'secrets/discovery/cancel',
  'secrets/discovery/import_request',
  'secrets/shares/prepare',
  'secrets/shares/publish',
  'secrets/shares/get',
  'secrets/shares/list',
  'secrets/shares/reconcile',
  'secrets/shares/revoke',
  'secrets/packages/import_preview',
  'secrets/packages/import',
  'secrets/references',
  'secrets/rotation/dependencies',
  'secrets/shares/channel_prepare',
  'secrets/packages/channel_preview',
  'secrets/health',
  'secrets/health/dismiss',
  'secrets/rotation/list',
  'secrets/rotation/create',
  'secrets/rotation/update',
  'secrets/ssh/keys',
  'secrets/ssh/status',
  'secrets/ssh/disable',
  'secrets/policies/list',
  'secrets/ssh/binding_request',
  'secrets/policies/save_request',
  'secrets/policies/disable',
  'secrets/policies/delete_request',
  'secrets/uses/get',
  'secrets/uses/list',
  'secrets/uses/cancel',
  'secrets/uses/mark_reviewed',

  'daemon/status',
  'session/login_result',
  'session/accounts',
  'session/switch',
  'session/unlock',
  'session/local_counts',
  'session/local_create',
  'session/local_unlock',
  'session/local_password',
  'session/local_delete',
  'local_import/preview',
  'local_import/commit',
  'local_import/status',
  'local_import/cancel',
  'session/lock',
  'session/logout',
  'session/fast_unlock',
  'session/device_bound',
  'session/migrate_device_bound',
  'account/create',
  'account/show',
  'account/security',
  'account/bind_request',
  'account/bind_accept',
  'account/bind_approve',
  'account/unbind',
  'account/policy',
  'account/recovery_delay',
  'account/recovery_policy',
  'account/pq_recovery_policy',
  'account/upgrade_pq_root',
  'account/hardware_policy',
  'device/pair_request',
  'device/pair_inspect',
  'device/pair_scan',
  'qr/png',
  'device/pair_invite',
  'device/join_invitation',
  'device/saved_invitation',
  'device/pair_invite_status',
  'device/pair_invite_cancel',
  'device/approve',
  'device/revoke',
  'device/moved_list',
  'device/moved_set_aside',
  'device/moved_discard',
  'device/moved_import',
  'device/moved_approve_successor',
  'device/succession_request',
  'device/succession_review',
  'device/succession_approve',
  'device/successions',
  'device/succession_run',
  'device/succession_skip',
  'device/succession_cancel',
  'transfer/receive_start',
  'transfer/send_start',
  'transfer/status',
  'transfer/cancel',
  'nearby/status',
  'nearby/browse',
  'nearby/scan',
  'nearby/receive_start',
  'nearby/receive_accept',
  'nearby/receive_reject',
  'nearby/receive_cancel',
  'nearby/send_start',
  'nearby/send_confirm_sas',
  'nearby/send_cancel',
  'device/key',
  'device/key_register',
  'device/key_request',
  'device/key_approve',
  'device/key_retire',
  'device/ensure_pq_keys',
  'recovery/status',
  'recovery/request',
  'recovery/complete',
  'recovery/generate_pq_kit',
  'recovery/verify_pq_kit',
  'recovery/reset_content_root',
  'recovery/dispute',
  'vault/templates',
  'email/automation',
  'email/job_action',
  'email/can_queue',
  'email/job_draft',
  'email/return_draft',
  'vault/draft_get',
  'channel/composer_get',
  'vault/draft_list',
  'vault/draft_save',
  'vault/draft_discard',
  'vault/draft_commit',
  'email/queue',
  'email/outbox',
  'email/cancel_queued',
  'email/editor_checkpoint_get',
  'email/editor_checkpoint_save',
  'channel/composers',
  'channel/composer_save',
  'channel/composer_queue',
  'channel/deliver',
  'vault/create',
  'vault/edit',
  'vault/duplicate',
  'vault/delete',
  'vault/restore',
  'vault/tags',
  'vault/list',
  'vault/browse',
  'vault/show',
  'vault/reveal',
  'vault/history',
  'vault/revert',
  'vault/conflicts',
  'vault/resolve',
  'vault/otp',
  'vault/ssh_keygen',
  'vault/health',
  'files/list',
  'files/tree',
  'files/show',
  'files/search',
  'files/search_listing',
  'files/tags',
  'files/mkdir',
  'files/rename',
  'files/move',
  'files/update',
  'files/preview',
  'files/open_list',
  'files/open_cleanup',
  'files/version_use',
  'files/version_delete',
  'files/trash',
  'files/restore',
  'files/purge',
  'files/verify',
  'files/usage',
  'files/local_only',
  'files/share_channel',
  'files/save_shared',
  'files/backup',
  'files/backup_status',
  'files/backup_retry',
  'files/download_status',
  'files/download_retry',
  'files/download_cancel',
  'files/backup_cancel',
  'files/cloud_list', 'files/cloud_status',
  'files/cloud_refresh',
  'files/share_quote',
  'files/cloud_fetch',
  'files/cloud_delete',
  'files/cloud_verify',
  'files/cloud_usage',
  'files/cloud_breakdown',
  'files/evict',
  'files/mount',
  'files/unmount',
  'files/mount_status',
  'files/preferences',
  'files/import_cancel',
  'files/share_link',
  'files/share_links',
  'files/share_revoke',
  'files/request_create',
  'files/requests',
  'files/request_revoke',
  'files/request_files',
  'files/request_save',
  'files/request_delete_file',
  'sync/run',
  'profile/show', 'profile/display', 'cache/status', 'cache/clear',
  'profile/pending',
  'profile/publish',
  'profile/retry',
  'profile/resolve',
  'profile/avatar_image',
  'profile/avatar_legacy',
  'approval/list',
  'approval/show',
  'approval/quote',
  'approval/cancel',
  'approval/reconcile',
  'attest/request',
  'attest/readiness',
  'attest/history',
  'attest/usage',
  'device/formal_approve',
  'device/capabilities',
  'connect/candidates',
  'connect/pairings',
  'connect/revoke',
  'channel/list',
  'channel/show',
  'channel/pq_status',
  'channel/delete_legacy_draft',
  'channel/create',
  'channel/invite',
  'channel/join',
  'channel/control',
  'channel/leave',
  'channel/rotate',
  'channel/rekey',
  'channel/outbox',
  'channel/discard',
  'channel/mark',
  'channel/draft',
  'channel/settings',
  'channel/search',
  'channel/search_rich',
  'channel/search_all',
  'channel/search_list',
  'channel/hide',
  'channel/preview',
  'channel/attachments',
  'channel/sponsor_cancel',
  'channel/names',
  'channel/receipts',
  'handle/resolve',
  'channel/send',
  'channel/queue',
  'channel/send_file',
  'channel/sync',
  'channel/catch_up',
  'channel/messages',
  'channel/message_page',
  'channel/messages_around',
  'channel/messages_after',
  'channel/earlier',
  'channel/history',
  'channel/owner_propose',
  'channel/owner_accept',
  'channel/owner_commit',
  'channel/sponsor_propose',
  'channel/sponsor_accept',
  'channel/sponsor_commit',
  'channel/reactivate',
  'inbox/policy',
  'inbox/configure',
  'inbox/send',
  'feedback/get', 'feedback/save', 'feedback/send', 'feedback/edit', 'feedback/clear',
  'inbox/order',
  'inbox/outgoing',
  'inbox/list', 'inbox/status', 'inbox/search',
  'inbox/mark',
  'contacts/list',
  'contacts/get',
  'contacts/search',
  'contacts/groups',
  'contacts/upsert',
  'contacts/delete',
  'contacts/set_blocked',
  'contacts/block_account',
  'contacts/block_external',
  'contacts/mark_verified',
  'contacts/check_safety',
  'contacts/confirm_identity_change',
  'contacts/projection',
  'contacts/sync_projection',
  'contacts/names',
  'contacts/export_vcard',
  'contacts/import_vcard',
  'email/list',
  'email/counts',
  'email/get',
  'email/thread',
  'email/search',
  'email/sync',
  'email/render_markdown',
  'email/plan_send',
  'email/send',
  'email/mark',
  'email/mark_batch',
  'email/screener_decide',
  'email/screener_decide_batch',
  'email/screener_status',
  'email/empty_trash',
  'email/empty_sent',
  'email/publish_key',
  'email/pqmail_forget_pin',
  'email/settings_get',
  'email/settings_update',
  'email/alias',
  'email/domain',
  'email/domain_member',
  'email/outbound_status',
  'search/global',
  'payer/balance',
  'wallet/activation_continue',
  'wallet/activation',
  'wallet/assets',
  'wallet/queue',
  'wallet/history',
  'wallet/policy_usage',
  'wallet/notes',
  'wallet/cosigner_test',
  'wallet/book',
  'wallet/readiness',
  'wallet/preview',
  'wallet/transfer',
  'wallet/change',
  'wallet/receive',
  'wallet/versions',
  'wallet/health',
  'wallet/upgrade',
  'wallet/lock_code',
  'wallet/rpc',
  'wallet/rpc_set',
  'wallet/rpc_check',
  'wallet/audit_page',
  'wallet/cosign',
  'wallet/cosign_status',
  'wallet/cosign_import',
  'wallet/cosign_execute',
  'wallet/channel',
  'wallet/notify',
  'wallet/proposal',
  'wallet/refuel',
  'wallet/reconcile',
  'wallet/reconcile_transfer',
  'wallet/activation_abort',
  'wallet/list',
  'wallet/show',
  'wallet/principal',
  ...(!WALLET_CREATION_PAUSED ? ['wallet/quote', 'wallet/quote_preview', 'wallet/create'] : []),
  'wallet/deposits',
  'wallet/refund',
  'wallet/join',
  'wallet/unbind',
  'wallet/bindings',
  'wallet/proposals',
  'wallet/member_agents',
  'wallet/send',
  'wallet/approve',
  'wallet/reject',
  'wallet/veto',
  'wallet/cancel',
  'wallet/freeze',
  'wallet/execute',
  'wallet/prepare',
  'wallet/broadcast',
  'wallet/settle',
  'wallet/balances',
  'wallet/audit',
  'wallet/cosigners',
  'wallet/cosigner_new',
  'wallet/native_status',
  'wallet/native_create',
  'wallet/native_protector_add',
  'wallet/native_protector_remove',
  'wallet/native_key',
  'wallet/nc_migrate_plan',
  'wallet/nc_migrate_status',
  'wallet/nc_migrate_start',
  'plan/catalog',
  'plan/status',
  'plan/assets',
  'plan/quote',
  'plan/checkout',
  'plan/advance',
  'plan/order',
  'plan/checkouts',
  'plan/discard',
  'plan/cancel',
  'plan/reconcile',
  'plan/promo_preview',
  'plan/redeem',
  'plan/promo_history',
  'plan/guest_pass',
  'plan/refund_quote',
  'plan/panda',
  'plan/notice_ack',
  'plan/stripe_status',
  'plan/stripe_sync',
  'payer/status',
  'handle/price',
  'handle/mine',
  'handle/claim',
  'handle/register',
  'handle/transfer',
  'handle/transfer_commit',
  'handle/accept',
  'handle/operations',
  'handle/token',
  'handle/forget',
  'handle/reconcile',
  'ops/orders',
  'ops/transfers',
  'ops/claims',
  'ops/reconcile_order',
  'ops/process_transfer',
  'ops/revise_transfer',
  'ops/claim',
  'ops/sweep',
  'agent/principal',
  'agent/enable',
  'agent/register',
  'agent/retire',
  'agent/compromise',
  'agent/rename',
  'agent/publish',
  'agent/refresh',
  'agent/grant',
  'agent/revoke',
  'agent/credentials',
  'agent/delegations',
  'agent/ids',
  'agent/quota',
  'agent/mail_push',
  'agent/mail_push_set',
  'agent/create',
  'agent/use',
  'agent/resident',
  'agent/credential',
  'agent/credential_revoke',
  'agent/pause',
  'agent/remove',
  'agent/profile',
  'grants/list',
  'grants/add',
  'grants/revoke',
  'ap/call',
  'ap/read',
  'audit/list',
  'mcp-events/create',
  'mcp-events/list',
  'mcp-events/rotate',
  'mcp-events/delete',
  'mcp-events/status',
  'legacy/pair',
  'legacy/pairs',
  'legacy/cancel',
  'legacy/list',
  'legacy/channels',
  'legacy/delete_channel',
  'legacy/report',
])

/** Methods whose requests the desktop marks as its own (`source: "gui"`). */
const GUI_SOURCED = new Set([
  'secrets/discovery/import_request',
  'secrets/ssh/binding_request',
  'secrets/policies/save_request',
  'secrets/policies/delete_request',
  'agent/mail_push_set',
  'account/bind_approve',
  'account/unbind',
  'account/policy',
  'account/recovery_delay',
  'account/recovery_policy',
  'account/pq_recovery_policy',
  'account/hardware_policy',
  'recovery/dispute',
  'attest/request',
  'device/formal_approve',
  'device/capabilities',
  'device/approve',
  'device/revoke',
  'device/key_register',
  'device/key_approve',
  'device/key_retire',
  'device/succession_approve',
  'device/succession_run',
  'device/moved_approve_successor',
  'transfer/send_start',
  'plan/checkout',
  'plan/advance',
  'handle/claim',
  'handle/register',
  'handle/transfer_commit',
  'handle/accept',
  'agent/enable',
  'agent/register',
  'agent/retire',
  'agent/compromise',
  'agent/rename',
  'agent/grant',
  'agent/revoke',
  'agent/create',
  'agent/resident',
  'agent/credential',
  'agent/credential_revoke',
  'agent/pause',
  'agent/remove',
  'grants/add',
  'grants/revoke',
  'ap/call',
  'ap/read',
  'wallet/create',
  'wallet/join',
  'wallet/unbind',
  'wallet/approve',
  'wallet/reject',
  'wallet/veto',
  'wallet/execute',
  'wallet/cosign',
  'wallet/activation_continue'
])

/** Owner inspection and mailbox maintenance; content authoring stays with Agents. */
export const DESKTOP_TOOLS = new Set([
  'agent_protocols_mail_mailboxes_list',
  'agent_protocols_mail_mailbox_publish',
  'agent_protocols_mail_sync',
  'agent_protocols_mail_list',
  'agent_protocols_knowledge_query',
  'agent_protocols_knowledge_get',
  'agent_protocols_knowledge_search',
  'agent_protocols_knowledge_status'
])

/** The parameters a window's call reaches the daemon with. */
export function windowParams(method: string, params: unknown): Record<string, unknown> {
  if (!WINDOW_METHODS.has(method)) throw new DaemonError('FORBIDDEN', method)
  const value =
    params && typeof params === 'object' && !Array.isArray(params) ? { ...(params as Record<string, unknown>) } : {}
  if (method === 'ap/call' && !DESKTOP_TOOLS.has(String(value.tool))) throw new DaemonError('FORBIDDEN', String(value.tool))
  if (method === 'ap/call' && value.tool === 'agent_protocols_mail_list') {
    // Human inspection must not consume the Agent's unread queue.
    const input = value.input as Record<string, unknown> | undefined
    if (input?.mark_read !== undefined && input.mark_read !== false) throw new DaemonError('FORBIDDEN', 'mark_read')
  }
  delete value.human
  // A local file reaches a statement only through the main process's dialog.
  if (method === 'attest/request') delete value.file
  if (GUI_SOURCED.has(method)) value.source = 'gui'
  return value
}

const HEX32 = /^[0-9a-f]{64}$/
const XID = /^[0-9a-v]{19}[0g]$/

/** A `dmsg://` link as navigation: where to go, never what to do. */
export type Link =
  | { route: 'redeem'; code: string }
  | { route: 'billing'; outcome: 'success' | 'cancel' | 'return' }
  | { route: 'browsers'; account: string | null }
  | { route: 'request'; account: string; request: string }
  | { route: 'join'; invitation: string }
  | { route: 'accept'; token: string }
  | { route: 'wallet'; wallet: string; proposal?: number }

export function parseLink(url: string): Link | null {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return null
  }
  if (parsed.protocol === 'dmsg:' && parsed.host === 'redeem' && !parsed.username && !parsed.password && !parsed.search && !parsed.pathname) {
    const code = parsed.hash.slice(1)
    return /^[A-Za-z0-9-]{4,64}$/.test(code) ? { route: 'redeem', code } : null
  }
  if (parsed.protocol === 'dmsg:' && parsed.host === 'billing' && !parsed.username && !parsed.password && !parsed.search && !parsed.hash) {
    const outcome = parsed.pathname.replace(/^\/+/, '')
    return outcome === 'success' || outcome === 'cancel' || outcome === 'return' ? { route: 'billing', outcome } : null
  }
  if(parsed.protocol==='dmsg:'&&parsed.host==='wallet'&&!parsed.search&&!parsed.hash){
    const parts=parsed.pathname.split('/').filter(Boolean)
    if(parts.length<1||parts.length>2||!validPrincipal(parts[0]))return null
    const proposal=parts[1]===undefined?undefined:Number(parts[1])
    return proposal===undefined || (/^\d+$/.test(parts[1])&&Number.isSafeInteger(proposal)) ? {route:'wallet',wallet:parts[0],proposal}:null
  }
  // A channel invitation opens the join dialog with it; joining is still the person's click.
  if (parsed.protocol === 'dmsg:' && parsed.host === 'channel' && parsed.pathname === '/join') {
    const invitation = parsed.hash.slice(1)
    return /^[A-Za-z0-9_-]{16,8192}$/.test(invitation) ? { route: 'join', invitation } : null
  }
  // A name transfer's token opens the accept dialog with it; accepting is still an approval.
  if (parsed.protocol === 'dmsg:' && parsed.host === 'handle' && parsed.pathname === '/accept') {
    const token = parsed.hash.slice(1)
    return /^[A-Za-z0-9_-]{16,8192}$/.test(token) ? { route: 'accept', token } : null
  }
  if (parsed.protocol !== 'dmsg:' || parsed.host !== 'connect') return null
  const account = parsed.searchParams.get('account') ?? ''
  // A bridge window that does not know the account links to pairing without one.
  if (parsed.pathname === '/pair' && !parsed.searchParams.has('account')) return { route: 'browsers', account: null }
  if (!XID.test(account)) return null
  if (parsed.pathname === '/pair') return { route: 'browsers', account }
  const request = parsed.searchParams.get('request') ?? ''
  if (parsed.pathname === '/request' && HEX32.test(request)) return { route: 'request', account, request }
  return null
}

/** The old site's migration pages; their links carry an offer in the fragment. */
const LEGACY_PAGES = ['https://dmsg.net/legacy', 'https://panda.fans/legacy']

export function legacyAllowed(url: string): boolean {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return false
  }
  return (
    LEGACY_PAGES.includes(`${parsed.origin}${parsed.pathname}`) &&
    !parsed.search &&
    /^#pair=[A-Za-z0-9_-]+$/.test(parsed.hash)
  )
}

/** Pages the desktop opens in the system browser: the login page and the bridge's pairing page. */
export function externalAllowed(url: string, login: string[], pairing: string[]): boolean {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return false
  }
  const page = `${parsed.origin}${parsed.pathname}`
  return login.includes(page) || pairing.some((p) => page === `${p}/v1/pair`)
}

/** Hosted Stripe Checkout URLs opened in the system browser (PCI SAQ-A boundary). */
export function stripeCheckoutAllowed(url: string): boolean {
  try {
    const parsed = new URL(url)
    return parsed.protocol === 'https:' && !parsed.username && !parsed.password && parsed.host === 'checkout.stripe.com'
  } catch {
    return false
  }
}

/** Hosted Stripe Customer Portal URLs opened in the system browser. */
export function stripePortalAllowed(url: string): boolean {
  try {
    const parsed = new URL(url)
    return parsed.protocol === 'https:' && !parsed.username && !parsed.password && parsed.host === 'billing.stripe.com'
  } catch {
    return false
  }
}

/** Exact destinations an approval window may open in the main window. */
export const APPROVAL_MAIN_ROUTES = new Set([
  '/login', '/approvals', '/reminders', '/settings/session', '/settings/security', '/settings/devices', '/plan', '/plan?tab=payments'
])

/** Least-privilege RPC allowlist for the dedicated approval window. */
export const APPROVAL_METHODS = new Set([
  'daemon/status',
  'session/unlock',
  'session/login_result',
  'approval/show',
  'approval/quote',
  'approval/list',
  'attest/readiness',
  'wallet/readiness',
  'wallet/assets',
  'agent/ids',
  'plan/assets',
  'plan/catalog',
  'device/formal_approve'
])

/** Normalize an untrusted file name to a single safe path segment. */
export function safeFileName(name: unknown, fallback = 'file'): string {
  const normalized = String(name ?? '').replaceAll('\\', '/').replace(/[\x00-\x1f\x7f]/g, '')
  const segment = normalized.split('/').filter(Boolean).pop()?.trim() ?? ''
  return !segment || /^\.+$/.test(segment) ? fallback : segment
}

const ALWAYS_ALLOWED_PERMISSIONS = new Set(['clipboard-sanitized-write', 'fullscreen'])

/** Default-deny Electron permission check: only video on the main window top frame and minimal UI permissions. */
export function allowPermissionCheck(permission: string, isMainWindowMainFrame: boolean, mediaType?: string): boolean {
  if (ALWAYS_ALLOWED_PERMISSIONS.has(permission)) return true
  return permission === 'media' && isMainWindowMainFrame && mediaType === 'video'
}

/** Default-deny Electron permission request: only video on the main window top frame and minimal UI permissions. */
export function allowPermissionRequest(permission: string, isMainWindowMainFrame: boolean, mediaTypes?: readonly string[]): boolean {
  if (ALWAYS_ALLOWED_PERMISSIONS.has(permission)) return true
  return permission === 'media' && isMainWindowMainFrame && Array.isArray(mediaTypes) && mediaTypes.length === 1 && mediaTypes[0] === 'video'
}
