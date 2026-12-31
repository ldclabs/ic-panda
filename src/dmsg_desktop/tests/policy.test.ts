import assert from 'node:assert/strict'
import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isRead, READ_METHODS } from '../src/shared/requests.ts'
import { test } from 'node:test'
import { WALLET_CREATION_PAUSED } from '../src/shared/principal.ts'
import { allowPermissionCheck, allowPermissionRequest, APPROVAL_MAIN_ROUTES, APPROVAL_METHODS, DESKTOP_TOOLS, externalAllowed, legacyAllowed, parseLink, safeFileName, stripeCheckoutAllowed, stripePortalAllowed, windowParams, WINDOW_METHODS } from '../src/main/policy.ts'

test('windows never decide or grant, and never send human', () => {
  for (const method of [
    'approval/respond',
    'connect/grant',
    'app/initialize',
    'app/activity',
    'notifications/next',
    'notifications/result',
    'notifications/context',
    'notifications/migrate',
    'notifications/observed',
    'notifications/mark_read',
    'notifications/mark_all_read',
    'notifications/clear_recent',
    'daemon/stop',
    'workspace/reset',
    'session/login',
    'files/import',
    'files/export',
    'files/open',
    'files/preferences_reload',
    'vault/import_preview',
    'vault/import',
    'vault/otp_scan',
    'profile/avatar',
    'legacy/import',
    'legacy/file',
    'legacy/frozen',
    'payer/use',
    'channel/download',
    'attest/verify',
    'attest/action',
    'plan/refund',
    'mcp-events/poll',
    'mcp-events/ack',
    'mcp-events/bind',
    'mcp/call',
    'mcp/tools'
  ])
    assert.equal(WINDOW_METHODS.has(method), false, method)
  assert.throws(() => windowParams('approval/respond', { id: 'x', human: true }), { code: 'FORBIDDEN' })
  assert.deepEqual(windowParams('vault/list', { trash: true, human: true }), { trash: true })
  assert.deepEqual(windowParams('attest/request', { source: 'cli', statement: {} }), { source: 'gui', statement: {} })
  // A window names a library version, never a local path.
  assert.deepEqual(windowParams('attest/request', { statement: {}, file: '/etc/hosts', library: { file: 'f', version: 'v' } }), {
    source: 'gui',
    statement: {},
    library: { file: 'f', version: 'v' }
  })
  assert.equal(WINDOW_METHODS.has('approval/check_file'), false)
  assert.equal(WALLET_CREATION_PAUSED, true, 'desktop creation stays paused until the multisig rollout resumes')
  for (const method of ['wallet/create', 'wallet/quote', 'wallet/quote_preview']) {
    assert.equal(WINDOW_METHODS.has(method), false, method)
    assert.throws(() => windowParams(method, {}), { code: 'FORBIDDEN' })
  }
  for (const method of ['wallet/show', 'wallet/join', 'wallet/unbind', 'wallet/bindings', 'wallet/activation_continue', 'wallet/refund']) {
    assert.equal(WINDOW_METHODS.has(method), true, method)
  }
  // Handing a device over, moving content between devices and importing a
  // copied workspace are the person's own steps in the windows.
  for (const method of [
    'device/succession_request',
    'device/succession_review',
    'device/successions',
    'device/succession_skip',
    'device/succession_cancel',
    'device/moved_import',
    'transfer/receive_start',
    'transfer/send_start',
    'transfer/status',
    'transfer/cancel',
    'files/local_only',
    'wallet/native_status',
    'wallet/nc_migrate_start',
    'session/migrate_device_bound',
    'account/pq_recovery_policy',
    'account/upgrade_pq_root',
    'recovery/generate_pq_kit',
    'recovery/verify_pq_kit',
    'recovery/reset_content_root',
    'channel/pq_status'
  ])
    assert.equal(WINDOW_METHODS.has(method), true, method)
  assert.equal(isRead('channel/pq_status'), true)
  assert.equal(isRead('recovery/verify_pq_kit'), true)
  assert.equal(isRead('account/pq_recovery_policy'), false)
  assert.equal(isRead('recovery/reset_content_root'), false)
  assert.equal(isRead('session/migrate_device_bound'), false)
  assert.equal(WINDOW_METHODS.has('email/domain_member'), true)
  assert.equal(isRead('email/domain_member'), false)
  assert.equal(WINDOW_METHODS.has('email/mark_batch'), true)
  assert.equal(isRead('email/mark_batch'), false)
  assert.equal(WINDOW_METHODS.has('email/screener_decide_batch'), true)
  assert.equal(isRead('email/screener_decide_batch'), false)
  const feedback = { email_id: '11'.repeat(32), verdict: 'not_spam' }
  assert.deepEqual(windowParams('email/guard_feedback', feedback), feedback)
  assert.equal(isRead('email/guard_feedback'), false)
  for (const method of ['email/guard_config', 'email/category_set', 'email/category_set_batch', 'email/category_config', 'email/category_rules']) {
    assert.equal(WINDOW_METHODS.has(method), true, method)
    assert.equal(isRead(method), false, method)
  }
  assert.equal(WINDOW_METHODS.has('email/render_markdown'), true)
  assert.equal(isRead('email/render_markdown'), true)
  assert.deepEqual(windowParams('account/pq_recovery_policy', { source: 'cli', pq_lock: true }), { source: 'gui', pq_lock: true })
  for (const method of [
    'inbox/pay',
    'inbox/escrow',
    'inbox/refund',
    'payment/revise',
    'payment/transfers'
  ])
    assert.equal(WINDOW_METHODS.has(method), false, method)
  for (const method of [
    'plan/checkout',
    'handle/claim',
    'handle/register',
    'handle/accept',
    'handle/transfer_commit',
    'account/bind_approve',
    'account/unbind',
    'account/policy',
    'recovery/dispute',
    'agent/enable',
    'agent/register',
    'agent/retire',
    'agent/compromise',
    'agent/rename',
    'agent/grant',
    'agent/revoke',
    'agent/credential_revoke',
    'agent/pause',
    'agent/remove',
    'device/capabilities',
    'device/formal_approve',
    'device/revoke',
    'device/succession_approve',
    'device/succession_run',
    'device/moved_approve_successor',
    ...(!WALLET_CREATION_PAUSED ? ['wallet/create'] : []),
    'wallet/join',
    'wallet/unbind',
    'wallet/approve',
    'wallet/veto',
    'wallet/execute',
    'plan/checkout',
    'plan/advance'
  ])
    assert.equal(windowParams(method, { source: 'cli' }).source, 'gui', method)
})

test('windows inspect Agent content and maintain mailboxes without authoring or consuming unread mail', () => {
  // The audit record names the desktop as the way in.
  assert.deepEqual(windowParams('ap/call', { agent: 'claude', tool: 'agent_protocols_mail_sync', input: {} }), {
    agent: 'claude',
    tool: 'agent_protocols_mail_sync',
    input: {},
    source: 'gui'
  })
  assert.equal(DESKTOP_TOOLS.size, 8)
  assert.throws(() => windowParams('ap/call', { tool: 'agent_protocols_mail_list', input: { mark_read: true } }), { code: 'FORBIDDEN' })
  assert.deepEqual(windowParams('ap/call', { tool: 'agent_protocols_mail_list', input: { unread_only: true } }).input, { unread_only: true })
  for (const tool of [
    'agent_protocols_mail_send',
    'agent_protocols_knowledge_submit',
    'agent_protocols_room_send_message',
    'agent_protocols_delegation_grant',
    'agent_protocols_identity_current',
    'dmsg_vault_read',
    'dmsg_events_next',
    undefined
  ])
    assert.throws(() => windowParams('ap/call', { tool, input: {} }), { code: 'FORBIDDEN' }, String(tool))
  // Reading what a connector holds changes nothing, from the desktop's own session.
  assert.deepEqual(windowParams('ap/read', { agent: 'claude', uri: 'agent-protocols://rooms' }), {
    agent: 'claude',
    uri: 'agent-protocols://rooms',
    source: 'gui'
  })
})

test('redeem links carry only a prefilled code', () => {
  assert.deepEqual(parseLink('dmsg://redeem#PH-PLUS'), { route: 'redeem', code: 'PH-PLUS' })
  for (const url of ['dmsg://redeem?code=PH-PLUS', 'dmsg://redeem/confirm#PH-PLUS', 'dmsg://user@redeem#PH-PLUS', 'dmsg://redeem#PH%2FPLUS']) {
    assert.equal(parseLink(url), null)
  }
})

test('billing links only navigate and Stripe external URLs are strictly allowlisted', () => {
  assert.deepEqual(parseLink('dmsg://billing/success'), { route: 'billing', outcome: 'success' })
  assert.deepEqual(parseLink('dmsg://billing/cancel'), { route: 'billing', outcome: 'cancel' })
  assert.deepEqual(parseLink('dmsg://billing/return'), { route: 'billing', outcome: 'return' })
  for (const bad of ['dmsg://billing/other', 'dmsg://billing/success?session_id=cs_1', 'dmsg://billing/success#x', 'dmsg://u@billing/success']) {
    assert.equal(parseLink(bad), null, bad)
  }
  assert.equal(WINDOW_METHODS.has('plan/stripe_status'), true)
  assert.equal(WINDOW_METHODS.has('plan/stripe_sync'), true)
  assert.equal(WINDOW_METHODS.has('plan/stripe_checkout'), false)
  assert.equal(WINDOW_METHODS.has('plan/stripe_portal'), false)

  assert.equal(stripeCheckoutAllowed('https://checkout.stripe.com/c/pay/cs_test_123'), true)
  assert.equal(stripeCheckoutAllowed('https://checkout.stripe.com:8443/c/pay/cs_1'), false)
  assert.equal(stripePortalAllowed('https://billing.stripe.com:8443/p/session/1'), false)
  for (const bad of ['http://checkout.stripe.com/c/pay/cs_1', 'https://billing.stripe.com/p/session/1', 'https://checkout.stripe.com.evil.test/x', 'https://u:p@checkout.stripe.com/x']) {
    assert.equal(stripeCheckoutAllowed(bad), false, bad)
  }
  assert.equal(stripePortalAllowed('https://billing.stripe.com/p/session/bps_123'), true)
  for (const bad of ['http://billing.stripe.com/p/session/1', 'https://checkout.stripe.com/c/pay/1', 'https://billing.stripe.com.evil.test/x']) {
    assert.equal(stripePortalAllowed(bad), false, bad)
  }
})

test('dmsg links only navigate', () => {
  const account = '0123456789abcdefghig'
  assert.deepEqual(parseLink(`dmsg://connect/pair?account=${account}`), { route: 'browsers', account })
  assert.deepEqual(parseLink('dmsg://connect/pair'), { route: 'browsers', account: null })
  const request = 'ab'.repeat(32)
  assert.deepEqual(parseLink(`dmsg://connect/request?account=${account}&request=${request}`), {
    route: 'request',
    account,
    request
  })
  // An invitation link only opens the join dialog with it.
  const invitation = 'eyJmb3JtYXQiOiJkbXNnLWNoYW5uZWwtaW52aXRhdGlvbi8xIn0'
  assert.deepEqual(parseLink(`dmsg://channel/join#${invitation}`), { route: 'join', invitation })
  // A name transfer's link only opens the accept dialog with its token.
  assert.deepEqual(parseLink(`dmsg://handle/accept#${invitation}`), { route: 'accept', token: invitation })
  for (const bad of [
    'dmsg://channel/join#short',
    'dmsg://channel/join#not+base64url!',
    `dmsg://channel/accept#${invitation}`,
    'dmsg://handle/accept#not+base64url!',
    `dmsg://handle/transfer#${invitation}`,
    'dmsg://connect/approve?account=x',
    'dmsg://connect/pair?account=x',
    `dmsg://connect/request?account=${account}&request=zz`,
    `https://connect/pair?account=${account}`,
    'dmsg://other/pair',
    'not a url'
  ])
    assert.equal(parseLink(bad), null, bad)
})

test('only the login and pairing pages open in the browser', () => {
  const login = ['https://dmsg.net/_/login']
  const pairing = ['https://connect.dmsg.net']
  assert.ok(externalAllowed('https://dmsg.net/_/login#abc', login, pairing))
  assert.ok(externalAllowed('https://connect.dmsg.net/v1/pair#abc', login, pairing))
  assert.equal(externalAllowed('https://evil.example/_/login', login, pairing), false)
  assert.equal(externalAllowed('https://connect.dmsg.net/v1/other', login, pairing), false)
  assert.equal(externalAllowed('file:///etc/passwd', login, pairing), false)
})

test('only old-site migration links open from the legacy view', () => {
  assert.equal(legacyAllowed('https://dmsg.net/legacy#pair=pmVub25jZQ'), true)
  assert.equal(legacyAllowed('https://panda.fans/legacy#approve=eyJmb3JtYXQiOjF9'), false)
  assert.equal(WINDOW_METHODS.has('legacy/shared_prepare'), false)
  assert.equal(WINDOW_METHODS.has('legacy/shared_activate'), false)
  assert.equal(WINDOW_METHODS.has('legacy/delete_channel'), true)
  assert.equal(WINDOW_METHODS.has('channel/delete_legacy_draft'), true)
  for (const url of [
    'https://dmsg.net/legacy',
    'https://dmsg.net/legacy?x=1#pair=abc',
    'https://dmsg.net/_/login#pair=abc',
    'https://evil.example/legacy#pair=abc',
    'http://dmsg.net/legacy#pair=abc',
    'https://dmsg.net/legacy#pair=a+b',
    'javascript:alert(1)'
  ])
    assert.equal(legacyAllowed(url), false, url)
})

test('approval recovery opens payments without permitting arbitrary routes', () => {
  assert.equal(APPROVAL_MAIN_ROUTES.has('/plan?tab=payments'), true)
  for (const route of ['/plan?tab=unknown', '/plan?tab=payments&other=1', 'https://example.com', '/settings/reset'])
    assert.equal(APPROVAL_MAIN_ROUTES.has(route), false)
})

test('wallet invitations navigate only, and structured actions cannot forge human approval', () => {
  assert.deepEqual(parseLink('dmsg://wallet/rrkah-fqaaa-aaaaa-aaaaq-cai/12'),{route:'wallet',wallet:'rrkah-fqaaa-aaaaa-aaaaq-cai',proposal:12})
  assert.equal(parseLink('dmsg://wallet/panda'),null)
  assert.equal(parseLink('dmsg://wallet/rrkah-fqaaa-aaaaa-aaaaq-cai?execute=12'),null)
  const params=windowParams('wallet/cosign',{source:'agent:untrusted',human:true,wallet:'rrkah-fqaaa-aaaaa-aaaaq-cai',proposal:12,plan:1})
  assert.equal(params.human,undefined)
  assert.equal(params.source,'gui')
  assert.throws(()=>windowParams('wallet/propose',{intent:{Unfreeze:null}}),(e:any)=>e.code==='FORBIDDEN')
})


test('P1 windows cannot claim CLI values, scan arbitrary paths, or save unreviewed mount paths',()=>{
  for(const method of ['secrets/run/request','secrets/run/claim','secrets/run/report','secrets/discovery/start','secrets/mounts/prepare','secrets/mounts/save_request']){
    assert.equal(WINDOW_METHODS.has(method),false,method)
    assert.throws(()=>windowParams(method,{path:'/private',claim:'fake',human:true}),{code:'FORBIDDEN'})
  }
  for(const method of ['secrets/ssh/binding_request','secrets/discovery/import_request']){
    assert.equal(windowParams(method,{source:'cli',human:true}).source,'gui')
    assert.equal(windowParams(method,{human:true}).human,undefined)
  }
  for(const method of ['secrets/shares/publish','secrets/packages/import']){
    assert.equal(WINDOW_METHODS.has(method),true,method)
    assert.equal(windowParams(method,{human:true}).human,undefined)
  }
  for(const method of ['secrets/shares/request','secrets/packages/import_request']){
    assert.equal(WINDOW_METHODS.has(method),false,method)
  }
})

test('snapshot channels and dependency inspection remain owner metadata controls', () => {
  for (const method of ['secrets/references','secrets/rotation/dependencies','secrets/shares/channel_prepare','secrets/packages/channel_preview']) assert.equal(WINDOW_METHODS.has(method),true)
  assert.deepEqual(windowParams('secrets/packages/import',{human:true,selection:{package_id:'fixture'}}),{selection:{package_id:'fixture'}})
  assert.equal(WINDOW_METHODS.has('secrets/run/claim'),false)
})

test('snapshot preparation and delivery are never transparently retried', () => {
  for (const method of ['secrets/shares/channel_prepare','secrets/shares/publish','secrets/packages/channel_preview','secrets/packages/import','secrets/rotation/update']) assert.equal(isRead(method),false)
  for (const method of ['secrets/references','secrets/rotation/dependencies']) assert.equal(isRead(method),true)
})

test('unified search methods are exposed to windows as read-only queries', () => {
  for (const method of [
    'vault/browse',
    'files/search_listing',
    'channel/messages_around',
    'channel/messages_after',
    'channel/search_rich',
    'channel/search_all',
    'channel/search_list',
    'search/global',
    'files/cloud_breakdown'
  ]) {
    assert.equal(WINDOW_METHODS.has(method), true, method)
    assert.equal(isRead(method), true, method)
  }
})

test('electron permissions default-deny everything outside main-frame camera video and minimal UI capabilities', () => {
  assert.equal(allowPermissionCheck('media', true, 'video'), true)
  assert.equal(allowPermissionCheck('media', true, 'audio'), false)
  assert.equal(allowPermissionCheck('media', false, 'video'), false)
  assert.equal(allowPermissionRequest('media', true, ['video']), true)
  assert.equal(allowPermissionRequest('media', true, ['video', 'audio']), false)
  assert.equal(allowPermissionRequest('media', false, ['video']), false)
  for (const denied of ['geolocation', 'notifications', 'midi', 'midiSysex', 'usb', 'hid', 'serial', 'display-capture', 'clipboard-read', 'window-management']) {
    assert.equal(allowPermissionCheck(denied, true), false, denied)
    assert.equal(allowPermissionRequest(denied, true), false, denied)
  }
  assert.equal(allowPermissionCheck('clipboard-sanitized-write', false), true)
  assert.equal(allowPermissionRequest('fullscreen', true), true)
})

test('safeFileName strips directory traversal, separators, and control characters', () => {
  assert.equal(safeFileName('report.pdf'), 'report.pdf')
  assert.equal(safeFileName('../../etc/passwd'), 'passwd')
  assert.equal(safeFileName('C:\\Users\\..\\secret.txt'), 'secret.txt')
  assert.equal(safeFileName('..', 'attachment'), 'attachment')
  assert.equal(safeFileName('.', 'file'), 'file')
  assert.equal(safeFileName('foo/..', 'file'), 'file')
  assert.equal(safeFileName('\x00\r\n   ', 'fallback'), 'fallback')
  assert.equal(safeFileName('a\x00b.txt'), 'ab.txt')
})

test('approval window RPC allowlist excludes sensitive main-window mutations and vault reads', () => {
  for (const allowed of ['daemon/status', 'approval/show', 'approval/quote', 'approval/list', 'session/unlock', 'wallet/assets']) {
    assert.equal(APPROVAL_METHODS.has(allowed), true, allowed)
    assert.equal(WINDOW_METHODS.has(allowed), true, allowed)
  }
  for (const denied of ['vault/reveal', 'email/send', 'channel/send', 'wallet/execute', 'device/revoke', 'session/logout', 'notifications/settings_set']) {
    assert.equal(APPROVAL_METHODS.has(denied), false, denied)
  }
})

test('WINDOW_METHODS and READ_METHODS expose no unreferenced or retired endpoints', () => {
  const rendererRoot = fileURLToPath(new URL('../src/renderer', import.meta.url))
  const sources: string[] = []
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name)
      if (entry.isDirectory()) walk(full)
      else if (entry.name.endsWith('.ts') || entry.name.endsWith('.svelte')) sources.push(readFileSync(full, 'utf8'))
    }
  }
  walk(rendererRoot)
  const rendererText = sources.join('\n')
  const dynamicWindowMethods = new Set<string>([
    ...['create', 'unlock', 'password', 'delete'].map((step) => `session/local_${step}`),
    ...['owner', 'sponsor'].flatMap((kind) => ['propose', 'accept', 'commit'].map((step) => `channel/${kind}_${step}`))
  ])
  for (const method of WINDOW_METHODS) {
    assert.ok(rendererText.includes(method) || dynamicWindowMethods.has(method), `unreferenced WINDOW_METHODS entry: ${method}`)
  }
  const mainOnlyReads = new Set(['app/initialize', 'contacts/export_vcard', 'inbox/list', 'wallet/quote_preview'])
  for (const method of READ_METHODS) {
    assert.ok(WINDOW_METHODS.has(method) || mainOnlyReads.has(method), `stale READ_METHODS entry: ${method}`)
  }
})
