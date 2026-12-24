import assert from 'node:assert/strict'
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'

/** Historical private letters projected into the current mailbox, including links from reminders. */
export async function lettersFlow({main, methods, calls, peer, shots, hold}) {
  const directory = join(shots, 'email-contacts', 'after')
  await mkdir(directory, {recursive: true})
  const id = key => main.getByTestId(key)
  const go = value => main.evaluate(value => { location.hash = '/inbox?open=' + value }, value)
  const received = {
    email_id: 'legacy:' + 'ab'.repeat(32), folder: 'archive', source: 'legacy_letter', security_tier: 'legacy_letter',
    sender_account: peer, from: peer, to: [], subject: '', snippet: 'Saved letter', read: false, date_ms: Date.now()
  }
  const sent = {
    ...received, email_id: 'legacy-sent:' + 'cd'.repeat(32), folder: 'sent', sender_account: undefined,
    to: [peer], read: true, snippet: '', legacy_body_unrecoverable: true
  }
  const list = methods['email/list'], get = methods['email/get']
  const entries = [received, sent]
  let fail = false
  methods['email/list'] = p => [...list(p), ...entries.filter(entry => entry.folder === p.folder)]
  methods['email/get'] = p => {
    const summary = entries.find(entry => entry.email_id === p.email_id)
    if (!summary) return get(p)
    if (fail) throw {code: 'LOCAL_STORAGE_UNAVAILABLE', message: 'fixture unavailable'}
    return {summary, reply_to: [peer], text: summary.snippet, cc: [], bcc: [], attachments: [], cloud_attachments: []}
  }
  try {
    const release = hold('email/sync')
    await go(received.email_id)
    await id('email-text-body').getByText(received.snippet).waitFor()
    assert.equal(await id('email-folder-archive').getAttribute('aria-current'), 'page')
    assert.equal(await id('email-message-actions').getByRole('button', {name:'Toggle star'}).count(), 0)
    await main.screenshot({path: join(directory, '18-historical-letter.png'), animations:'disabled'})
    await release()

    await go(sent.email_id)
    await id('email-detail-pane').getByText('Original outgoing body unavailable').waitFor()
    assert.equal(await id('email-folder-sent').getAttribute('aria-current'), 'page')
    await main.screenshot({path:join(directory, '19-historical-sent.png'), animations:'disabled'})
    await id('email-reply-btn').click()
    assert.equal(await id('email-compose-to').inputValue(), peer)
    await main.keyboard.press('Escape')
    await id('email-compose-dialog').waitFor({state:'detached'})

    fail = true
    await go(received.email_id)
    await id('email-detail-pane').getByRole('alert').waitFor()
    assert.equal(await id('email-text-body').count(), 0)
    fail = false
    await id('email-detail-pane').getByRole('button', {name:'Retry'}).press('Enter')
    await id('email-text-body').getByText(received.snippet).waitFor()
    assert.ok(!calls.some(c => c.method === 'inbox/mark' || c.method === 'inbox/send' ||
      c.method === 'email/mark' && entries.some(s => s.email_id === c.params.email_id)))
    console.log('Historical received and sent letters, recovery, read-only projection and reply recipient passed')
  } finally {
    methods['email/list'] = list
    methods['email/get'] = get
  }
}
