// Real Electron history/details fed by the client's old-wallet regression test.
// From the repo root, first generate the synthetic fixture:
// DMSG_WALLET_APPROVAL_FIXTURE=/tmp/dmsg-wallet-approvals.json cargo test -p dmsg_client approval_history_reads_pre_1_2
// Then, from this desktop directory, after pnpm build:
// node scripts/approval-history-smoke.mjs /tmp/dmsg-wallet-approvals.json
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { launchMockDesktop } from './lib/harness.mjs'

assert.ok(process.argv[2], 'pass the synthetic client test fixture')
const history = JSON.parse(await readFile(process.argv[2], 'utf8'))
assert.equal(history.length, 2)
const token = 'approval-history-fixture'
const status = { state: 'unlocked', session: 'history-fixture', account: '040g2081040g2081040g',
  device_id: '33'.repeat(32), fast_unlock: false, approvals_waiting: 0,
  pending_sync: 0, background_online: false, idle_lock_ms: 900000 }
const methods = {
  'app/initialize': () => ({ protocol: 'dmsg-app/1', status }),
  'app/activity': () => null, 'daemon/status': () => status, 'session/status': () => status,
  'profile/show': () => null, 'profile/pending': () => null,
  'channel/list': () => [], 'legacy/pairs': () => [], 'agent/ids': () => ({ agents: [] }),
  'approval/list': p => p.ids_only ? [] : history,
  'approval/show': p => history.find(r => r.id === p.id)
}
const { app, main, shots, calls, pageErrors, close } = await launchMockDesktop({
  methods, token, prefix: 'dmsg-approval-history-', shotsDir: 'test-results/approval-history', timeout: 10000
})
try {
  await main.getByTestId('sidebar-toggle').waitFor()
  await main.evaluate(() => { location.hash = '/approvals' })
  await main.waitForFunction(() => document.querySelectorAll('[data-testid="history-open"]').length === 2)
  assert.equal(await main.getByTestId('approvals-error').count(), 0)
  await main.getByTestId('history-open').first().focus()
  const [approval] = await Promise.all([app.waitForEvent('window'), main.keyboard.press('Enter')])
  await approval.getByTestId('approval-outcome').waitFor()
  assert.equal(await approval.getByTestId('approval-error').count(), 0)
  assert.equal(await approval.getByTestId('approve').count(), 0)
  assert.equal(await approval.getByTestId('reject').count(), 0)
  await (await app.browserWindow(main)).evaluate(window => window.setSize(760, 540))
  await (await app.browserWindow(approval)).evaluate(window => window.setSize(400, 560))
  for (const language of ['zh', 'de', 'ar']) {
    await main.evaluate(language => window.dmsg.setLocale(language), language)
    for (const page of [main, approval]) {
      await page.waitForFunction(language => document.documentElement.lang === language, language === 'zh' ? 'zh-Hans' : language)
    }
    for (const appearance of ['light', 'dark']) {
      await main.evaluate(appearance => window.dmsg.setAppearance(appearance), appearance)
      for (const [name, page] of [['history', main], ['detail', approval]]) {
        await page.waitForFunction(dark => matchMedia('(prefers-color-scheme: dark)').matches === dark, appearance === 'dark')
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} must fit`)
        await page.screenshot({ path: join(shots, `${name}-${language}-${appearance}.png`) })
      }
    }
  }
  assert.equal(await main.locator('html').getAttribute('dir'), 'rtl')
  for (const request of history) {
    await main.evaluate(id => window.dmsg.openApproval(id), request.id)
    await approval.waitForFunction(id => location.hash.endsWith(id), request.id)
    await approval.getByTestId('approval-outcome').waitFor()
    assert.equal(await approval.getByTestId('approval-detail-unavailable').count(), 0)
    assert.equal(await approval.getByTestId('approval-error').count(), 0)
  }
  assert.ok(!calls.some(c => c.method === 'approval/respond'), 'history never submits a decision')
  assert.deepEqual(pageErrors, [])
  console.log('approval history Electron smoke passed: decoded pre-1.2 decide/cosign records, keyboard open, read-only detail, minimum sizes, zh/de/ar, light/dark')
} finally {
  await close()
}
