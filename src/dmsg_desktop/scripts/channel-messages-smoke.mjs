// Real Electron renderer with synthetic channel data; never sends live messages.
import { _electron as electron } from 'playwright'
import electronPath from 'electron'
import { createServer } from 'node:http'
import { mkdtemp, mkdir, writeFile, readFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import assert from 'node:assert/strict'
import { WebSocketServer } from 'ws'

const account = '040g2081040g2081040g', peer = '0123456789abcdefghi0', id = '33'.repeat(32), token = 'channel-ui-fixture'
const calls = [], sockets = new Set()
let seq = 0, releaseSend, releaseSearch, releaseInvite
const status = () => ({ state: 'unlocked', session: 'fixture', account, device_id: '55'.repeat(32), approvals_waiting: 0, pending_sync: 0, background_online: false, fast_unlock: false, idle_lock_ms: 900000 })
const invitee = '040g2083040g2083040g'
const invitationId = '66'.repeat(32)
const makePacket = (target) => ({ format: 'dmsg-channel-invitation/1', channel: id, genesis: '44'.repeat(32), head: '77'.repeat(32), invitation: invitationId, account: target, name: '频道消息 · Conversation', expires_at: Date.now() + 86_400_000 })
const channel = { id, name: '频道消息 · Conversation', genesis: '44'.repeat(32), ledger: { channel_id: id, type: 'collaboration', owner: account, epoch: 1, status: 'active', members: Object.fromEntries([account, peer].map((account, index) => [account, { account, role: index ? 'member' : 'owner', joined_epoch: 1, can_rotate: !index, history: [] }])), invitations: {} }, invites: {}, message_cursor: 2, readable_epochs: [1] }
const row = (seq, account, text) => ({ seq, account, text, message_id: String(seq).padStart(64, '0'), digest: 'dd'.repeat(32), epoch: 1, created_at: Date.now(), stored_at: Date.now(), file: null })
const messages = [row(1, peer, '收到 👋 你好，欢迎加入频道。'), row(2, account, '测试消息 · My message')]
const previewAuthor = '040g2082040g2082040g'
channel.last = row(3, previewAuthor, 'List preview')
let previewName = 'Preview sender'
const png = `data:image/png;base64,${(await readFile('resources/icon.png')).toString('base64')}`
const emit = (type, data = {}) => { for (const socket of sockets) socket.send(JSON.stringify({ jsonrpc: '2.0', method: 'event', params: { seq: ++seq, type, data } })) }
const methods = {
  'app/initialize': () => ({ protocol: 'dmsg-app/1', status: status() }), 'app/activity': () => null,
  'session/status': status, 'daemon/status': status, 'session/accounts': () => [],
  'profile/display': () => ({ name: 'Me', avatar: null }), 'profile/show': () => null,
  'approval/list': () => [], 'legacy/channels': () => ({ channels: [], errors: [] }), 'legacy/list': () => [], 'legacy/pairs': () => [],
  'channel/list': () => [channel], 'channel/show': () => ({ ...channel, ledger: { ...channel.ledger } }),
  'channel/pq_status': () => ({ effective: true, total_recipients: 3, pq_recipients: 3 }),
  'channel/invite': async p => {
    await new Promise(resolve => { releaseInvite = resolve })
    const packet = makePacket(p.account)
    channel.ledger.invitations[invitationId] = { account: p.account, role: p.role ?? 'member', epoch: channel.ledger.epoch, expires_at: packet.expires_at }
    channel.invites[invitationId] = packet
    return packet
  },
  'qr/png': () => ({ qr: png }),
  'channel/message_page': () => ({ items: messages, has_more: false, next_before: null }),
  'channel/messages': p => messages.filter(m => m.seq > (p.after ?? 0)),
  'channel/search_rich': async p => {
    if (p.query === 'hold') await new Promise(resolve => { releaseSearch = resolve })
    return { hits: [{ channel: id, message: messages[0], snippet_spans: [{ text: 'example', matched: true }] }], has_more: false }
  },
  'channel/messages_around': p => ({ items: messages, anchor: p.seq, has_before: false, has_after: false }),
  'search/global': () => ({ vault: [{ id: 'fixture', kind: 'login', title: 'Synthetic login' }], channels: [], messages: [], letters: [], files: [] }),
  'vault/show': () => ({ id: 'fixture', item: { type: 'login', fields: [{ id: 'username', type: 'text', value: 'test' }] } }),
  'channel/sync': () => ({ through: messages.length, received: 0 }), 'channel/outbox': () => [],
  'channel/receipts': () => ({ latest_seq: messages.length, cursors: {} }),
  'channel/mark': () => channel, 'channel/draft': () => null,
  'channel/names': p => Object.fromEntries(p.accounts.map(a => [a, { name: a === account ? 'Me' : a === previewAuthor ? previewName : 'ICPanda', avatar_url: `https://avatar.example/${a}.png`, stale: false }])),
  'channel/avatar': () => ({ url: png }),
  'channel/queue': p => ({ message_id: p.message_id }),
  'channel/send': async p => { await new Promise(resolve => { releaseSend = resolve }); const message = { ...row(messages.length + 1, account, p.text), message_id: p.message_id }; messages.push(message); return { message, receipt: { seq: message.seq } } },
  'channel/hide': p => { const message = messages.find(m => m.seq === p.seq); message.hidden = p.hidden; return message },
  'notifications/context': () => null,
  'notifications/next': () => ({ plans: [], remove: [] }),
  'notifications/status': () => ({ counts: { action: 0, message: 0, security: 0, service: 0 }, badge: 0 })
}
const server = createServer((_, res) => res.writeHead(404).end()), wss = new WebSocketServer({ noServer: true })
server.on('upgrade', (req, socket, head) => {
  if (req.headers.authorization !== `Bearer ${token}`) return socket.destroy()
  wss.handleUpgrade(req, socket, head, ws => {
    sockets.add(ws); ws.on('close', () => sockets.delete(ws))
    ws.on('message', async bytes => {
      const m = JSON.parse(String(bytes)); calls.push(m)
      try { ws.send(JSON.stringify({ jsonrpc: '2.0', id: m.id, result: await methods[m.method]?.(m.params ?? {}) ?? null })) }
      catch { ws.send(JSON.stringify({ jsonrpc: '2.0', id: m.id, error: { code: -32000, message: 'Unavailable', data: { code: 'UNAVAILABLE' } } })) }
    })
  })
})
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
const profile = await mkdtemp(join(tmpdir(), 'dmsg-channel-ui-')), shots = resolve('test-results/channel-messages')
await mkdir(shots, { recursive: true }); await writeFile(join(profile, 'locale'), 'en'); await writeFile(join(profile, 'appearance'), 'light')
const app = await electron.launch({ executablePath: electronPath, colorScheme: null, args: [resolve('.')], env: { ...process.env, DMSG_DESKTOP_TEST: '1', DMSG_DESKTOP_USER_DATA: profile, DMSG_DESKTOP_DAEMON: `http://127.0.0.1:${server.address().port}`, DMSG_DESKTOP_TOKEN: token, DMSG_HOME: join(profile, 'home') } })
try {
  const main = await app.firstWindow(); main.setDefaultTimeout(15000)
  const failures = []; main.on('pageerror', error => failures.push(`${main.url()} ${error.stack}`))
  await main.getByTestId('channel-item').first().click()
  const pqBadge = main.getByTestId('channel-pq-status')
  await pqBadge.getByText('Post-quantum protected').waitFor()
  await main.getByTestId('channel-members-toggle').click()
  await main.getByTestId('channel-members').waitFor()
  assert.equal(await main.getByTestId('channel-members').getByTestId('channel-pq-status').count(), 0, 'PQ badge lives in the channel header rather than the members drawer')
  const pqCallsBefore = calls.filter(call => call.method === 'channel/pq_status').length
  emit('channel/changed')
  emit('sync/changed')
  await main.waitForTimeout(200)
  assert.equal(await pqBadge.count(), 1, 'same-channel refreshes keep PQ badge mounted without flickering')
  assert.equal(calls.filter(call => call.method === 'channel/pq_status').length, pqCallsBefore, 'same-channel sync/message refreshes do not refetch PQ status')
  // Device evidence changes independently of the ledger. A failed check must retire the badge and retry.
  const checkedAt = Date.now()
  methods['channel/pq_status'] = () => { throw new Error('Offline') }
  await main.clock.setSystemTime(new Date(checkedAt + 31_000))
  emit('channel/hint', { id })
  await pqBadge.waitFor({ state: 'detached' })
  methods['channel/pq_status'] = () => ({ effective: false, total_recipients: 5, pq_recipients: 3 })
  await main.clock.setSystemTime(new Date(checkedAt + 62_000))
  emit('channel/hint', { id })
  await pqBadge.getByText('Post-quantum: 3 / 5 devices').waitFor()
  let finishPq
  methods['channel/pq_status'] = () => new Promise(resolve => { finishPq = resolve })
  channel.ledger.epoch++
  emit('channel/changed')
  await pqBadge.waitFor({ state: 'detached' })
  for (let i = 0; !finishPq && i < 100; i++) await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(finishPq, 'the new epoch starts a protection check')
  channel.ledger.epoch++
  emit('channel/changed')
  await main.getByTestId('channel-epoch').filter({ hasText: 'Epoch 3' }).waitFor()
  methods['channel/pq_status'] = () => ({ effective: false, total_recipients: 6, pq_recipients: 3 })
  finishPq({ effective: true, total_recipients: 3, pq_recipients: 3 })
  await pqBadge.getByText('Post-quantum: 3 / 6 devices').waitFor()

  // Inviting shows clear busy feedback, prevents duplicate clicks, renders a QR code, and enlarges on click.
  const inviteInput = main.getByTestId('invite-account')
  const inviteSubmit = main.getByTestId('invite-submit')
  await inviteInput.fill(invitee)
  assert.ok(await inviteInput.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Enter', isComposing: true, bubbles: true, cancelable: true
  }))), 'IME confirmation must be left to the input method')
  await inviteInput.press('Enter')
  await main.waitForSelector('[data-testid="invite-submit"][aria-busy="true"]')
  assert.equal(await inviteSubmit.isDisabled(), true, 'invite button disables while request is in flight')
  assert.equal(await inviteInput.isDisabled(), true, 'invite input disables while request is in flight')
  for (let i = 0; !releaseInvite && i < 100; i++) await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(releaseInvite, 'invite reached daemon once')
  assert.equal(calls.filter(call => call.method === 'channel/invite').length, 1)
  await main.screenshot({ path: join(shots, 'invite-busy-light.png') })
  releaseInvite()
  emit('channel/changed')
  await main.getByTestId('channel-invitation-box').waitFor()
  await main.getByTestId('channel-invitation-qr').waitFor()
  assert.equal(calls.find(call => call.method === 'qr/png').params.text, await main.getByTestId('channel-invitation-link').inputValue())
  const thumbBox = await main.getByTestId('channel-invitation-qr').boundingBox()
  await main.screenshot({ path: join(shots, 'invite-qr-light.png') })
  await main.getByTestId('channel-invitation-qr').click()
  await main.getByTestId('qr-zoom-dialog').waitFor()
  const zoomBox = await main.getByTestId('qr-zoom-image').boundingBox()
  assert.ok(zoomBox.width > thumbBox.width * 1.5, `zoomed QR (${zoomBox.width}px) is substantially larger than thumbnail (${thumbBox.width}px)`)
  await main.screenshot({ path: join(shots, 'invite-qr-zoom-light.png'), animations: 'disabled' })
  await main.keyboard.press('Escape')
  await main.getByTestId('qr-zoom-dialog').waitFor({ state: 'detached' })
  await main.getByTestId('invitation-show-qr').first().click()
  await main.getByTestId('qr-zoom-dialog').waitFor()
  await main.getByTestId('qr-zoom-image').waitFor()
  await main.keyboard.press('Escape')
  await main.getByTestId('qr-zoom-dialog').waitFor({ state: 'detached' })
  await main.getByTestId('channel-members-toggle').click()
  await main.getByTestId('channel-search-toggle').click()
  const search = main.getByTestId('channel-search-query')
  await search.fill('hold')
  await main.waitForFunction(() => document.querySelector('[data-testid="channel-search-submit"]')?.disabled)
  for (let i = 0; !releaseSearch && i < 100; i++) await new Promise(resolve => setTimeout(resolve, 20))
  assert.ok(releaseSearch, 'the rich search request reached the daemon')
  await search.fill('')
  releaseSearch()
  await main.waitForTimeout(200)
  assert.equal(await main.getByTestId('channel-search-results').count(), 0)
  const previousText = messages[0].text
  messages[0].text = 'See https://example.test for details'
  await search.fill('example')
  await main.getByTestId('channel-search-results').getByRole('button').first().click()
  const link = main.locator('article[data-seq="1"]').getByTestId('message-link')
  assert.equal(await link.getAttribute('href'), 'https://example.test')
  assert.equal(await link.locator('mark').textContent(), 'example')
  messages[0].text = previousText
  await search.press('Escape')
  await main.locator('[data-seq="1"] img').waitFor()
  const own = main.locator('article[data-seq="2"]'), incoming = main.locator('article[data-seq="1"]')
  // One's own messages are bubbles at the end, without an avatar; others keep theirs at the start.
  const right = async locator => assert.ok(await locator.evaluate(el => { const content = el.firstElementChild.getBoundingClientRect(), row = el.getBoundingClientRect(); return !el.querySelector('img') && content.right > row.right - 24 && content.x > row.x + 40 }), 'own messages belong at the end')
  await right(own)
  assert.ok(await incoming.evaluate(el => el.querySelector('img').getBoundingClientRect().x < el.getBoundingClientRect().x + 50))
  const avatarReads = calls.filter(c => c.method === 'channel/avatar').length
  await main.evaluate(() => { location.hash = '/settings/appearance' }); await main.getByTestId('channel-messages').waitFor({ state: 'detached' })
  await main.evaluate(() => { location.hash = '/channels' }); await main.getByTestId('channel-item').first().click(); await main.locator('[data-seq="1"] img').waitFor()
  assert.equal(calls.filter(c => c.method === 'channel/avatar').length, avatarReads, 'reopening the channel reuses in-memory images')
  const preview = main.getByTestId('channel-preview')
  await preview.filter({ hasText: 'Preview sender: List preview' }).waitFor()
  previewName = 'Updated sender'
  emit('cache/changed', { kind: 'all' })
  await preview.filter({ hasText: 'Updated sender: List preview' }).waitFor({ timeout: 5000 })
  const draft = main.getByTestId('channel-text')
  await draft.fill('Pending message 发送中'); await draft.press('Enter')
  const pending = main.getByTestId('message-outgoing'); await pending.waitFor(); await right(pending)
  while (!releaseSend) await new Promise(resolve => setTimeout(resolve, 20))
  await main.screenshot({ path: join(shots, 'pending-light.png') })
  releaseSend(); await pending.waitFor({ state: 'detached' }); await right(main.locator('article[data-seq="3"]'))
  await main.evaluate(() => { Object.defineProperty(document, 'hasFocus', { configurable: true, value: () => true }) })
  const plan = { system_id: 'a'.repeat(64), delivery_id: 'b'.repeat(64), account, category: 'message', target: { kind: 'channel', id }, covered: [{ id: 'c'.repeat(64), version: '1', stage: 1 }], count: null, sound: false, in_app: true, update: false, attempted_at: Date.now() }
  emit('notifications/present', plan)
  await main.waitForTimeout(150); assert.equal(await main.getByTestId('notification-toast').count(), 0)
  emit('notifications/present', { ...plan, count: 1 })
  const notification = main.getByTestId('notification-toast')
  await notification.waitFor()
  const dismiss = notification.getByRole('button', { name: 'Dismiss' })
  await dismiss.focus()
  await main.waitForTimeout(6100)
  assert.ok(await notification.isVisible(), 'a focused notice must wait for keyboard interaction')
  await main.keyboard.press('Enter')
  await notification.waitFor({ state: 'detached' })
  const menu = async () => { await incoming.getByTestId('message-more').focus(); await main.keyboard.press('Enter') }
  // The one shared message menu toggles from the button that opened it: pressing it again closes it.
  // A person's press outlasts the menu's outside-press debounce, so the click lands after it.
  const replyItem = main.getByRole('menuitem', { name: 'Reply', exact: true })
  await menu()
  await replyItem.waitFor()
  await incoming.getByTestId('message-more').dispatchEvent('pointerdown')
  await main.waitForTimeout(60)
  await incoming.getByTestId('message-more').dispatchEvent('click')
  await replyItem.waitFor({ state: 'hidden', timeout: 5000 })
  // The shared menu follows the live row, even when a sync replaces it while the menu is open.
  await menu()
  await replyItem.waitFor()
  messages[0].retracted = true
  emit('channel/changed')
  await incoming.getByTestId('message-reply').waitFor({ state: 'detached' })
  assert.equal(await replyItem.count(), 0)
  assert.equal(await main.getByTestId('menu-copy').count(), 0)
  messages[0].unreadable = true
  emit('channel/changed')
  await incoming.getByTestId('message-unreadable').waitFor()
  await main.getByTestId('message-hide').waitFor({ state: 'hidden' })
  messages[0].retracted = messages[0].unreadable = false
  emit('channel/changed')
  await incoming.getByTestId('message-more').focus()
  await main.keyboard.press('ArrowDown')
  await replyItem.waitFor()
  await main.keyboard.press('Escape')
  await replyItem.waitFor({ state: 'hidden' })
  await main.waitForFunction(() => document.activeElement?.dataset.testid === 'message-more')
  await menu()
  await replyItem.click()
  await main.waitForFunction(() => document.activeElement?.dataset.testid === 'channel-text')
  await main.keyboard.press('Escape')
  await menu()
  for (const label of ['Reply', 'Copy', 'Hide on this device']) await main.getByRole('menuitem', { name: label, exact: true }).waitFor()
  assert.equal(await main.getByTestId('message-report').count(), 0)
  assert.equal(await main.getByTestId('message-block').count(), 0)
  await main.getByTestId('message-hide').click()
  await main.getByTestId('message-hidden').getByRole('button', { name: 'Show', exact: true }).click()
  await incoming.waitFor()
  messages[1].text = '很长的消息，验证自动换行与窄窗口。 A long message that should wrap naturally. '.repeat(9); emit('channel/changed')
  for (const locale of ['zh', 'de', 'ar']) {
    await main.evaluate(locale => window.dmsg.setLocale(locale), locale)
    await main.waitForFunction(locale => document.documentElement.lang === (locale === 'zh' ? 'zh-Hans' : locale), locale)
    for (const theme of ['light', 'dark']) {
      await main.evaluate(theme => window.dmsg.setAppearance(theme), theme)
      await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(760, 540))
      await main.waitForFunction(dark => matchMedia('(prefers-color-scheme: dark)').matches === dark, theme === 'dark')
      await main.keyboard.press(process.platform === 'darwin' ? 'Meta+k' : 'Control+k')
      const palette = main.getByTestId('palette')
      const input = palette.getByTestId('palette-input')
      await input.fill('#Synthetic')
      await palette.getByTestId('palette-more').waitFor()
      await input.press(locale === 'ar' ? 'ArrowLeft' : 'ArrowRight')
      await palette.getByTestId('palette-back').waitFor()
      await palette.getByRole('option').nth(1).waitFor()
      await main.screenshot({ path: join(shots, `palette-${locale}-${theme}.png`) })
      await input.press('Escape')
      await input.press('Escape')
      await palette.waitFor({ state: 'hidden' })
      const members = main.getByTestId('channel-members')
      if (!await members.isVisible()) await main.getByTestId('channel-members-toggle').click()
      await inviteInput.scrollIntoViewIfNeeded()
      assert.ok(await members.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'invite form fits the member drawer')
      await main.screenshot({ path: join(shots, `invite-${locale}-${theme}-narrow.png`) })
      await members.getByRole('button').first().click()
      await right(own)
      assert.ok(await main.getByTestId('channel-messages').evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'timeline fits the minimum window')
      await main.screenshot({ path: join(shots, `${locale}-${theme}-narrow.png`) })
      await menu()
      assert.equal(await main.getByTestId('message-report').count(), 0)
      assert.equal(await main.getByTestId('message-block').count(), 0)
      await main.getByTestId('message-hide').waitFor()
      await main.screenshot({ path: join(shots, `${locale}-${theme}-menu.png`), animations: 'disabled' })
      await main.keyboard.press('Escape')
      await main.getByTestId('message-hide').waitFor({ state: 'hidden' })
    }
  }
  messages[0].unreadable = true
  emit('channel/changed')
  await main.getByTestId('message-unreadable').locator('time').waitFor()
  const beforeNames = calls.filter(call => call.method === 'channel/names').length
  await main.getByTestId('channel-messages').evaluate(el => { el.scrollTop = el.scrollHeight })
  messages.push(...Array.from({ length: 60 }, (_, i) => row(4 + i, `${(i + 1).toString(16).padStart(19, '0')}0`, `Participant ${i + 1}`)))
  emit('channel/changed')
  await main.locator('article[data-seq="63"]').scrollIntoViewIfNeeded()
  await main.waitForTimeout(300)
  const requested = new Set(calls.filter(call => call.method === 'channel/names').slice(beforeNames).flatMap(call => call.params.accounts))
  assert.ok(requested.size > 0 && requested.size < 20, `only visible authors should be fetched, got ${requested.size}/60`)
  const clock = Date.now()
  const nameReads = () => calls.filter(call => call.method === 'channel/names')
  const profileReads = () => calls.filter(call => call.method === 'profile/display').length
  const focusAt = async elapsed => {
    await main.clock.setFixedTime(new Date(clock + elapsed))
    await main.evaluate(() => window.dispatchEvent(new Event('focus')))
    await main.waitForTimeout(150)
  }
  const minute = 60_000
  const beforeFocus = nameReads().length, beforeProfile = profileReads()
  await focusAt(minute)
  assert.equal(nameReads().length, beforeFocus)
  assert.equal(profileReads(), beforeProfile)

  const timeline = main.getByTestId('channel-messages')
  await timeline.evaluate(el => { el.scrollTop = 0 })
  await main.waitForTimeout(200)
  const beforeRefresh = nameReads().length
  await focusAt(11 * minute)
  const refreshed = new Set(nameReads().slice(beforeRefresh).flatMap(call => call.params.accounts))
  assert.ok(refreshed.size > 0 && refreshed.size < 20)
  assert.ok([...requested].some(account => !refreshed.has(account)), 'previously visible authors are not swept into the new batch')
  const freshCount = nameReads().length
  await focusAt(11 * minute + 1)
  assert.equal(nameReads().length, freshCount)
  await main.evaluate(() => { location.hash = '/settings/appearance' })
  await timeline.waitFor({ state: 'detached' })
  await focusAt(22 * minute)
  assert.equal(nameReads().length, freshCount, 'a different page does not refresh past participants')
  assert.deepEqual(failures, [])
  console.log(`Channel Electron checks passed; screenshots: ${shots}`)
} catch (error) {
  const page = await app.firstWindow()
  await page.screenshot({ path: join(shots, 'failure.png') })
  console.log('Recent calls:', calls.slice(-15).map(call => call.method))
  throw error
} finally { await app.close(); for (const socket of sockets) socket.terminate(); wss.close(); await new Promise(resolve => server.close(resolve)) }
