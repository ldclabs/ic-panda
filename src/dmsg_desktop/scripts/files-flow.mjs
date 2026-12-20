import assert from 'node:assert/strict'
import { join } from 'node:path'

/** Content management remains usable after removing the generic cloud-space UI. */
export async function filesFlow({ app, main, shots, methods, hold, waitFor, calls, emit, setSession, formMatrix }) {
  const go = route => main.evaluate(route => location.hash = route, route)
  const original = methods['files/share_links']
  const originalRevoke = methods['files/share_revoke']
  let failRead = false, failRevoke = false
  let entries = [{ share_id: '73'.repeat(32), file: '99'.repeat(32), name: 'Shared report from a deleted source.pdf', size: 2048, url: 'https://dmsg.test/s/example#test-key', state: 'active', downloads: 2, expires_at: Date.now() + 86400000, show_profile: true }]
  methods['files/share_links'] = p => {
    if (p.refresh && failRead) throw { code: 'INVALID_INPUT', message: 'Fixture link refresh failure' }
    return structuredClone(entries)
  }
  methods['files/share_revoke'] = p => {
    if (failRevoke) throw { code: 'INVALID_INPUT', message: 'Fixture link revocation failure' }
    entries = entries.map(link => link.share_id === p.share_id ? { ...link, state: 'revoked', revoked_at: Date.now() } : link)
    return structuredClone(entries.find(link => link.share_id === p.share_id))
  }
  await go('/files')
  await main.getByTestId('files-list').waitFor()
  assert.equal(await main.getByTestId('files-scope-storage').count(), 0)
  // A retired route cannot restore the removed screen, including source-file links.
  await go('/files/storage?source=retired')
  await main.getByTestId('files-list').waitFor()
  assert.equal(await main.getByTestId('files-storage').count(), 0)
  await go('/files/links')
  await main.getByTestId('links-copy').waitFor()
  await waitFor(() => main.getByTestId('links-refresh').isEnabled())
  assert.ok(calls.some(call => call.method === 'files/share_links' && call.params.refresh))
  // The irreversible profile choice stays visible to the owner.
  assert.match(await main.getByTestId('link-state').innerText(), /Public profile/)
  // Library changes, such as a background backup slice, re-read saved links without reaching the relay.
  const linkReads = refresh => calls.filter(call => call.method === 'files/share_links' && !!call.params?.refresh === refresh).length
  const [savedReads, relayReads] = [linkReads(false), linkReads(true)]
  emit('files/changed', null)
  await waitFor(() => linkReads(false) > savedReads)
  await waitFor(() => main.getByTestId('links-refresh').isEnabled())
  assert.equal(linkReads(true), relayReads)
  await main.evaluate(() => {
    window.__filesClipboardWrite = navigator.clipboard.writeText.bind(navigator.clipboard)
    navigator.clipboard.writeText = async value => { window.__filesCopied = value }
  })
  await main.getByTestId('links-copy').focus()
  await main.keyboard.press('Enter')
  await waitFor(async () => await main.evaluate(() => window.__filesCopied) === entries[0].url)
  await main.evaluate(() => { navigator.clipboard.writeText = window.__filesClipboardWrite })
  await main.getByTestId('links-search').fill('no matching link')
  await main.getByTestId('links-empty').waitFor()
  await main.getByTestId('links-search').fill('Shared report')
  await main.getByTestId('links-copy').waitFor()
  failRead = true
  await main.getByTestId('links-refresh').click()
  await main.getByTestId('files-links-page').getByRole('alert').waitFor()
  assert.equal(await main.getByTestId('links-search').inputValue(), 'Shared report')
  assert.equal(await main.getByTestId('links-copy').count(), 1)
  failRead = false
  await main.getByTestId('links-refresh').click()
  await waitFor(() => main.getByTestId('links-refresh').isEnabled())
  await main.getByTestId('links-revoke').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('links-confirm').waitFor()
  await main.keyboard.press('Escape')
  await main.getByTestId('links-confirm').waitFor({ state: 'detached' })
  failRevoke = true
  await main.getByTestId('links-revoke').click()
  await main.getByTestId('links-confirm-revoke').click()
  await main.getByTestId('links-confirm').getByRole('alert').waitFor()
  assert.match(await main.getByTestId('links-confirm').innerText(), /Shared report/)
  failRevoke = false
  await main.getByTestId('links-confirm-revoke').click()
  await main.getByTestId('links-confirm').waitFor({ state: 'detached' })
  await main.getByTestId('link-state').filter({ hasText: 'Revoked' }).waitFor()
  assert.equal(await main.getByTestId('links-copy').count(), 0)

  // A reply started on this page cannot expose a link after the session locks.
  const release = hold('files/share_links', p => p.refresh === true)
  await main.getByTestId('links-refresh').click()
  setSession('locked'); emit('session/changed', { state: 'locked' })
  await main.getByTestId('links-search').waitFor({ state: 'detached' })
  await release()
  assert.equal(await main.getByText(entries[0].name, { exact: true }).count(), 0)
  entries = [{ ...entries[0], state: 'active', name: '项目交付资料 · Shared report with a long descriptive filename · Rapport de livraison avec un nom très détaillé · وثائق المشروع المشتركة.pdf' }]
  setSession('unlocked'); emit('session/changed', { state: 'unlocked' })
  await main.getByTestId('links-copy').waitFor()
  await waitFor(() => main.getByTestId('links-refresh').isEnabled())
  const releaseAfterLeaving = hold('files/share_links', p => p.refresh === true)
  await main.getByTestId('links-refresh').click()
  await go('/files')
  await main.getByTestId('files-list').waitFor()
  await releaseAfterLeaving()
  assert.equal(await main.getByTestId('files-links-page').count(), 0)
  await go('/files/links')
  await main.getByTestId('links-copy').waitFor()
  const window = await app.browserWindow(main)
  for (const [locale, appearance, width, height] of [
    ['zh', 'light', 1180, 760], ['zh', 'dark', 1180, 760],
    ['zh', 'light', 760, 540], ['zh', 'dark', 760, 540],
    ['fr', 'light', 760, 540], ['fr', 'dark', 760, 540],
    ['ar', 'light', 760, 540], ['ar', 'dark', 760, 540]
  ]) {
    await window.evaluate((window, [w, h]) => window.setContentSize(w, h), [width, height])
    await main.evaluate(async ({ locale, appearance }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(appearance) }, { locale, appearance })
    await main.waitForSelector(`html[lang|="${locale}"]`)
    await main.waitForFunction(dark => matchMedia('(prefers-color-scheme: dark)').matches === dark, appearance === 'dark')
    assert.ok(await main.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
    assert.ok(await main.getByTestId('files-links-page').evaluate(el => el.scrollWidth <= el.clientWidth + 1))
    await main.screenshot({ path: join(shots, `files-links-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
    if (width === 760) {
      await main.getByTestId('files-places-open').click()
      await main.getByTestId('files-places-dialog').waitFor()
      assert.equal(await main.getByTestId('files-scope-storage').count(), 0)
      await main.screenshot({ path: join(shots, `files-places-${locale}-${appearance}.png`), animations: 'disabled' })
      await main.keyboard.press('Escape')
      await main.getByTestId('files-places-dialog').waitFor({ state: 'detached' })
    }
  }
  await window.evaluate(window => window.setContentSize(1180, 760))
  await main.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
  const originalUsage = methods['files/cloud_usage']
  const originalBreakdown = methods['files/cloud_breakdown']
  const originalList = methods['files/cloud_list']
  const originalDelete = methods['files/cloud_delete']
  const breakdownCalls = () => calls.filter(call => call.method === 'files/cloud_breakdown').length
  let failBreakdown = false
  const limit = 256 * 1024 * 1024
  const shareBytes = 3_984_588 // ~3.8 MiB
  const emailBytes = 1_363_149 // ~1.3 MiB
  const totalBytes = shareBytes + emailBytes // ~5.1 MiB
  methods['files/cloud_breakdown'] = () => {
    if (failBreakdown) throw { code: 'UNAVAILABLE', message: 'Fixture breakdown failure' }
    return {
      reserved: 0,
      committed: totalBytes,
      storage_limit: limit,
      available: limit - totalBytes,
      status: 'within_limit',
      backups: { reserved: 0, committed: 0, items: 0 },
      links: { reserved: 0, committed: shareBytes, items: 3 },
      vault: { reserved: 0, committed: 0, items: 0 },
      email: { reserved: 0, committed: emailBytes, items: 2 },
      channels: { reserved: 0, committed: 0, items: 0 },
      file_requests: { reserved: 0, committed: 0, items: 0 },
      pending_release: { reserved: 0, committed: 0, items: 0 },
      other: { reserved: 0, committed: 0, items: 0 },
      cleanup_errors: 0,
      reconciled: true
    }
  }
  const beforePlan = breakdownCalls()
  await go('/plan')
  await main.getByTestId('usage-storage').waitFor()
  await waitFor(async () => (await main.getByTestId('usage-storage').innerText()).includes('1.3'))
  assert.ok(calls.some(call => call.method === 'files/cloud_usage'))
  assert.match(await main.getByTestId('usage-storage-available').innerText(), /available/)
  // Breakdown is strictly on demand: opening Membership must not call it automatically.
  assert.equal(breakdownCalls(), beforePlan)
  // Expand via keyboard, test error + retry, then verify rendered categories.
  failBreakdown = true
  const planToggle = main.getByTestId('plan-storage-breakdown').locator('button').first()
  await planToggle.focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('plan-storage-breakdown-error').waitFor()
  failBreakdown = false
  await main.getByTestId('plan-storage-breakdown-retry').click()
  await main.getByTestId('plan-storage-breakdown-list').waitFor()
  assert.match(await main.getByTestId('plan-storage-breakdown-row-links').innerText(), /3\.8\s*MiB/)
  assert.match(await main.getByTestId('plan-storage-breakdown-row-email').innerText(), /1\.3\s*MiB/)
  // The report has newer totals than the cached usage shown on entry.
  assert.match(await main.getByTestId('usage-storage').innerText(), /5\.1\s*MiB/)
  assert.match(await main.getByTestId('usage-storage-available').innerText(), /250\.9\s*MiB/)
  await main.getByTestId('plan-usage').evaluate(el => el.scrollIntoView({ block: 'start' }))
  await main.screenshot({ path: join(shots, 'files-membership-usage.png'), animations: 'disabled' })
  await formMatrix(app, main, shots, 'membership-usage', '[data-testid="plan-usage"]')
  const releasePlan = hold('plan/status', p => p.refresh === true)
  const beforeRefresh = breakdownCalls()
  await main.getByTestId('plan-refresh').click()
  await releasePlan()
  assert.equal(breakdownCalls(), beforeRefresh, 'refresh entitlement before reading the breakdown')
  await waitFor(() => breakdownCalls() > beforeRefresh)
  await main.getByTestId('plan-storage-breakdown-list').waitFor()
  // Simulate 0 backups with 5.1 MiB whole-account usage (e.g. feedback screenshot links + email).
  methods['files/cloud_usage'] = () => ({
    ...originalUsage(),
    reserved: 0,
    committed: totalBytes,
    storage_limit: limit,
    backups: 0,
    backup_bytes: 0
  })
  const beforeCloud = breakdownCalls()
  await go('/files/cloud')
  await main.getByTestId('files-cloud').waitFor()
  await main.getByTestId('files-cloud-room').waitFor()
  await waitFor(async () => /5\.1\s*MiB/.test(await main.getByTestId('files-cloud-used').innerText()))
  assert.match(await main.getByTestId('files-cloud-available').innerText(), /250\.9\s*MiB available/)
  // Opening Cloud backups must not fetch breakdown until expanded.
  assert.equal(breakdownCalls(), beforeCloud)
  await main.getByTestId('files-cloud-breakdown').locator('button').first().click()
  await main.getByTestId('files-cloud-breakdown-list').waitFor()
  assert.match(await main.getByTestId('files-cloud-breakdown-row-links').innerText(), /feedback screenshots/i)
  assert.match(await main.getByTestId('files-cloud-breakdown-row-email').innerText(), /1\.3\s*MiB/)
  assert.match(await main.getByTestId('files-cloud-breakdown-row-backups').innerText(), /0\s*B/)
  await main.screenshot({ path: join(shots, 'files-cloud-usage.png'), animations: 'disabled' })
  await formMatrix(app, main, shots, 'files-cloud-usage', '[data-testid="files-cloud-room"]')
  // The list has two backups added after the cached usage snapshot.
  const upload = { upload_id: 'ab'.repeat(32), bytes: 2048, name: 'Report.pdf', device: 'fixture', committed_at: Date.now() }
  const second = { ...upload, upload_id: 'cd'.repeat(32), name: 'Notes.pdf' }
  methods['files/cloud_list'] = () => [upload, second]
  const settled = methods['files/cloud_breakdown']
  const deleted = []
  methods['files/cloud_delete'] = ({ upload_ids }) => {
    deleted.push(upload_ids)
    if (deleted.length === 1) {
      methods['files/cloud_list'] = () => [second]
      emit('files/changed')
      throw { code: 'UNAVAILABLE', message: 'Only the first deletion was accepted' }
    }
    methods['files/cloud_list'] = () => []
    methods['files/cloud_breakdown'] = () => ({
      ...settled(), committed: totalBytes + upload.bytes, available: limit - totalBytes - upload.bytes,
      pending_release: { reserved: 0, committed: upload.bytes, items: 1 }
    })
    emit('files/changed')
    return { accepted: 1 }
  }
  emit('files/changed')
  await main.getByTestId('files-cloud-pick').first().click()
  await main.getByTestId('files-cloud-pick').last().click()
  assert.match(await main.getByTestId('files-cloud-stats').innerText(), /2 backups.*4\s*KiB/)
  const releaseOld = hold('files/cloud_breakdown')
  const beforeDelete = breakdownCalls()
  await main.getByTestId('files-cloud-breakdown-refresh').click()
  await waitFor(() => breakdownCalls() > beforeDelete)
  await main.getByTestId('files-cloud-delete').click()
  await main.getByTestId('files-cloud-delete-confirm').click()
  await main.getByTestId('files-cloud-delete-dialog').getByText(/Delete 1 cloud/).waitFor()
  await main.getByTestId('files-cloud-delete-confirm').click()
  await main.getByTestId('files-cloud-delete-dialog').waitFor({ state: 'detached' })
  assert.deepEqual(deleted, [[upload.upload_id, second.upload_id], [second.upload_id]])
  await releaseOld()
  await main.getByTestId('files-cloud-breakdown-pending').waitFor()
  assert.match(await main.getByTestId('files-cloud-stats').innerText(), /0 backups.*0\s*B/)
  methods['files/cloud_breakdown'] = settled
  const afterDelete = calls.length
  await main.getByTestId('files-cloud-refresh').click()
  await waitFor(() => calls.slice(afterDelete).some(c => c.method === 'files/cloud_usage' && c.params?.mode === 'fresh'))
  await main.getByTestId('files-cloud-breakdown-list').waitFor()
  await main.getByTestId('files-cloud-breakdown-pending').waitFor({ state: 'detached' })
  // A breakdown call started on Cloud backups cannot render after navigating away.
  const releaseBreakdown = hold('files/cloud_breakdown')
  await main.getByTestId('files-cloud-breakdown-refresh').click()
  await go('/files')
  await main.getByTestId('files-list').waitFor()
  await releaseBreakdown()
  assert.equal(await main.getByTestId('files-cloud-breakdown').count(), 0)
  assert.equal(calls.some(call => call.method.startsWith('files/storage')), false)
  methods['files/cloud_usage'] = originalUsage
  methods['files/cloud_breakdown'] = originalBreakdown
  methods['files/cloud_list'] = originalList
  if (originalDelete) methods['files/cloud_delete'] = originalDelete
  else delete methods['files/cloud_delete']
  methods['files/share_links'] = original
  if (originalRevoke) methods['files/share_revoke'] = originalRevoke
  else delete methods['files/share_revoke']
}
