// The built Electron UI with synthetic vault data and intercepted clipboards.
// No real account, secret, system clipboard, website or OS prompt is touched.
import assert from 'node:assert/strict'
import { writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { browseVault, formMatrix, launchMockDesktop, waitFor } from './lib/harness.mjs'

const account = '040g2081040g2081040g', token = 'vault-detail-fixture', itemId = '44'.repeat(32)
const SECRET = 'SYNTHETIC-KEY-ONLY\n' + 'ABCD0123456789'.repeat(18) + '\nEND-SYNTHETIC-KEY'
const LONG = Array.from({ length: 24 }, (_, i) => `${i + 1}. Synthetic recovery instruction — keep the complete value readable.`).join('\n')
let locked = true, login = null, holdReveal = false, releaseReveal, rejectReveal = false, nextOtp, emit = () => {}
const status = () => ({ state: locked ? 'locked' : 'unlocked', account, device_id: '55'.repeat(32), principal: login?.principal ?? null, login_expires_at: login?.expiresAt ?? null, approvals_waiting: 0, pending_sync: 0, background_online: false, fast_unlock: true, idle_lock_ms: 900000 })
const field = (id, type, value, label = '', section = '') => ({ id, type, value, label, section })
const entry = (id, title, fields, type = 'login', tags = []) => ({ id, revision: '66'.repeat(32), synced: true, deleted: false, item: { type, title, tags, notes: '', files: [], favorite: false, createdAt: Date.now(), updatedAt: Date.now(), fields } })
const entries = [
  entry(itemId, 'Apple · 工作账户', [field('username', 'text', 'person@example.test'), field('password', 'concealed', '********'), field('otp', 'otp', '********'), field('url', 'url', 'https://account.example.test/settings/security'), field('empty', 'text', ''), field('recovery', 'text', LONG, '恢复说明 · Recovery instructions', 'Account recovery')]),
  entry('77'.repeat(32), 'Second fixture', [field('username', 'text', 'second@example.test')]),
  entry('88'.repeat(32), 'Managed fixture', [field('private_key', 'concealed', '********')], 'key', ['dmsg-test'])
]
// Every change makes a new version, as in the daemon.
let version = 0
const change = changes => {
  entries[0] = { ...entries[0], revision: String(++version).padStart(64, 'a'), item: { ...entries[0].item, ...changes, updatedAt: Date.now() } }
  emit('vault/changed')
  return entries[0]
}
const methods = {
  'app/initialize': () => ({ protocol: 'dmsg-app/1', status: status() }),
  'app/activity': () => null, 'daemon/status': status, 'session/status': status,
  'session/accounts': () => [{ account, bound: true, current: true, fast_unlock: true, login_unlocked_at: Date.now() - 90 * 86400000 }],
  'session/unlock': p => { assert.equal(p.fast, true); locked = false; emit('session/changed'); return status() },
  'profile/show': () => null, 'profile/pending': () => null,
  'account/security': () => { throw Error('AUTH_REQUIRED') },
  'approval/list': () => [], 'attest/history': () => [], 'channel/list': () => [],
  'agent/ids': () => ({ agents: [] }), 'grants/list': () => [],
  'vault/templates': () => ({ types: ['login', 'key'], templates: {} }),
  'vault/list': p => p.trash ? [] : entries,
  'vault/show': p => entries.find(e => e.id === p.id),
  'vault/health': () => [], 'vault/conflicts': () => [],
  'vault/history': () => [{ revision: '11'.repeat(32), at: Date.now() - 60000, device: '55'.repeat(32), current: false, synced: true }],
  // A hidden field sent without a value keeps the one it has.
  'vault/edit': ({ changes }) => change(changes.fields ? { ...changes, fields: changes.fields.map(f => ({ ...entries[0].item.fields.find(kept => kept.id === f.id), ...f })) } : changes),
  'vault/reveal': async p => {
    if (holdReveal) await new Promise(resolve => { releaseReveal = resolve })
    if (rejectReveal) throw Error('LOCKED')
    return { type: p.field === 'otp' ? 'otp' : 'concealed', field: p.field, value: p.field === 'otp' ? 'SYNTHETIC-SEED' : SECRET }
  },
  'vault/otp': async () => {
    const answer = nextOtp ?? { code: '123456', remaining_ms: 30000 }
    nextOtp = undefined
    if (answer.delay) await new Promise(resolve => setTimeout(resolve, answer.delay))
    if (answer.error) throw Error(answer.error)
    return { period_ms: 30000, remaining_ms: answer.remaining_ms, code: answer.code }
  },
  'secrets/ref': p => ({ uri: `dmsg-secret://${account}/${p.item_id}/${p.field_id}` })
}
const session = await launchMockDesktop({
  methods, token, prefix: 'dmsg-vault-detail-', shotsDir: 'test-results/vault-detail'
})
const { app, main, shots, calls, pageErrors: errors, close } = session
emit = (type, data = {}) => session.emit(type, data)
try {
  await main.getByTestId('sidebar-toggle').waitFor()
  // Rust covers the 90-day hardware key; this fixture covers the desktop
  // handoff and copy flow with no restored II authorization.
  await main.evaluate(() => { location.hash = '/vault' })
  await main.getByTestId('locked-step').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('vault-list').waitFor()
  assert.equal(calls.filter(c => c.method === 'session/unlock').length, 1)
  assert.equal(calls.filter(c => c.method === 'session/login').length, 0)
  await app.evaluate(({ BrowserWindow, clipboard, shell, Menu }) => {
    Object.assign(globalThis, { testClipboard: '', testOpened: [], testTextMenus: [] })
    for (const window of BrowserWindow.getAllWindows()) window.webContents.setBackgroundThrottling(false)
    clipboard.writeText = async text => { globalThis.testClipboard = text }
    clipboard.write = async items => { globalThis.testClipboardTypes = items[0].types; globalThis.testClipboard = await (await items[0].getType('text/plain')).text() }
    clipboard.readText = async () => globalThis.testClipboard
    clipboard.clear = () => { globalThis.testClipboard = '' }
    shell.openExternal = async url => { globalThis.testOpened.push(url) }
    const build = Menu.buildFromTemplate
    Menu.buildFromTemplate = template => {
      const menu = build(template)
      menu.popup = () => { globalThis.testTextMenus.push(template.map(item => item.role ?? item.label)) }
      return menu
    }
  })
  await main.evaluate(() => {
    Object.assign(window, { testClipboard: '', rejectCopy: false })
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async text => { if (window.rejectCopy) throw Error('copy rejected'); window.testClipboard = text } } })
  })
  const browser = await app.browserWindow(main)
  const row = id => main.locator(`[data-testid="vault-field"][data-field="${id}"]`)
  const dialog = main.getByTestId('vault-field-viewer')
  const select = async (index = 0) => {
    await main.evaluate(() => { location.hash = '/vault' })
    await main.getByTestId('vault-list').getByText(entries[index].item.title, { exact: true }).click()
    await main.waitForFunction(title => document.querySelector('[data-testid="vault-item-title"]')?.textContent === title, entries[index].item.title)
  }
  const openMenu = async id => {
    await main.waitForFunction(() => !document.querySelector('[data-testid="vault-field-menu-content"][data-state="closed"]'))
    await row(id).getByTestId('vault-field-menu').click()
    await main.getByTestId('vault-field-menu-content').waitFor()
  }
  const view = async id => { await openMenu(id); await main.getByTestId('vault-field-view').click(); await dialog.waitFor() }
  const closeViewer = async id => {
    await main.keyboard.press('Escape')
    await dialog.waitFor({ state: 'detached' })
    await main.waitForFunction(id => document.activeElement === document.querySelector(`[data-testid="vault-field"][data-field="${id}"] [data-testid="vault-field-menu"]`), id)
  }
  const fits = async () => {
    assert.deepEqual(await main.evaluate(() => [...document.querySelectorAll('[data-testid="vault-inspector"], [data-testid="vault-field"], [data-testid="vault-field-viewer"], [data-testid="vault-field-menu-content"]')].filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.getAttribute('data-testid'))), [], 'fields and overlays fit horizontally')
    assert.equal(await main.getByTestId('vault-search').evaluate(el => { const pane = el.closest('section').getBoundingClientRect(), input = el.getBoundingClientRect(); return input.left >= pane.left && input.right <= pane.right }), true, 'long search translations fit the list pane')
    assert.equal(await dialog.evaluateAll(elements => elements.every(el => { const r = el.getBoundingClientRect(); return r.left >= -1 && r.right <= innerWidth + 1 && r.top >= -1 && r.bottom <= innerHeight + 1 })), true, 'the entire dialog stays in the viewport')
  }
  const screenshot = async name => {
    await main.locator('[role="status"] button').evaluateAll(buttons => buttons.forEach(button => button.click()))
    await main.locator('[data-testid="vault-inspector"], [role="dialog"], [role="menu"]').evaluateAll(elements => Promise.all(elements.flatMap(el => el.getAnimations({ subtree: true })).filter(a => a.animationName !== 'drain' && Number.isFinite(a.effect?.getComputedTiming().endTime)).map(a => a.finished.catch(() => {}))))
    await fits()
    await main.screenshot({ path: join(shots, name) })
  }
  await select()
  // A failed detail read must be retryable even if the list never changes.
  const readItem = methods['vault/show']
  methods['vault/show'] = p => {
    if (p.id === entries[1].id) throw Error('UNAVAILABLE')
    return readItem(p)
  }
  await main.locator(`[data-id="${entries[1].id}"]`).click()
  const retry = main.getByTestId('vault-detail-error').getByRole('button')
  await retry.waitFor()
  assert.equal(await main.getByTestId('vault-detail-loading').count(), 0)
  await formMatrix(app, main, shots, 'vault-detail-error', '[data-testid="vault-detail-error"]')
  methods['vault/show'] = readItem
  await retry.focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('vault-item-title').getByText('Second fixture', { exact: true }).waitFor()
  await select()
  assert.equal(await row('empty').count(), 0)
  await row('username').getByTestId('vault-field-value').click()
  assert.equal(await main.evaluate(() => window.testClipboard), '', 'desktop values remain selectable without copying on click')
  await row('username').getByTestId('copy-field-value').click()
  await main.waitForFunction(() => window.testClipboard === 'person@example.test')
  assert.equal(await row('username').getByTestId('copy-field-value').getAttribute('data-copied'), 'true')
  await main.getByText('Field value copied', { exact: true }).first().waitFor()
  await openMenu('username')
  await main.getByTestId('vault-copy-field-reference').click()
  await main.waitForFunction(uri => window.testClipboard === uri, `dmsg-secret://${account}/${itemId}/username`)
  await main.getByText('Field reference copied', { exact: true }).first().waitFor()
  await main.evaluate(() => { window.rejectCopy = true; window.testClipboard = 'preserve' })
  await row('url').getByTestId('copy-field-value').click()
  await waitFor(async () => (await row('url').getByTestId('copy-field-value').getAttribute('aria-busy')) === 'false')
  assert.equal(await row('url').getByTestId('copy-field-value').getAttribute('data-copied'), 'false')
  assert.equal(await main.evaluate(() => window.testClipboard), 'preserve')
  await main.evaluate(() => { window.rejectCopy = false })

  // The same actions work via right click; selected text retains the OS copy menu.
  await row('username').getByTestId('vault-field-value').click({ button: 'right' })
  await main.getByTestId('vault-field-context-menu').waitFor()
  assert.equal(await main.getByTestId('vault-field-context-menu').getByTestId('vault-copy-field-reference').count(), 1)
  await main.keyboard.press('Escape')
  await main.getByTestId('vault-field-context-menu').waitFor({ state: 'detached' })
  await row('username').getByTestId('vault-field-value').evaluate(el => { const range = document.createRange(); range.selectNodeContents(el); const selection = window.getSelection(); selection.removeAllRanges(); selection.addRange(range) })
  await row('username').getByTestId('vault-field-value').click({ button: 'right' })
  await waitFor(async () => (await app.evaluate(() => globalThis.testTextMenus.length)) > 0)
  await main.getByTestId('vault-field-context-menu').waitFor({ state: 'detached' })
  await main.evaluate(() => window.getSelection()?.removeAllRanges())

  // Keyboard navigation enters the modal and returns to the exact field trigger.
  await row('username').getByTestId('vault-field-menu').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('vault-field-menu-content').waitFor()
  await main.keyboard.press('ArrowDown')
  await main.keyboard.press('Enter')
  await dialog.waitFor()
  assert.equal(await dialog.getByTestId('vault-large-value').innerText(), 'person@example.test')
  await main.keyboard.press('Tab')
  assert.equal(await main.evaluate(() => !!document.activeElement?.closest('[data-testid="vault-field-viewer"]')), true)
  await closeViewer('username')
  await view('recovery')
  assert.equal(await dialog.getByTestId('vault-large-value').innerText(), LONG)
  assert.equal(await dialog.getByTestId('vault-large-value').evaluate(el => el.parentElement.scrollHeight > el.parentElement.clientHeight), true)
  await dialog.getByTestId('vault-large-copy').click()
  await main.waitForFunction(value => window.testClipboard === value, LONG)
  const copiedNotice = main.locator('[aria-live="polite"]').getByText('Field value copied', { exact: true }).last()
  await copiedNotice.waitFor()
  assert.equal(await copiedNotice.evaluate(el => { const r = el.getBoundingClientRect(); return el === document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) }), true, 'a notice stays readable above the open dialog')
  await closeViewer('recovery')
  await openMenu('url')
  await main.getByTestId('vault-field-website').click()
  await waitFor(async () => (await app.evaluate(() => globalThis.testOpened.length)) === 1)
  assert.deepEqual(await app.evaluate(() => globalThis.testOpened), [entries[0].item.fields.find(f => f.id === 'url').value])

  // Secret copies never reveal plaintext in the renderer; large viewing shares consent and lifetime.
  await row('password').getByTestId('copy-secret').click()
  await waitFor(async () => (await app.evaluate(() => globalThis.testClipboard)) === SECRET)
  assert.equal(calls.filter(c => c.method === 'session/login').length, 0, 'copying a local password never starts II login')
  assert.equal(await row('password').getByTestId('vault-secret').getAttribute('data-shown'), 'false')
  if (process.platform === 'darwin') assert.ok((await app.evaluate(() => globalThis.testClipboardTypes)).some(type => type.includes('org.nspasteboard.ConcealedType')))
  const revealCount = () => calls.filter(c => c.method === 'vault/reveal').length
  let before = revealCount()
  await view('password')
  assert.equal(await dialog.getByTestId('vault-large-value').getAttribute('data-shown'), 'false')
  assert.equal(revealCount(), before)
  await dialog.getByTestId('reveal-secret').click()
  assert.equal(revealCount(), before)
  await dialog.getByTestId('reveal-secret').click()
  await main.waitForFunction(value => document.querySelector('[data-testid="vault-large-value"]')?.textContent === value, SECRET)
  await closeViewer('password')
  assert.equal(await row('password').getByTestId('vault-secret').getAttribute('data-shown'), 'false')

  // A copy that finishes after its viewer closed still reports what the clipboard holds.
  await main.locator('[role="status"] button').evaluateAll(buttons => buttons.forEach(button => button.click()))
  await view('password')
  holdReveal = true; releaseReveal = undefined
  await dialog.getByTestId('vault-large-copy').click()
  await waitFor(() => !!releaseReveal)
  await closeViewer('password')
  releaseReveal(); holdReveal = false
  await main.getByTestId('secret-copied').waitFor()

  await main.clock.install()
  await row('password').getByTestId('reveal-secret').click()
  await row('password').getByTestId('reveal-secret').click()
  await main.waitForSelector('[data-testid="vault-secret"][data-shown="true"]')
  before = revealCount()
  await main.clock.fastForward(55000)
  await view('password')
  assert.equal(await dialog.getByTestId('vault-large-value').innerText(), SECRET)
  assert.equal(revealCount(), before, 'opening an already shown value does not reveal again')
  emit('sync/changed')
  await main.waitForTimeout(100)
  assert.equal(await dialog.getByTestId('vault-large-value').getAttribute('data-shown'), 'true')
  await main.clock.fastForward(5100)
  await main.waitForSelector('[data-testid="vault-large-value"][data-shown="false"]')
  await closeViewer('password')

  rejectReveal = true
  await view('password')
  await dialog.getByTestId('reveal-secret').click()
  await dialog.getByTestId('reveal-secret').click()
  await dialog.locator('[role="alert"]').waitFor()
  rejectReveal = false
  await dialog.getByTestId('reveal-secret').click()
  await dialog.getByTestId('reveal-secret').click()
  await main.waitForSelector('[data-testid="vault-large-value"][data-shown="true"]')
  await closeViewer('password')

  // A failure belongs to the attempt that saw it and does not wait in a later view.
  rejectReveal = true
  await row('password').getByTestId('reveal-secret').click()
  await row('password').getByTestId('reveal-secret').click()
  await view('password') // its menu stays disabled until that reveal has failed
  assert.equal(await dialog.locator('[role="alert"]').count(), 0, 'a failure in the row stays out of the viewer')
  await dialog.getByTestId('reveal-secret').click()
  await dialog.getByTestId('reveal-secret').click()
  await dialog.locator('[role="alert"]').waitFor()
  rejectReveal = false
  await closeViewer('password')
  await view('password')
  assert.equal(await dialog.locator('[role="alert"]').count(), 0, 'closing the viewer clears its failure')
  await closeViewer('password')
  for (const exit of ['close', 'revision', 'navigation', 'lock']) {
    await select()
    await view('password')
    holdReveal = true; releaseReveal = undefined
    await dialog.getByTestId('reveal-secret').click()
    await dialog.getByTestId('reveal-secret').click()
    await waitFor(() => !!releaseReveal)
    if (exit === 'close') await closeViewer('password')
    if (exit === 'revision') { entries[0].revision = 'aa'.repeat(32); emit('vault/changed'); await dialog.waitFor({ state: 'detached' }) }
    if (exit === 'navigation') { await main.evaluate(() => { location.hash = '/channels' }); await dialog.waitFor({ state: 'detached' }) }
    if (exit === 'lock') { locked = true; emit('session/changed', status()); await dialog.waitFor({ state: 'detached' }) }
    releaseReveal(); holdReveal = false
    await main.waitForTimeout(100)
    assert.equal(await main.getByTestId('vault-large-value').count(), 0)
    assert.equal(await main.locator('[data-testid="vault-secret"][data-shown="true"]').count(), 0)
    if (locked) { locked = false; emit('session/changed', status()) }
  }

  // Historical secrets stay read-only; managed fields retain desktop read/copy policy.
  await select()
  if (!(await main.getByTestId('vault-revision').isVisible())) await main.getByTestId('vault-technical').locator('button').first().click()
  await main.getByTestId('vault-revision').click()
  await main.getByTestId('vault-version').click()
  const history = main.getByTestId('vault-version-detail')
  await history.getByTestId('vault-field-menu').click()
  assert.equal(await main.getByTestId('vault-field-copy').count(), 0)
  assert.equal(await main.getByTestId('vault-copy-field-reference').count(), 0)
  await main.getByTestId('vault-field-view').click()
  assert.equal(await dialog.getByTestId('vault-large-copy').count(), 0)
  await main.keyboard.press('Escape')
  await select(2)
  assert.equal(await main.getByTestId('vault-edit-open').count(), 0)
  assert.equal(await row('private_key').getByTestId('copy-secret').count(), 1)
  await openMenu('private_key')
  assert.equal(await main.getByTestId('vault-copy-field-reference').count(), 0)
  await main.keyboard.press('Escape')

  // Main-process OTP copies expire with the code, even when an RPC was slow.
  await select(1) // no background OTP request can consume a fixture response
  nextOtp = { code: '654321', remaining_ms: 900, delay: 150 }
  const copied = await main.evaluate(id => window.dmsg.copySecret(id, 'otp', null), itemId)
  assert.ok(copied.clear_after_ms > 0 && copied.clear_after_ms <= 750, JSON.stringify(copied))
  assert.equal(await app.evaluate(() => globalThis.testClipboard), '654321')
  await waitFor(async () => (await app.evaluate(() => globalThis.testClipboard)) === '')
  nextOtp = { code: '654321', remaining_ms: 700 }
  await main.evaluate(id => window.dmsg.copySecret(id, 'otp', null), itemId)
  await app.evaluate(() => { globalThis.testClipboard = 'a later user copy' })
  await main.waitForTimeout(800)
  assert.equal(await app.evaluate(() => globalThis.testClipboard), 'a later user copy')
  // A code that expired on the way gives way to the next one; it never reaches the clipboard.
  nextOtp = { code: 'expired', remaining_ms: 50, delay: 150 }
  const renewed = await main.evaluate(id => window.dmsg.copySecret(id, 'otp', null), itemId)
  assert.ok(renewed.clear_after_ms > 1000, JSON.stringify(renewed))
  assert.equal(await app.evaluate(() => globalThis.testClipboard), '123456')

  // Live large codes refresh; a failed fetch can be retried in the field.
  nextOtp = { error: 'UNAVAILABLE' }
  await select()
  await row('otp').getByRole('button', { name: 'Retry', exact: true }).click()
  await row('otp').getByTestId('vault-otp-code').waitFor()
  await view('otp')
  assert.equal(await dialog.getByTestId('vault-large-value').innerText(), '123 456')
  nextOtp = { code: '789012', remaining_ms: 30000 }
  await main.clock.fastForward(30100)
  await main.waitForFunction(() => document.querySelector('[data-testid="vault-large-value"]')?.textContent === '789 012')
  await closeViewer('otp')

  // A refresh keeps the copy action and its keyboard focus; the old code is not shown past its time.
  const otpFocus = () => main.evaluate(() => document.activeElement?.getAttribute('data-testid'))
  await row('otp').getByTestId('copy-otp').focus()
  nextOtp = { code: '345678', remaining_ms: 30000, delay: 400 }
  await main.clock.fastForward(30100)
  await main.waitForFunction(() => document.querySelector('[data-testid="vault-otp-code"]')?.textContent === '••• •••')
  assert.equal(await otpFocus(), 'copy-otp')
  await main.waitForFunction(() => document.querySelector('[data-testid="vault-otp-code"]')?.textContent === '345 678')
  assert.equal(await otpFocus(), 'copy-otp')

  await main.getByTestId('vault-more').click()
  await main.getByTestId('vault-star').click()
  await waitFor(() => entries[0].item.favorite)
  assert.equal(await main.getByTestId('vault-inspector').locator('header').getByTestId('vault-star').count(), 0)
  await main.getByTestId('vault-inspector').locator('header').getByRole('img', { name: 'Starred', exact: true }).waitFor()

  // An II login that expires while the account stays unlocked changes no session state;
  // the account menu checks the expiry as it opens and describes the login item.
  const statusReads = () => calls.filter(c => c.method === 'daemon/status').length
  const resync = async () => { const reads = statusReads(); emit('resync'); await waitFor(() => statusReads() > reads) }
  login = { principal: 'aaaaa-aa', expiresAt: await main.evaluate(() => Date.now() + 60000) }
  await resync()
  await main.getByTestId('account-switcher').click()
  await main.getByTestId('account-login').waitFor()
  assert.equal(await main.getByTestId('account-login-hint').count(), 0)
  assert.equal(await main.getByTestId('account-login').getAttribute('aria-describedby'), null)
  assert.equal(await main.getByTestId('account-login').innerText(), 'Log in with another identity')
  await main.keyboard.press('Escape')
  await main.getByTestId('account-menu').waitFor({ state: 'detached' })
  await main.clock.fastForward(61000)
  await main.getByTestId('account-switcher').click()
  await main.getByTestId('account-login-hint').waitFor()
  assert.equal(await main.getByTestId('account-login').getAttribute('aria-describedby'), 'account-login-hint')
  assert.equal(await main.getByTestId('account-login').innerText(), 'Log in with Internet Identity')
  await main.keyboard.press('Escape')
  await main.getByTestId('account-menu').waitFor({ state: 'detached' })
  login = null
  await resync()

  // Screenshot matrix includes Chinese, a longer translation, RTL and the minimum window.
  const edit = main.getByTestId('vault-edit-open')
  const save = main.getByTestId('vault-inspector').locator('header').getByTestId('vault-save')
  const title = main.getByTestId('vault-title')
  const notes = main.getByTestId('vault-notes')
  for (const [lang, theme, width, height] of [['zh', 'light', 1180, 760], ['zh', 'light', 760, 540], ['zh', 'dark', 760, 540], ['de', 'light', 760, 540], ['de', 'dark', 760, 540], ['ar', 'light', 760, 540], ['ar', 'dark', 760, 540]]) {
    await main.evaluate(async ([lang, theme]) => { await window.dmsg.setLocale(lang); await window.dmsg.setAppearance(theme) }, [lang, theme])
    await main.waitForFunction(([lang, theme]) => document.documentElement.lang === (lang === 'zh' ? 'zh-Hans' : lang) && matchMedia('(prefers-color-scheme: dark)').matches === (theme === 'dark'), [lang, theme])
    await browser.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
    await row('username').scrollIntoViewIfNeeded()
    await main.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur())
    await main.mouse.move(10, 10)
    await screenshot(`vault-${lang}-${theme}-${width}.png`)
    await edit.press('Enter')
    await title.waitFor()
    assert.equal(await title.evaluate(el => el === document.activeElement), true)
    assert.equal(await save.isDisabled(), true)
    const headerPosition = await save.boundingBox()
    await notes.fill('Fixture note')
    await main.getByTestId('attach-file').scrollIntoViewIfNeeded()
    assert.equal(await title.evaluate(el => el.getBoundingClientRect().bottom <= el.closest('section').querySelector('header').getBoundingClientRect().bottom), true, 'the title has scrolled out of view')
    assert.deepEqual(await save.boundingBox(), headerPosition, 'Save stays in the header while editing the last fields')
    assert.equal(await save.isEnabled(), true)
    await screenshot(`edit-${lang}-${theme}-${width}.png`)
    await notes.fill('')
    await notes.press('Escape')
    await edit.waitFor()
    await main.getByTestId('account-switcher').click()
    await main.getByTestId('account-login-hint').waitFor()
    assert.equal(await main.getByTestId('account-menu').evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
    await main.getByTestId('account-login').focus()
    await main.screenshot({ path: join(shots, `local-login-${lang}-${theme}-${width}.png`), animations: 'disabled' })
    await main.keyboard.press('Escape')
    await main.getByTestId('account-menu').waitFor({ state: 'detached' })
    await main.evaluate(() => { location.hash = '/settings/security' })
    await main.getByTestId('fast-unlock').scrollIntoViewIfNeeded()
    assert.equal(await main.getByTestId('fast-unlock').evaluate(el => el.scrollWidth <= el.clientWidth + 1), true)
    await main.screenshot({ path: join(shots, `local-unlock-settings-${lang}-${theme}-${width}.png`), animations: 'disabled' })
    await select()
    await openMenu('password')
    await screenshot(`menu-${lang}-${theme}-${width}.png`)
    await main.getByTestId('vault-field-view').click()
    await dialog.waitFor()
    assert.equal(await dialog.getByTestId('vault-large-value').evaluate(el => getComputedStyle(el).textAlign), 'left', 'multi-line LTR values keep their line starts in every language')
    await dialog.getByTestId('reveal-secret').click()
    await screenshot(`viewer-${lang}-${theme}-${width}.png`)
    await closeViewer('password')
  }
  await browser.evaluate(window => { window.setContentSize(1180, 760); window.webContents.setZoomFactor(2) })
  await main.waitForFunction(() => innerWidth <= 592 && innerHeight <= 382)
  await view('recovery')
  await dialog.evaluate(el => Promise.all(el.getAnimations({ subtree: true }).map(animation => animation.finished.catch(() => {}))))
  assert.equal(await dialog.getByTestId('vault-large-value').evaluate(el => getComputedStyle(el).direction), 'ltr', 'English field content retains its punctuation order in an RTL interface')
  await fits()
  await main.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))
  const zoomCapture = await browser.evaluate(async window => (await window.webContents.capturePage()).toPNG().toString('base64'))
  await writeFile(join(shots, 'viewer-ar-dark-zoom200.png'), Buffer.from(zoomCapture, 'base64'))
  await closeViewer('recovery')
  await browser.evaluate(window => window.webContents.setZoomFactor(1))
  await edit.click()
  await notes.fill('Saved from the header')
  await main.getByTestId('attach-file').scrollIntoViewIfNeeded()
  const editItem = methods['vault/edit']
  methods['vault/edit'] = () => { throw Error('UNAVAILABLE') }
  await save.click()
  await main.getByTestId('vault-edit-error').waitFor()
  assert.equal(await notes.inputValue(), 'Saved from the header')
  methods['vault/edit'] = editItem
  await notes.press(process.platform === 'darwin' ? 'Meta+Enter' : 'Control+Enter')
  await edit.waitFor()
  await main.getByTestId('vault-notes-text').getByText('Saved from the header', { exact: true }).waitFor()

  // Another device changes the item while it is edited here: the form and
  // what was typed stay, and the save names the version it started from.
  await main.evaluate(() => window.dmsg.setLocale('en'))
  await main.waitForSelector('html[lang="en"]')
  await edit.click()
  await notes.fill('Typed before the other device saved')
  const started = entries[0].revision, showItem = methods['vault/show']
  let releaseShow
  let failShowOnce = true
  methods['vault/show'] = async p => {
    if (failShowOnce) { failShowOnce = false; throw Error('UNAVAILABLE') }
    await new Promise(resolve => { releaseShow = resolve })
    return showItem(p)
  }
  change({ title: 'Changed on another device' })
  await main.getByTestId('vault-list').getByText('Changed on another device', { exact: true }).waitFor()
  await main.getByTestId('vault-detail-error').waitFor()
  assert.equal(await notes.inputValue(), 'Typed before the other device saved')
  assert.ok(await main.getByTestId('vault-inspector').evaluate(el => el.getBoundingClientRect().bottom <= innerHeight + 1), 'detail error banner above editor must not push inspector past viewport')
  await main.getByTestId('vault-detail-error').getByRole('button').click()
  await waitFor(() => releaseShow)
  assert.equal(await notes.inputValue(), 'Typed before the other device saved')
  methods['vault/show'] = showItem
  releaseShow()
  await main.getByTestId('vault-detail-error').waitFor({ state: 'detached' })
  await main.waitForTimeout(150)
  assert.equal(await notes.inputValue(), 'Typed before the other device saved')
  await save.click()
  await edit.waitFor()
  assert.equal(calls.filter(c => c.method === 'vault/edit').at(-1).params.base, started)

  // The relay's receipt changes only how far a version has synced, not its revision.
  const footer = main.getByTestId('vault-inspector').locator('footer')
  entries[0] = { ...entries[0], synced: false }
  emit('vault/changed')
  await footer.getByText('This item is not synced', { exact: true }).waitFor()
  entries[0] = { ...entries[0], synced: true }
  emit('sync/changed')
  await footer.getByText('This item is synced', { exact: true }).waitFor()

  // A search the daemon cannot run matches what the rows show; the next one also finds other fields.
  const searchBox = main.getByTestId('vault-search'), rows = main.getByTestId('vault-list').locator('[data-id]'), browse = methods['vault/browse']
  const found = async ids => waitFor(async () => (await rows.evaluateAll(all => all.map(el => el.dataset.id))).join() === ids.join(), { message: 'search results' })
  methods['vault/browse'] = p => { if (p.query) throw Error('UNAVAILABLE'); return browse(p) }
  await searchBox.fill('second@example.test')
  await found([entries[1].id])
  methods['vault/browse'] = browse
  await searchBox.fill('keep the complete value readable')
  await found([itemId])
  await searchBox.fill('')
  // Simulate a small daemon page, including a boundary item shifted into the next page.
  methods['vault/browse'] = p => browseVault(!p.query && p.offset >= 1 ? [entries[0], ...entries] : entries, { ...p, limit: 1 })
  emit('vault/changed')
  await waitFor(() => calls.some(c => c.method === 'vault/browse' && !c.params.query && c.params.offset >= 3))
  await found(entries.map(e => e.id))
  await searchBox.fill('example.test')
  await found([itemId, entries[1].id])
  // Typing in the search box within the same scope keeps ArrowDown keyboard focus responsive while the query is in flight.
  let releaseSameScope
  methods['vault/browse'] = p => p.query === 'example.test!' ? new Promise(resolve => { releaseSameScope = () => resolve(browse(p)) }) : browse(p)
  await searchBox.focus()
  await searchBox.fill('example.test!')
  await main.keyboard.press('ArrowDown')
  await waitFor(() => main.evaluate(id => document.activeElement?.getAttribute('data-id') === id, itemId))
  methods['vault/browse'] = browse
  releaseSameScope?.()
  await searchBox.fill('')

  // The trash goes by when items were deleted, not by their last edit.
  const deleted = (id, title, at, updatedAt) => ({ ...entry(id, title, []), deleted: true, at, item: { ...entry(id, title, []).item, updatedAt } })
  const listItems = methods['vault/list'], day = 86400000
  const trash = [deleted('99'.repeat(32), 'Edited last', Date.now() - 5 * day, Date.now() - 5 * day), deleted('aa'.repeat(32), 'Deleted last', Date.now() - day, Date.now() - 300 * day)]
  methods['vault/list'] = p => p.trash ? trash : listItems(p)
  await main.getByTestId('vault-scope-trash').click()
  await found(['aa'.repeat(32), '99'.repeat(32)])
  await searchBox.fill('last')
  await waitFor(() => calls.some(c => c.method === 'vault/browse' && c.params.trash && c.params.query === 'last'))
  let releaseSearch
  methods['vault/browse'] = p => p.query ? new Promise(resolve => { releaseSearch = () => resolve(browse(p)) }) : browse(p)
  await main.getByTestId('vault-scope-all').click()
  await waitFor(() => releaseSearch)
  assert.equal(await rows.count(), 0, 'trash rows cannot offer live item actions while a new scope loads')
  assert.equal(await main.getByTestId('vault-inspector').count(), 0)
  methods['vault/browse'] = browse
  releaseSearch()
  await searchBox.fill('')

  // A nearby share sends the version chosen for it, or asks to choose again once the item has another.
  await main.locator(`[data-id="${itemId}"]`).click()
  await edit.waitFor()
  await main.evaluate(id => { location.hash = `/vault/sharing?item=${id}&mode=nearby` }, itemId)
  await main.getByTestId('snapshot-review').click()
  await main.getByTestId('nearby-vault-preset').waitFor()
  methods['vault/show'] = () => new Promise(() => {})
  change({ title: 'Changed after it was chosen' })
  await main.getByTestId('nearby-vault-blocked').waitFor()
  assert.deepEqual(errors, [])
  console.log('vault detail Electron smoke passed: unlock and password copy without II login, non-blocking account notice, field menus, clipboard feedback, keyboard/focus, full values, secret consent/expiry and stale replies, history/managed policy, OTP lifetime/refresh, multilingual narrow and zoomed layouts')
} catch (error) {
  for (const [index, page] of app.windows().entries()) {
    await page.screenshot({ path: join(shots, `failure-${index}.png`) }).catch(() => {})
    await writeFile(join(shots, `failure-${index}.txt`), await page.locator('body').innerText().catch(() => ''))
  }
  console.error('Last fixture calls', calls.slice(-12).map(c => c.method), 'Renderer errors', errors)
  throw error
} finally {
  releaseReveal?.()
  await close()
}
