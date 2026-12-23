import assert from 'node:assert/strict'

/** Session boundaries and selections, using only the smoke runner's isolated data. */
export async function uxRegressionsFlow({ app, main, shots, methods, emit, hold, waitFor, calls, account, formMatrix, setSession }) {
  const mod = process.platform === 'darwin' ? 'Meta' : 'Control'
  const go = route => main.evaluate(route => { location.hash = route }, route)
  const errors = []
  const check = async (name, run) => {
    try { await run(); console.log(`PASS: ${name}`) }
    catch (error) { errors.push(`${name}: ${error.message}`); console.error(`FAIL: ${name}: ${error.message}`) }
  }
  let state = 'unlocked'
  const session = async next => {
    state = next
    setSession(next)
    emit('session/changed', { state: next })
    await main.getByTestId(next === 'unlocked' ? 'gate-lock' : 'gate-unlock').waitFor()
    await main.waitForFunction(() => !document.body.hasAttribute('data-daemon-unverified'))
  }
  const original = { ...methods }
  const channel = { ...methods['channel/list']()[0], name: 'Private channel', read: 200, unread: 0 }
  const waiting = { ...methods['approval/list']({})[0], id: '7a'.repeat(32), type: 'handle', detail: { name: 'private-reminder-name' } }
  const rows = Array.from({ length: 100 }, (_, i) => ({
    seq: i + 1, account, device: '55'.repeat(32), message_id: (i + 1).toString(16).padStart(64, '0'),
    digest: '66'.repeat(32), epoch: 1, created_at: Date.now(), stored_at: Date.now(),
    text: `Message ${i + 1}`, file: null
  }))
  const unlocked = value => {
    if (state !== 'unlocked') throw { code: 'LOCKED', message: 'Locked' }
    return value
  }
  methods['channel/list'] = () => unlocked([channel])
  methods['channel/show'] = () => unlocked(channel)
  methods['channel/message_page'] = p => {
    const before = rows.filter(row => row.seq < p.before)
    const items = before.slice(-p.limit), has_more = items.length < before.length
    return unlocked({ items, has_more, next_before: has_more ? items[0].seq : null })
  }
  methods['notifications/list'] = () => ({ items: [{
    id: 'notice-approval', account, version: '1', target: { kind: 'approval', id: waiting.id },
    updated_at: Date.now(), deadline: Date.now() + 3_600_000, snoozed_until: null, open: true
  }], next_cursor: null })
  methods['inbox/list'] = p => unlocked(original['inbox/list'](p))
  methods['approval/list'] = p => unlocked([...(p?.ids_only ? [] : [waiting]), ...original['approval/list'](p)])

  await check('a lock closes reminder names, including a late response', async () => {
    await main.getByTestId('reminders-open').click()
    await main.getByTestId('reminder-row').filter({ hasText: waiting.detail.name }).waitFor()
    await formMatrix(app, main, shots, 'review-reminders-popover', '[data-testid="reminders-popover"]')
    const reads = calls.filter(c => c.method === 'approval/list').length
    const finish = hold('approval/list')
    emit('notifications/changed')
    await waitFor(() => calls.filter(c => c.method === 'approval/list').length > reads)
    await session('locked')
    await finish()
    await main.waitForTimeout(150)
    assert.equal(await main.getByTestId('reminders-popover').count(), 0, 'the open popover must close with its session')
    await main.getByTestId('reminders-open').click()
    await main.getByTestId('reminder-row').waitFor()
    assert.ok(!(await main.getByTestId('reminders-popover').textContent()).includes(waiting.detail.name))
  })
  await main.keyboard.press('Escape')
  await session('unlocked')

  await check('a message link confirmation disappears on lock', async () => {
    rows[99].text = 'https://example.test/private?token=synthetic-message-token'
    await go(`/channels?open=${channel.id}`)
    await main.getByTestId('message-link').click()
    await main.getByTestId('link-confirm').waitFor()
    await formMatrix(app, main, shots, 'review-link-dialog', '[data-testid="link-confirm"]')
    await session('locked')
    assert.equal(await main.getByTestId('link-confirm').count(), 0, 'a link from decrypted content must not reopen while locked')
  })
  await main.keyboard.press('Escape')
  await session('unlocked')

  await check('changing appearance does not hold the old window over a lock', async () => {
    await go('/vault')
    await main.getByTestId('vault-list').waitFor()
    await main.evaluate(() => {
      const start = document.startViewTransition
      document.startViewTransition = update => start.call(document, async () => {
        await update()
        await new Promise(resolve => { window.finishAppearanceTransition = resolve })
      })
    })
    try {
      await main.keyboard.press(`${mod}+k`)
      await main.getByTestId('palette-input').fill('Appearance: Dark')
      await main.getByText('Appearance: Dark', { exact: true }).click()
      await main.waitForFunction(() => matchMedia('(prefers-color-scheme: dark)').matches)
      await session('locked')
      assert.equal(await main.evaluate(() => document.documentElement.matches(':active-view-transition')), false)
    } finally {
      await main.evaluate(async () => {
        window.finishAppearanceTransition?.()
        delete document.startViewTransition
        await window.dmsg.setAppearance('light')
      })
      await main.waitForFunction(() => !matchMedia('(prefers-color-scheme: dark)').matches)
      await session('unlocked')
    }
  })

  await check('a changing approval badge keeps the selected tab underline aligned and reads left to right in Arabic', async () => {
    const request = original['approval/list']({ all: true }).find(row => row.state === 'awaiting_user')
    let waiting = []
    methods['approval/list'] = () => unlocked(waiting)
    const aligned = () => {
      const sign = document.querySelector('[data-testid="approvals-tab-sign"]')
      const tab = sign.getBoundingClientRect()
      const line = sign.parentElement.querySelector(':scope > span').getBoundingClientRect()
      return Math.abs(line.left - tab.left - 8) <= 1 && Math.abs(line.bottom - tab.bottom) <= 1
    }
    try {
      await go('/approvals/sign')
      await main.getByTestId('approvals-tab-sign').waitFor()
      await main.waitForFunction(aligned)
      waiting = Array.from({ length: 12 }, (_, i) => ({ ...request, id: i.toString(16).padStart(64, '0') }))
      emit('approval/changed')
      const requests = main.getByTestId('approvals-tab-requests')
      await requests.getByText('12', { exact: true }).waitFor()
      await main.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))))
      const followsBadge = await main.evaluate(aligned)

      await main.evaluate(() => window.dmsg.setLocale('ar'))
      await main.waitForSelector('html[lang="ar"][dir="rtl"]')
      const digitsLeftToRight = await requests.evaluate(button => {
        const [first, second] = button.querySelectorAll('span.inline-block')
        return first.getBoundingClientRect().left < second.getBoundingClientRect().left
      })
      assert.deepEqual({ followsBadge, digitsLeftToRight }, { followsBadge: true, digitsLeftToRight: true })
      await formMatrix(app, main, shots, 'review-approval-tabs', 'nav:has([data-testid="approvals-tab-sign"])')
    } finally {
      methods['approval/list'] = p => unlocked(original['approval/list'](p))
      await main.evaluate(() => window.dmsg.setLocale('en'))
      await main.waitForSelector('html[lang="en"]')
    }
  })

  await check('Delete uses the remaining selected row after deselecting the anchor', async () => {
    await go('/vault')
    await main.getByTestId('vault-list').waitFor()
    const a = '22'.repeat(32), b = '24'.repeat(32)
    await main.locator(`[data-id="${a}"]`).click()
    await main.locator(`[data-id="${b}"]`).click({ modifiers: [mod] })
    await main.locator(`[data-id="${a}"]`).click({ modifiers: [mod] })
    await main.waitForSelector(`[data-id="${b}"][aria-current="true"]`)
    const count = calls.filter(c => c.method === 'vault/delete').length
    await main.keyboard.press('Delete')
    await waitFor(() => calls.filter(c => c.method === 'vault/delete').length > count)
    const params = calls.filter(c => c.method === 'vault/delete').at(-1).params
    assert.deepEqual(params.ids ?? [params.id], [b])
  })

  await check('an edit outside the last fifty messages updates the open timeline', async () => {
    await go(`/channels?open=${channel.id}`)
    await main.locator('[data-seq="1"]').waitFor()
    rows[0].text = 'Edited earlier message'
    rows[0].edited_at = Date.now()
    emit('channel/changed', { id: channel.id })
    await main.waitForFunction(() => document.querySelector('[data-seq="1"]')?.textContent.includes('Edited earlier message'), null, { timeout: 3000 })
  })

  await check('a sent letter refreshes its order status', async () => {
    let orderState = 'aborted'
    methods['inbox/order'] = () => ({ state: orderState })
    await go('/inbox')
    await main.getByTestId('inbox-sent').click()
    await main.getByTestId('order-state').filter({ hasText: 'Not delivered' }).waitFor()
    orderState = 'visible'
    emit('approval/changed')
    emit('inbox/changed')
    await main.waitForFunction(() => document.querySelector('[data-testid="order-state"]')?.textContent === 'Delivered', null, { timeout: 3000 })
    await formMatrix(app, main, shots, 'review-sent-letter', '[data-testid="sent-letter"]')
  })

  await check('a restored letter draft retries the same uncertain order', async () => {
    methods['inbox/send'] = () => { throw { code: 'EXECUTION_UNKNOWN', message: 'Reply lost' } }
    await main.getByTestId('letter-compose').click()
    await main.getByTestId('letter-recipient').fill('0123456789abcdefghi0')
    await main.getByTestId('letter-text').fill('Retry this same letter')
    await main.getByTestId('letter-send').click()
    await waitFor(() => calls.some(c => c.method === 'inbox/send' && c.params.text === 'Retry this same letter'))
    await main.getByTestId('letter-send').waitFor({ state: 'visible' })
    await main.waitForFunction(() => !document.querySelector('[data-testid="letter-send"]')?.disabled)
    const first = calls.filter(c => c.method === 'inbox/send').at(-1).params.order
    await main.keyboard.press('Escape')
    await go('/vault')
    await main.getByTestId('vault-list').waitFor()
    await go('/inbox')
    await main.getByTestId('letter-compose').click()
    assert.equal(await main.getByTestId('letter-text').inputValue(), 'Retry this same letter')
    const count = calls.filter(c => c.method === 'inbox/send').length
    await main.getByTestId('letter-send').click()
    await waitFor(() => calls.filter(c => c.method === 'inbox/send').length > count)
    assert.equal(calls.filter(c => c.method === 'inbox/send').at(-1).params.order, first)
  })
  await main.keyboard.press('Escape')

  await check('the vault restores its tag filter after returning from another view', async () => {
    await go('/vault')
    await main.getByTestId('vault-scope-tag:team').click()
    await go('/files')
    await main.getByTestId('files-list').waitFor()
    await go('/vault')
    await main.getByTestId('vault-scope-tag:team').waitFor()
    assert.equal(await main.getByTestId('vault-scope-tag:team').getAttribute('aria-current'), 'true')
  })

  if (!errors.length) {
    await go(`/channels?open=${channel.id}`)
    await main.getByTestId('channel-messages').waitFor()
    await formMatrix(app, main, shots, 'review-channel', '[data-testid="channel-messages"]')
    await go('/vault')
    await main.getByTestId('vault-list').waitFor()
    await formMatrix(app, main, shots, 'review-vault', '[data-testid="vault-list"]')
  }
  Object.assign(methods, original)
  assert.deepEqual(errors, [])
}
