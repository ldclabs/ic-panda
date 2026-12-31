import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdir, readFile } from 'node:fs/promises'
import { join } from 'node:path'

const longContactAddress = 'editorial-correspondence-and-project-coordination@north-american-design-studio.example'

// A calendar template as returned by email/get, including an empty spacer row.
const invitation = `
  <table role="presentation"><tr><td>&nbsp;</td></tr><tr><td>
    <table><tr><td><table role="presentation">
      <tr><td><table><tr><td><a href="https://meet.google.com/example" rel="noopener noreferrer" target="_blank">Join with Google Meet</a></td></tr></table></td></tr>
      <tr><td><strong>When</strong><br>Thursday, 10:00 – 11:00 (GMT+8)</td></tr>
      <tr><td><strong>Agenda</strong><ul><li>Review the gallery layouts</li><li>Confirm the opening programme</li></ul></td></tr>
      <tr><td><strong>Guests</strong><br>Design Studio · Organizer<br>team@example.org</td></tr>
      <tr><td><a href="https://studio.example/events">Exhibition schedule</a></td></tr>
      <tr><td><table role="presentation"><tr>
        <td><a href="https://calendar.example/rsvp?answer=yes">Yes</a></td>
        <td><a href="https://calendar.example/rsvp?answer=no">No</a></td>
        <td><a href="https://calendar.example/rsvp?answer=maybe">Maybe</a></td>
      </tr></table></td></tr>
    </table></td></tr></table>
  </td></tr></table>`

export function emailContactsFixture(methods, peer) {
  const now = Date.now()
  const attachment = Buffer.from('Thursday agenda\n10:00 — Design review')
  const messages = [
    ['project', 'inbox', 'Design review on Thursday', 'I have attached the agenda. Can you join us at 10?', 'Mira Chen'],
    ['notes', 'inbox', 'Notes from the field', 'Thank you for sharing your notes.', 'Robin Patel'],
    ['screen', 'screener', 'Invitation to the print exhibition', 'Would you like to join our opening?', 'studio@example.org'],
    ['sent', 'sent', 'Re: Design review', 'See you on Thursday.', 'me'],
    ['html', 'archive', 'Invitation: Studio planning call', 'Review the gallery layouts and confirm the opening programme.', 'studio@example.org'],
    ['archive', 'archive', 'February workshop', 'The final schedule is ready.', 'Mira Chen'],
    ['trash', 'trash', 'Old meeting link', 'This meeting has moved.', 'Robin Patel']
  ].map(([id, folder, subject, text, from], index) => ({
    summary: { email_id: id, folder, subject, snippet: text, from, to: id === 'notes' ? [] : ['team@example.org'], date_ms: now - (index + 1) * 3_600_000,
      read: true, starred: false, has_attachments: id === 'project' || id === 'html', source: ['screen', 'html'].includes(id) ? 'smtp_inbound' : folder === 'sent' ? 'sent' : 'dmsg_internal',
      security_tier: ['screen', 'html'].includes(id) ? 'external_tls' : 'dmsg_e2ee_pq',
      signature_verified: !['screen','html'].includes(id), post_quantum_signed: !['screen','html'].includes(id),
      rcpt_to: id === 'html' ? 'design-studio@dmsg.net' : undefined, sender_account: ['screen','html'].includes(id) ? undefined : peer },
    text, cc: id === 'notes' ? ['editorial@example.org'] : [], bcc: [], cloud_attachments: id === 'project' ? [{filename: 'Design proofs.zip', size: 32 * 1048576, share_url: 'https://files.example.org/s/review#fixture'}] : [],
    attachments: id === 'project' ? [{ filename: 'Review agenda.txt', sha256: createHash('sha256').update(attachment).digest('hex'), size: attachment.length, data_b64: attachment.toString('base64url') }] : []
  }))
  // Earlier messages are outside the current folder page. The reader only
  // needs their headers until one of them is explicitly opened.
  const earlier = [
    'Can we schedule a review of the new exhibition?',
    'Yes, let’s start with the floor plans.',
    'The print sizes are on the second page.',
    'I’ll check them with the gallery.',
    'The north wall is available.',
    'Can we move the photographs there?',
    'That should work. The new proofs will be ready on Tuesday.',
    'Thanks. I’ll send the updated floor plan.',
    'Could you include the notes from the lighting team?',
    'I’ve added their notes to the review.',
    'Thursday morning works for us. Let’s meet in the studio after the installation team has finished.',
    'I’ll bring the sample prints.'
  ].map((text, i) => {
    const sent = i % 2 === 1
    const summary = { ...messages[sent ? 3 : 0].summary, email_id: `earlier-${i}`, folder: 'archive',
      snippet: text, date_ms: now - 8 * 86_400_000 + i * 900_000, has_attachments: false,
      to: [i === 9 ? longContactAddress : 'team@example.org'] }
    const body = i === 0 ? [text, ...Array.from({length:50}, (_, j) => `Print ${j + 1}`)].join('\n') : text
    return { summary, text: body, cc: [], bcc: [], attachments: [], cloud_attachments: [] }
  })
  const contacts = [
    ['mira', 'Mira Chen', peer, 'mira', 'mira@studio.example'],
    ['robin', 'Robin Patel', null, null, 'robin@example.org']
  ].map(([id, nickname, account_id, pinned_handle, address]) => ({ id, revision: 'r1', record: {
    contact_id: id, nickname, groups: ['Design'], notes: 'Design reviews and project coordination.',
    dmsg: account_id ? { account_id, pinned_handle, inbox_allow: true } : null,
    external_emails: (id === 'robin' ? [address, longContactAddress] : [address]).map(address => ({ address, trust_screener: false, auto_load_images: false })), fields: [], blocked: false
  } }))
  const ownerAccount = '0123456789abcdefghig'
  const settings = { aliases: [{ alias_norm: 'design-studio', status: 'active', outbound_enabled: true }], domains: [], domain_bindings: [],
    external_policy: 'external_screener', alias_limit: 3, domain_limit: 2, domain_member_limit: 5, domain_prefix_limit: 20, alias_annual_used: 1, alias_annual_cap: 4, outbound_allowed: true }
  const guardConfig = { fold_suspected_spam: true, learned_spam: 3, learned_ham: 12, learned_features: 84, reset_epoch: 0 }
  const categoryConfig = {
    enabled: true,
    enabled_categories: ['primary', 'updates', 'purchases', 'promotions', 'social', 'forums'],
    rules: []
  }
  const projection = { effective_blocked_accounts: [], blocked_accounts: {}, allowed_external: [], blocked_external: [], standalone_blocked_external: [] }
  Object.assign(methods, {
    'email/guard_feedback': ({ email_id, verdict }) => {
      const { summary } = messages.find(m => m.summary.email_id === email_id)
      summary.mail_guard = { ...summary.mail_guard, user_verdict: verdict, spam: { flagged: verdict === 'spam' } }
      return summary.mail_guard
    },
    'email/guard_config': ({ fold_suspected_spam, reset_learned } = {}) => {
      if (typeof fold_suspected_spam === 'boolean') guardConfig.fold_suspected_spam = fold_suspected_spam
      if (reset_learned) {
        guardConfig.learned_spam = 0
        guardConfig.learned_ham = 0
        guardConfig.learned_features = 0
        guardConfig.reset_epoch += 1
      }
      return { ...guardConfig }
    },
    'email/category_config': ({ enabled, enabled_categories } = {}) => {
      if (typeof enabled === 'boolean') categoryConfig.enabled = enabled
      if (Array.isArray(enabled_categories)) {
        const order = ['primary', 'updates', 'purchases', 'promotions', 'social', 'forums']
        categoryConfig.enabled_categories = order.filter(c => c === 'primary' || enabled_categories.includes(c))
      }
      return { ...categoryConfig, rules: [...categoryConfig.rules] }
    },
    'email/category_set': ({ email_id, category }) => {
      const entry = messages.find(m => m.summary.email_id === email_id)
      if (!entry) throw { code: 'NOT_FOUND', message: 'missing' }
      entry.summary.raw_category = category ?? 'primary'
      entry.summary.effective_category = category ?? 'primary'
      entry.summary.category_source = category ? 'manual' : 'model'
      return entry.summary
    },
    'email/category_set_batch': ({ email_ids, category }) => {
      const succeeded = []
      for (const email_id of email_ids ?? []) {
        const entry = messages.find(m => m.summary.email_id === email_id)
        if (!entry) continue
        entry.summary.raw_category = category ?? 'primary'
        entry.summary.effective_category = category ?? 'primary'
        entry.summary.category_source = category ? 'manual' : 'model'
        succeeded.push(email_id)
      }
      return { requested: (email_ids ?? []).length, succeeded, skipped: [], failed: [] }
    },
    'email/category_rules': ({ action, sender, category } = {}) => {
      if (action === 'set' && sender && category) {
        const norm = sender.trim().toLowerCase()
        categoryConfig.rules = categoryConfig.rules.filter(r => r.sender !== norm)
        categoryConfig.rules.push({ sender: norm, category, updated_at: Date.now() })
      } else if (action === 'remove' && sender) {
        const norm = sender.trim().toLowerCase()
        categoryConfig.rules = categoryConfig.rules.filter(r => r.sender !== norm)
      }
      return { ...categoryConfig, rules: [...categoryConfig.rules] }
    },
    'email/screener_decide': ({email_id, decision}) => {
      const i = messages.findIndex(m => m.summary.email_id === email_id)
      if (decision === 'allow') messages[i].summary.folder = 'inbox'
      else messages.splice(i, 1)
      return {}
    },
    'email/empty_trash': () => {
      for (let i = messages.length - 1; i >= 0; i--) if (messages[i].summary.folder === 'trash') messages.splice(i, 1)
      return {}
    },
    'email/domain': ({action, domain, catch_all, senders, force}) => {
      if (action === 'claim') {
        const list = Array.isArray(senders) && senders.length ? senders : ['me']
        const entry = {domain_norm: domain, catch_all, senders: list, status: 'pending_verify', outbound_enabled: false,
          members: list.map(local_part => ({ domain_norm: domain, local_part, member_account: ownerAccount, status: 'active', created_at: Date.now(), updated_at: Date.now() })),
          manifest_version: 0,
          dns_records: {
            verify_txt: {host: '_dmsg-verify.' + domain, value: 'fixture-record'},
            mx: [{priority: 10, host: 'mx.example.org'}],
            dkim: [
              {host: 'dkim1._domainkey.' + domain, value: 'dkim1.dkim.example.org'},
              {host: 'dkim2._domainkey.' + domain, value: 'dkim2.dkim.example.org'},
              {host: 'dkim3._domainkey.' + domain, value: 'dkim3.dkim.example.org'}
            ]
          }}
        settings.domains.push(entry)
        return entry
      }
      const entry = settings.domains.find(d => d.domain_norm === domain)
      if (action === 'verify') {
        if (entry.status === 'active_inbound_only') {
          entry.status = 'active_full'
          entry.outbound_enabled = true
          entry.dkim_verified_at = Date.now()
        } else {
          entry.status = 'active_inbound_only'
          entry.dkim_verified_at = null
        }
      }
      if (action === 'update') entry.catch_all = catch_all
      if (action === 'unbind') {
        const hasOther = (entry.members ?? []).some(m => m.member_account !== ownerAccount)
        if (hasOther && !force) throw { code: 'VERSION_CONFLICT', message: 'Domain still has active or pending member prefixes' }
        settings.domains.splice(settings.domains.indexOf(entry), 1)
      }
      return entry
    },
    'email/domain_member': ({action, domain, member_account, prefixes}) => {
      if (action === 'assign') {
        const entry = settings.domains.find(d => d.domain_norm === domain)
        const resolved = member_account === '@mira' ? peer : member_account
        for (const local_part of prefixes ?? []) {
          const existing = entry.members.find(m => m.local_part === local_part)
          if (existing) {
            existing.member_account = resolved
            existing.status = resolved === ownerAccount ? 'active' : 'pending_accept'
          } else {
            entry.members.push({ domain_norm: domain, local_part, member_account: resolved, status: resolved === ownerAccount ? 'active' : 'pending_accept', created_at: Date.now(), updated_at: Date.now() })
          }
        }
        entry.manifest_version = (entry.manifest_version ?? 0) + 1
        return entry
      }
      if (action === 'revoke') {
        const entry = settings.domains.find(d => d.domain_norm === domain)
        entry.members = entry.members.filter(m => !(prefixes ?? []).includes(m.local_part))
        entry.manifest_version = (entry.manifest_version ?? 0) + 1
        return entry
      }
      const idx = settings.domain_bindings.findIndex(b => b.domain_norm === domain)
      if (idx < 0) return {}
      if (action === 'accept') {
        for (const p of settings.domain_bindings[idx].prefixes) p.status = 'active'
        return settings.domain_bindings[idx]
      }
      if (action === 'decline') {
        settings.domain_bindings[idx].prefixes = settings.domain_bindings[idx].prefixes.filter(p => p.status !== 'pending_accept')
        if (settings.domain_bindings[idx].prefixes.length === 0) settings.domain_bindings.splice(idx, 1)
        return {}
      }
      if (action === 'leave') {
        settings.domain_bindings.splice(idx, 1)
        return {}
      }
      return {}
    },
    'email/alias': ({action, alias}) => {
      if (action === 'create') { settings.aliases.push({alias_norm: alias, status: 'active', outbound_enabled: true}); settings.alias_annual_used++ }
      else settings.aliases.find(a => a.alias_norm === alias).status = {pause: 'paused', resume: 'active', destroy: 'tombstoned'}[action]
      return {}
    },
    'email/settings_update': patch => Object.assign(settings, patch),
    'email/publish_key': () => ({}),
    'contacts/set_blocked': ({id, blocked}) => { contacts.find(c => c.id === id).record.blocked = blocked; return {} },
    'contacts/delete': ({id}) => { contacts.splice(contacts.findIndex(c => c.id === id), 1); return {} },
    'contacts/block_external': ({rule, blocked}) => { projection.standalone_blocked_external = blocked ? [rule] : []; return {} },
    'contacts/mark_verified': ({id}) => { contacts.find(c => c.id === id).record.dmsg.verified_at = Date.now(); return {} },
    'contacts/check_safety': () => ({warnings: []}),
    'contacts/import_vcard': () => ({total_cards: 1, imported: 1, updated: 0, skipped: 0}),
    'contacts/export_vcard': () => ({vcard: 'BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Mira Chen\r\nEND:VCARD\r\n'}),
    'email/list': ({ folder }) => messages.map(m => m.summary).filter(s => s.folder === folder),
    'email/thread': ({ email_id }) => {
      const rows = messages.map(m => m.summary).filter(row => ['inbox','sent','archive'].includes(row.folder))
      return ['project', 'sent'].includes(email_id) && rows.some(row => row.email_id === email_id)
        ? [...earlier.map(m => m.summary), ...rows.filter(row => ['project', 'sent'].includes(row.email_id))].sort((a,b) => a.date_ms - b.date_ms)
        : rows.filter(row => row.email_id === email_id)
    },
    'email/counts': () => ({ ...Object.fromEntries(['inbox','screener','sent','archive','trash'].map(f => [f, messages.filter(m => m.summary.folder === f).length])), inbox_unread: 0 }),
    'email/get': ({ email_id, allow_remote_images }) => {
      const found = messages.find(m => m.summary.email_id === email_id) ?? earlier.find(m => m.summary.email_id === email_id)
      if (!found) return null
      const s = found.summary
      const message = { ...found, reply_to: s.source === 'sent' ? s.to : [s.sender_account ?? s.from] }
      if (email_id !== 'html') return message
      return { ...message, reply_to: ['bookings@example.org'], sanitized_html: invitation, attachments: [{filename: 'invite.ics', size: 2048}],
        blocked_remote_images: allow_remote_images ? 0 : 1 }
    },
    'email/search': ({ folder, query }) => messages.filter(m => m.summary.folder === folder && m.summary.subject.toLowerCase().includes(query.toLowerCase())),
    'email/sync': () => ({}), 'email/settings_get': () => settings,
    'email/render_markdown': ({ text = '' }) => {
      const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
      const lines = String(text).split('\n').map((line) => {
        const inline = (s) => esc(s)
          .replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>')
          .replace(/\*(.+?)\*/g, '<em>$1</em>')
          .replace(/~~(.+?)~~/g, '<del>$1</del>')
          .replace(/`([^`]+)`/g, '<code>$1</code>')
        if (line.startsWith('## ')) return `<h2>${inline(line.slice(3))}</h2>`
        if (line.startsWith('> ')) return `<blockquote><p>${inline(line.slice(2))}</p></blockquote>`
        if (line.startsWith('- ')) return `<ul><li>${inline(line.slice(2))}</li></ul>`
        return line.trim() ? `<p>${inline(line)}</p>` : ''
      })
      return { html: lines.filter(Boolean).join('') }
    },
    'email/plan_send': () => ({delivery_plan_id:'fixture', plaintext_smtp:[], expired_pqmail:[], conflicted_pqmail:[], requires_plaintext_confirmation:false}),
    'email/send': () => ({}),
    'email/screener_status': () => ({ used_count: 1, max_count: 100, used_bytes: 76540, max_bytes: 20 * 1048576 }),
    'email/mark': ({ email_id, ...patch }) => Object.assign(messages.find(m => m.summary.email_id === email_id).summary, patch),
    'email/mark_batch': ({ email_ids, ...patch }) => {
      const succeeded = [], skipped = []
      for (const email_id of email_ids ?? []) {
        const entry = messages.find(m => m.summary.email_id === email_id)
        if (!entry || entry.summary.folder === 'screener' || email_id.startsWith('legacy-sent:') || (email_id.startsWith('legacy:') && (patch.folder === 'trash' || patch.starred !== undefined))) {
          skipped.push({ email_id, reason: 'unsupported_action' })
          continue
        }
        Object.assign(entry.summary, patch)
        succeeded.push(email_id)
      }
      return { requested: (email_ids ?? []).length, succeeded, skipped, failed: [] }
    },
    'email/screener_decide_batch': ({ email_ids, decision }) => {
      const succeeded = [], skipped = []
      for (const email_id of email_ids ?? []) {
        const idx = messages.findIndex(m => m.summary.email_id === email_id && m.summary.folder === 'screener')
        if (idx < 0) { skipped.push({ email_id, reason: 'not_in_screener' }); continue }
        if (decision === 'allow') messages[idx].summary.folder = 'inbox'
        else messages.splice(idx, 1)
        succeeded.push(email_id)
      }
      return { requested: (email_ids ?? []).length, succeeded, skipped, failed: [] }
    },
    'contacts/search': ({ query, filter }) => contacts.filter(({record:r}) =>
      (filter !== 'blocked' || r.blocked) && (filter !== 'dmsg' || r.dmsg) &&
      (!filter?.group || r.groups.includes(filter.group)) &&
      [r.nickname, ...r.external_emails.map(e => e.address)].some(s => s.toLowerCase().includes(query.toLowerCase()))
    ).map(entry => ({entry})),
    'contacts/groups': () => ['Design'],
    'contacts/projection': () => ({ projection, pending_jobs: 0 }),
    'contacts/confirm_identity_change': ({id, new_account_id, new_reset_generation}) => {
      const row = contacts.find(c => c.id === id)
      if (new_account_id) row.record.dmsg.account_id = new_account_id
      if (new_reset_generation !== null) row.record.dmsg.known_reset_generation = new_reset_generation
      return row
    },
    'contacts/block_account': () => ({}),
    'contacts/upsert': ({id, input}) => {
      const saved = {id: id ?? 'new', revision: 'r2', record: { ...input, contact_id: id ?? 'new' }}
      const index = contacts.findIndex(c => c.id === id)
      if (index >= 0) contacts[index] = saved
      else contacts.push(saved)
      return saved
    }
  })
}

export async function emailContactsFlow({app, main, shots, methods, calls, hold, waitFor, formMatrix, answer, picks, emit, setSession}) {
  const out = join(shots, 'email-contacts', 'after')
  await mkdir(out, {recursive: true})
  const id = name => main.getByTestId(name)
  const modifier = process.platform === 'darwin' ? 'Meta' : 'Control'
  const go = route => main.evaluate(r => { location.hash = r }, route)
  const window = await app.browserWindow(main)
  const size = (w,h) => window.evaluate((win, [w,h]) => win.setContentSize(w,h), [w,h])
  const capture = async (name, ready) => {
    await ready.waitFor()
    await main.screenshot({path: join(out, name + '.png'), animations: 'disabled'})
  }
  await size(1180,760)
  await go('/inbox')
  const toolbar = id('email-view').locator('header').first()
  const folderTabs = toolbar.getByRole('navigation')
  await folderTabs.locator('button[aria-current="page"]').waitFor()
  assert.equal(await folderTabs.getByRole('button').count(), 5)
  assert.equal(await id('sidebar').locator('[data-testid^="email-folder-"]').count(), 0)
  assert.equal(await id('sidebar').locator('nav button[aria-current="page"]').count(), 1)
  await id('email-folder-inbox').focus()
  const screened = methods['email/get']({ email_id: 'screen' }).summary
  screened.mail_guard = { phishing: { level: 'high', reasons: [
    { code: 'link_text_mismatch', params: ['studio.example.org', 'other.example.net'] }
  ] } }
  await main.keyboard.press('Tab')
  await main.keyboard.press('Enter')
  await id('email-row-screen').click()
  await id('email-guard-warning').waitFor()
  await formMatrix(app, main, out, 'mail-guard', '[data-testid="email-guard-warning"]')
  await id('email-guard-not-spam').press('Enter')
  await id('email-guard-warning').waitFor({ state: 'detached' })
  assert.equal(screened.mail_guard.user_verdict, 'not_spam')
  // Archiving a message opens the next one in view, not a folded one. Suspected spam opened from the
  // group stays in its place there.
  const [project, spam, later] = ['project', 'notes', 'archive'].map(email_id => methods['email/get']({ email_id }).summary)
  spam.mail_guard = { spam: { flagged: true } }
  later.folder = 'inbox'
  const reads = text => id('email-text-body').getByText(text).waitFor()
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  await reads('I have attached the agenda.')
  await id('email-archive-btn').click()
  await reads('The final schedule is ready.')
  const group = id('email-suspected-spam-group')
  assert.ok(!(await group.getByTestId('email-row-notes').isVisible()))
  await group.getByRole('button').first().click()
  await group.getByTestId('email-row-notes').click()
  await reads('Thank you for sharing your notes.')
  await capture('mail-guard-spam-group', group.getByTestId('email-row-notes'))
  delete spam.mail_guard
  later.folder = 'archive'
  project.folder = 'inbox'
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  await capture('01-inbox', id('email-text-body'))
  const tabBounds = await folderTabs.boundingBox()
  const composeBounds = await id('email-compose-btn').boundingBox()
  assert.ok(tabBounds.x + tabBounds.width <= composeBounds.x && composeBounds.y < tabBounds.y + tabBounds.height,
    'folder navigation and compose share a toolbar row')
  await id('sidebar-toggle').click()
  await folderTabs.locator('button[aria-current="page"]').waitFor()
  await id('sidebar-toggle').click()
  await size(760,540)
  await id('email-back').waitFor()
  await capture('02-narrow-reader', id('email-text-body'))
  await id('email-back').press('Enter')
  await id('email-folder-select').press('Enter')
  await id('email-folder-select-menu').locator('[data-value="sent"]').press('Enter')
  await id('email-row-sent').waitFor()
  await size(1180,760)
  await id('email-folder-sent').waitFor()
  assert.equal(await id('email-folder-sent').getAttribute('aria-current'), 'page')
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  await main.keyboard.press(modifier + '+n')
  await id('email-compose-to').fill('@mira')
  await capture('03-compose', id('email-compose-body'))
  await id('email-pick-to').click()
  await capture('04-picker', id('contact-picker-dialog').getByText('Mira Chen').first())
  await main.keyboard.press('Escape')
  await id('contact-picker-dialog').waitFor({state:'detached'})
  await main.keyboard.press('Escape')
  await id('email-compose-dialog').waitFor({state:'detached'})
  await id('email-folder-screener').click()
  await id('email-row-screen').click()
  await capture('05-screener', id('email-screener-card'))
  const contactRules = methods['contacts/projection']().projection
  contactRules.standalone_blocked_external.push('studio.example')
  await go('/contacts')
  await id('contact-row-mira').click()
  await capture('06-contact', id('contact-detail'))
  const composeMenu = id('contact-compose')
  await composeMenu.press('ArrowDown')
  const blockedMail = main.getByRole('menuitem', { name: 'mira@studio.example', exact: true })
  await blockedMail.waitFor()
  assert.ok(await blockedMail.isDisabled())
  assert.ok(await main.getByRole('menuitem', { name: '@mira', exact: true }).isEnabled())
  await formMatrix(app, main, out, 'contact-address-popover', '[role="menu"]')
  await main.keyboard.press('Escape')
  assert.ok(await composeMenu.evaluate(el => el === document.activeElement))
  await composeMenu.press('ArrowDown')
  await main.getByRole('menuitem', { name: '@mira', exact: true }).press('Enter')
  assert.equal(await id('email-compose-to').inputValue(), '@mira')
  const contactAccount = methods['contacts/search']({query:'Mira',filter:'dmsg'})[0].entry.record.dmsg.account_id
  await id('email-compose-body').fill('Draft for the same account')
  await go('/contacts')
  await go('/inbox?to=' + contactAccount)
  assert.equal(await id('email-compose-body').inputValue(), 'Draft for the same account')
  await id('email-compose-body').fill('')
  contactRules.standalone_blocked_external = []
  await go('/contacts')
  await id('contact-row-mira').click()
  await size(760,540)
  await capture('07-narrow-contact', id('contact-detail'))
  await size(1180,760)
  await id('contacts-new').click()
  await capture('08-contact-editor', id('contact-nickname-input'))
  await main.keyboard.press('Escape')
  await id('contacts-vcard').click()
  await capture('09-vcard', id('contacts-vcard-input'))
  await main.keyboard.press('Escape')
  await id('contacts-tab-blocked').click()
  await capture('10-blocked', id('contacts-tab-blocked'))
  await go('/settings/email')
  const settingsPage = id('email-settings-view')
  await settingsPage.getByRole('heading', {name:'Receive Policy & Keys'}).waitFor()
  assert.deepEqual(await settingsPage.getByRole('heading', {level:2}).allTextContents(),
    ['Custom Domains (BYOD)', 'Privacy Aliases', 'Receive Policy & Keys', 'Inbox categories', 'Spam filtering', 'Sending and mailbox changes'])
  await id('email-add-domain-btn').click()
  await capture('11-domain', id('email-domain-input'))
  await main.keyboard.press('Escape')
  await id('email-add-alias-btn').click()
  await capture('12-alias', id('email-alias-dialog'))
  await main.keyboard.press('Escape')
  await capture('13-email-settings', settingsPage)
  const dialog = () => main.getByRole('dialog').last()
  const close = async () => { await main.keyboard.press('Escape'); await main.getByRole('dialog').waitFor({state: 'detached'}) }
  const fail = () => { throw {code: 'UNAVAILABLE', message: 'fixture unavailable'} }
  const callCount = method => calls.filter(c => c.method === method).length
  const latest = method => calls.filter(c => c.method === method).at(-1)?.params
  const matrix = async (name, selector) => {
    // Earlier actions' toasts should not cover the independent screen being inspected.
    await main.evaluate(() => document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]').forEach(button => button.click()))
    await formMatrix(app, main, out, name, selector)
  }
  // Each screenshot also checks the content and window for horizontal overflow.
  await formMatrix(app, main, out, 'email-settings', '[data-testid="email-settings-view"]', [['zh', 'light', 1280, 900]])
  await matrix('policy', '[data-testid="email-policy-section"]')
  await id('email-add-domain-btn').click()
  await id('email-domain-input').fill('studio.example')
  const domainMethod = methods['email/domain']
  methods['email/domain'] = fail
  await dialog().getByText('Continue to DNS records').click()
  await dialog().getByRole('alert').waitFor()
  assert.equal(await id('email-domain-input').inputValue(), 'studio.example')
  methods['email/domain'] = domainMethod
  await dialog().getByText('Continue to DNS records').click()
  await dialog().getByText('fixture-record', {exact:true}).waitFor()
  await screenshot('14-dns-records')
  const dialogCopyCheck = await dialog().evaluate((el) => {
    const buttons = [...el.querySelectorAll('button')].filter(b => b.textContent?.trim() === 'Copy')
    return buttons.map(b => {
      const style = getComputedStyle(b)
      const rect = b.getBoundingClientRect()
      const svg = b.querySelector('svg')?.getBoundingClientRect()
      return {
        display: style.display,
        alignItems: style.alignItems,
        mono: /monospace/i.test(style.fontFamily),
        deltaY: svg ? Math.abs((svg.top + svg.height / 2) - (rect.top + rect.height / 2)) : 99
      }
    })
  })
  assert.equal(dialogCopyCheck.length, 8)
  for (const item of dialogCopyCheck) {
    assert.ok(item.display === 'flex' || item.display === 'inline-flex', `unexpected display ${item.display}`)
    assert.equal(item.alignItems, 'center')
    assert.equal(item.mono, false)
    assert.ok(item.deltaY <= 1.5, `CopyButton icon misaligned by ${item.deltaY}px`)
  }
  await dialog().getByRole('button', {name:'Verify DNS'}).click()
  await dialog().getByText('Receiving is active. Complete DKIM setup and verify DNS again to enable sending.').waitFor()
  await dialog().getByRole('button', {name:'Done'}).click()
  const domainRow = id('email-settings-view').locator('div.rounded-xl').filter({hasText:'studio.example'}).first()
  await domainRow.getByText('Inbound only', {exact:true}).waitFor()
  await domainRow.getByText('Receiving is active. Complete DKIM setup and verify DNS again to enable sending.').waitFor()
  await main.evaluate(() => document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]').forEach(button => button.click()))
  await formMatrix(app, main, out, 'email-domain-inbound', '[data-testid="email-settings-view"]', [
    ['zh', 'light', 1180, 760],
    ['zh', 'dark', 1180, 760],
    ['ar', 'dark', 1180, 760],
    ['en', 'light', 760, 540]
  ])
  await size(1180, 760)
  await domainRow.getByRole('button', {name:'Verify DNS'}).click()
  await dialog().getByText('dkim1.dkim.example.org', {exact:true}).waitFor()
  await dialog().getByRole('button', {name:'Verify DNS'}).click()
  await dialog().getByText('Domain DNS verified').waitFor()
  await dialog().getByRole('button', {name:'Done'}).click()
  await domainRow.getByText('Active (Send & Receive)', {exact:true}).waitFor()
  assert.equal(await domainRow.getByRole('button', {name:'Verify DNS'}).count(), 0)
  // Delegate prefixes to a member account and verify both owner delegation and shared domain bindings.
  await id('email-domain-assign-btn-studio.example').click()
  await id('email-domain-member-account').fill('@mira')
  await id('email-domain-member-prefixes').fill('mira, design')
  await id('email-domain-assign-submit').click()
  await domainRow.getByText('mira@studio.example', {exact:true}).waitFor()
  await domainRow.getByText('design@studio.example', {exact:true}).waitFor()
  await domainRow.getByText('Pending acceptance').first().waitFor()
  // Also populate a shared domain binding so both sections are captured across themes/locales/RTL/narrow.
  const currentSettings = methods['email/settings_get']()
  currentSettings.domain_bindings.push({
    domain_norm: 'acme.example',
    owner_account: 'miraowner0123456789ab',
    domain_status: 'active_full',
    reputation_suspended: false,
    dkim_verified_at: Date.now(),
    checked_at: Date.now(),
    outbound_enabled: true,
    is_catch_all_target: false,
    is_postmaster_target: false,
    synced_at: Date.now(),
    prefixes: [{ local_part: 'alice', status: 'pending_accept', created_at: Date.now(), updated_at: Date.now() }]
  })
  await go('/settings')
  await go('/settings/email')
  const sharedSection = id('email-shared-domains-section')
  await sharedSection.getByText('acme.example', {exact:true}).waitFor()
  await sharedSection.getByText(/alice@acme\.example/).waitFor()
  await main.evaluate(() => document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]').forEach(button => button.click()))
  await formMatrix(app, main, out, 'email-domain-members', '[data-testid="email-settings-view"]', [
    ['en', 'light', 1180, 760],
    ['en', 'dark', 1180, 760],
    ['zh', 'light', 1180, 760],
    ['ar', 'dark', 1180, 760],
    ['en', 'light', 760, 540]
  ])
  await size(1180, 760)
  // Accept pending shared domain prefix and then leave.
  await sharedSection.getByRole('button', {name:'Accept'}).click()
  await waitFor(() => latest('email/domain_member')?.action === 'accept' && latest('email/domain_member')?.domain === 'acme.example')
  await sharedSection.getByText('alice@acme.example', {exact:true}).waitFor()
  await sharedSection.getByRole('button', {name:'Leave domain'}).click()
  await dialog().getByRole('button', {name:'Leave domain'}).click()
  await sharedSection.waitFor({state:'detached'})
  // Revoke one delegated prefix, leaving mira@studio.example so Unbind tests the force-unbind confirmation.
  const domainRowAfter = id('email-settings-view').locator('div.rounded-xl').filter({hasText:'studio.example'}).first()
  const designRow = domainRowAfter.locator('div.rounded-lg').filter({hasText:'design@studio.example'}).first()
  await designRow.getByRole('button', {name:'Revoke'}).click()
  await dialog().getByRole('button', {name:'Revoke'}).click()
  await designRow.waitFor({state:'detached'})
  const aliasCopyCheck = await id('email-settings-view').evaluate((el) => {
    const btn = [...el.querySelectorAll('button')].find(b => b.textContent?.trim() === 'Copy')
    if (!btn) return null
    const style = getComputedStyle(btn)
    const rect = btn.getBoundingClientRect()
    const svg = btn.querySelector('svg')?.getBoundingClientRect()
    return {
      display: style.display,
      alignItems: style.alignItems,
      mono: /monospace/i.test(style.fontFamily),
      deltaY: svg ? Math.abs((svg.top + svg.height / 2) - (rect.top + rect.height / 2)) : 99
    }
  })
  assert.ok(aliasCopyCheck && (aliasCopyCheck.display === 'flex' || aliasCopyCheck.display === 'inline-flex'))
  assert.equal(aliasCopyCheck.alignItems, 'center')
  assert.equal(aliasCopyCheck.mono, false)
  assert.ok(aliasCopyCheck.deltaY <= 1.5, `alias CopyButton icon misaligned by ${aliasCopyCheck.deltaY}px`)
  await id('email-settings-view').getByText('Unbind domain').click()
  await dialog().getByText('studio.example', {exact:true}).waitFor()
  await dialog().getByText(/1 other member account/).waitFor()
  methods['email/domain'] = fail
  await dialog().getByRole('button', {name:'Unbind domain'}).click()
  await id('confirmation-error').waitFor()
  methods['email/domain'] = domainMethod
  await dialog().getByRole('button', {name:'Retry'}).click()
  await waitFor(() => latest('email/domain')?.action === 'unbind' && latest('email/domain')?.force === true)
  await id('email-add-domain-btn').waitFor()
  await id('email-add-alias-btn').click()
  await dialog().getByText('Custom', {exact:true}).click()
  await main.locator('#email-alias-input').fill('notes-alias')
  const aliasMethod = methods['email/alias']
  methods['email/alias'] = fail
  await dialog().getByRole('button', {name:'Create alias', exact:true}).click()
  await dialog().getByRole('alert').waitFor()
  assert.equal(await main.locator('#email-alias-input').inputValue(), 'notes-alias')
  methods['email/alias'] = aliasMethod
  await dialog().getByRole('button', {name:'Create alias', exact:true}).click()
  await id('email-settings-view').getByText('notes-alias@dmsg.net').waitFor()
  const aliasRow = id('email-settings-view').locator('div.rounded-xl').filter({hasText:'notes-alias@dmsg.net'}).last()
  await aliasRow.getByRole('switch').click()
  await waitFor(() => latest('email/alias')?.action === 'pause')
  await aliasRow.getByRole('switch').click()
  await waitFor(() => latest('email/alias')?.action === 'resume')
  await aliasRow.getByRole('button', {name:'Destroy permanently'}).click()
  await dialog().getByText('notes-alias@dmsg.net', {exact:true}).waitFor()
  await dialog().getByRole('button', {name:'Destroy permanently'}).click()
  await aliasRow.waitFor({state:'detached'})
  await id('email-external-policy').locator('[data-value="external_off"]').click()
  await waitFor(() => latest('email/settings_update')?.external_policy === 'external_off')
  await size(1000, 600)
  await id('email-external-policy-select').press('Enter')
  await id('email-external-policy-select-menu').locator('[data-value="external_screener"]').press('Enter')
  await waitFor(() => latest('email/settings_update')?.external_policy === 'external_screener')
  assert.equal(await settingsPage.getByRole('heading', {level:2}).count(), 6)
  await size(1180, 760)
  await id('email-settings-view').getByRole('button', {name:'Publish key'}).click()
  await waitFor(() => latest('email/publish_key')?.rotate === false)
  await id('email-settings-view').getByRole('button', {name:'Rotate key'}).click()
  await dialog().getByRole('button', {name:'Rotate key'}).click()
  await waitFor(() => latest('email/publish_key')?.rotate === true)
  await go('/inbox')
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  await id('email-recipients').getByRole('button').click()
  await id('email-recipients').locator('dd').getByText('team@example.org').waitFor()
  const history = id('email-thread-select')
  const historyMenu = id('email-thread-select-menu')
  const previousMail = id('email-thread-previous')
  const nextMail = id('email-thread-next')
  const focusedMail = async key => waitFor(() => historyMenu.evaluate((el, key) => {
    const row = document.activeElement
    const box = el.getBoundingClientRect()
    const rect = row.getBoundingClientRect()
    return row.getAttribute('data-value') === key && rect.top >= box.top && rect.bottom <= box.bottom
  }, key))
  await history.getByText('14 / 14').waitFor()
  assert.equal(await nextMail.isDisabled(), true)
  const threadReads = callCount('email/thread')
  const messageReads = callCount('email/get')
  await history.press('Enter')
  await focusedMail('project')
  assert.equal(await historyMenu.getByRole('menuitemradio', { checked:true }).count(), 1)
  assert.equal(await historyMenu.evaluate(el => el.scrollWidth <= el.clientWidth), true)
  await screenshot('22-thread-menu')
  await main.keyboard.press('ArrowUp')
  await focusedMail('sent')
  assert.equal(callCount('email/get'), messageReads, 'browsing headers never opens another message')
  await main.keyboard.press('Enter')
  await historyMenu.waitFor({state:'detached'})
  await id('email-text-body').getByText('See you on Thursday.').waitFor()
  await history.getByText('13 / 14').waitFor()
  assert.equal(await id('email-row-project').getAttribute('aria-current'), 'true')
  await main.keyboard.press(modifier + '+r')
  assert.equal(await id('email-compose-to').inputValue(), 'team@example.org')
  await close()
  await nextMail.click()
  await id('email-text-body').getByText(/attached the agenda/).waitFor()
  const releaseSent = hold('email/get', p => p.email_id === 'sent')
  await previousMail.click()
  await waitFor(() => latest('email/get')?.email_id === 'sent')
  await previousMail.click()
  await id('email-text-body').getByText(/sample prints/).waitFor()
  await releaseSent()
  await history.click()
  await focusedMail('earlier-11')
  await main.keyboard.press('Escape')
  await historyMenu.waitFor({state:'detached'})
  await waitFor(() => history.evaluate(el => document.activeElement === el))
  await id('email-text-body').getByText(/sample prints/).waitFor()
  await history.press('Enter')
  await focusedMail('earlier-11')
  await main.keyboard.press('Home')
  await focusedMail('earlier-0')
  await main.keyboard.press('Enter')
  await id('email-text-body').getByText(/Print 50/).waitFor()
  assert.equal(await previousMail.isDisabled(), true)
  await id('email-detail-pane').evaluate(el => el.scrollTop = el.scrollHeight)
  assert.equal(await id('email-thread').evaluate(el => {
    const pane = el.parentElement
    return pane.scrollTop > 0 && el.getBoundingClientRect().top >= pane.getBoundingClientRect().top
  }), true)
  await id('email-thread-latest').click()
  await id('email-text-body').getByText(/attached the agenda/).waitFor()
  assert.equal(await id('email-detail-pane').evaluate(el => el.scrollTop), 0)
  assert.equal(callCount('email/thread'), threadReads, 'switching messages reuses the current thread')
  await screenshot('22-thread')
  const saved = join(picks, 'agenda.txt')
  await answer('__save', saved)
  await id('email-save-attachment').click()
  await waitFor(async () => (await readFile(saved,'utf8').catch(() => '')) === 'Thursday agenda\n10:00 — Design review')
  await id('email-attachments').getByRole('button', {name:/Design proofs/}).click()
  await id('link-host').getByText('files.example.org').waitFor()
  await close()
  const unread = id('email-message-actions').getByRole('button', {name:'Unread', exact:true})
  await unread.click()
  await waitFor(async () => await unread.getAttribute('aria-pressed') === 'true')
  await id('email-folder-sent').click()
  await id('email-row-sent').click()
  await history.press('Enter')
  await focusedMail('sent')
  await id('email-thread-project').click()
  await id('email-reader-heading').getByText('Design review on Thursday', {exact:true}).waitFor()
  await waitFor(() => latest('email/mark')?.email_id === 'project' && latest('email/mark')?.read === true)
  await waitFor(async () => await unread.getAttribute('aria-pressed') === 'false')
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  const star = id('email-message-actions').getByRole('button', {name:'Toggle star'})
  await star.click()
  await waitFor(async () => await star.getAttribute('aria-pressed') === 'true')
  await id('email-message-actions').getByRole('button', {name:'Archive', exact:true}).click()
  await id('email-row-project').waitFor({state:'detached'})
  await id('email-folder-archive').click()
  await id('email-row-project').click()
  await id('email-message-actions').getByRole('button', {name:'Move to Inbox'}).click()
  await id('email-row-project').waitFor({state:'detached'})
  await id('email-folder-inbox').click()
  await id('email-row-project').focus()
  await main.keyboard.press('Tab')
  const quickRead = id('email-quick-read-project')
  assert.ok(await quickRead.evaluate(el => el === document.activeElement))
  await id('email-row-notes').hover()
  await id('email-quick-notes').waitFor()
  assert.ok(await quickRead.evaluateAll(els => els.includes(document.activeElement)), 'hovering another row preserves keyboard focus')
  await main.keyboard.press('Shift+Tab')
  await main.keyboard.press('ArrowDown')
  assert.equal(await id('email-row-notes').evaluate(el => el === document.activeElement), true)
  await main.keyboard.press('Enter')
  await id('email-reader-heading').getByText('Notes from the field').waitFor()
  await id('email-recipients').getByRole('button', {name:/Cc.*editorial@example.org/i}).waitFor()
  const search = id('email-search-input')
  const release = hold('email/search', p => p.query === 'Design')
  await search.fill('Design')
  await waitFor(() => latest('email/search')?.query === 'Design')
  assert.ok(await id('email-list').evaluate(list => list.inert || !list.querySelector('[data-testid="email-row-notes"]')))
  await search.fill('absent')
  await release()
  await id('email-list-pane').getByText('Nothing matches').waitFor()
  assert.equal(await id('email-text-body').count(), 0)
  await search.fill('Design')
  await id('email-row-project').waitFor()
  const searchMethod = methods['email/search']
  methods['email/search'] = fail
  await search.fill('retry')
  await id('email-list-pane').getByRole('alert').waitFor()
  assert.equal(await id('email-row-project').count(), 0)
  methods['email/search'] = searchMethod
  await id('email-list-pane').getByRole('button', {name:'Retry'}).click()
  await id('email-list-pane').getByText('Nothing matches').waitFor()
  await id('email-list-pane').getByText('Clear search').click()
  // Switching folders clears the search too: the old folder's results never stay while the new list loads.
  await search.fill('Design')
  await waitFor(() => latest('email/search')?.query === 'Design')
  await id('email-row-project').waitFor()
  const releaseArchive = hold('email/list', p => p?.folder === 'archive')
  await id('email-folder-archive').click()
  await waitFor(() => latest('email/list')?.folder === 'archive')
  await id('email-row-project').waitFor({ state: 'detached', timeout: 3000 })
  await releaseArchive()
  await id('email-row-archive').waitFor()

  await go('/inbox?open=archive')
  await id('email-reader-heading').getByText('February workshop').waitFor()
  assert.equal(await id('email-folder-archive').getAttribute('aria-current'), 'page')
  // A local refresh can push the open message beyond the first page.
  const list = methods['email/list']
  methods['email/list'] = params => {
    const rows = list(params)
    if (params.folder !== 'archive') return rows
    const newer = Array.from({ length: 101 }, (_, i) => ({ ...rows[0], email_id: 'newer-' + i, subject: 'Newer ' + i }))
    return [...newer, ...rows.filter(row => row.email_id === params.selected)]
  }
  emit('email/changed')
  await id('email-row-newer-0').waitFor()
  assert.equal(await id('email-row-archive').count(), 0)
  assert.equal(latest('email/list').selected, 'archive')
  await id('email-reader-heading').getByText('February workshop').waitFor()
  methods['email/list'] = list
  emit('email/changed')
  await id('email-row-archive').waitFor()
  const frame = id('email-html-frame')
  const body = frame.contentFrame()
  const originalGet = methods['email/get']
  const sample = async html => {
    methods['email/get'] = p => p.email_id === 'html' ? {...originalGet(p), sanitized_html: html} : originalGet(p)
    await id('email-row-html').click()
  }
  await sample('<div><span class="dmsg-blocked-img"></span>&nbsp;</div>')
  await id('email-text-body').getByText(/gallery layouts/).waitFor()
  await id('email-row-archive').click()
  await sample(`<table role="presentation"><tr><td>
    <table><thead><tr><th>Item</th><th>Quantity</th></tr></thead><tbody><tr><td>Prints</td><td>8</td></tr></tbody></table>
    <table><tr><td>Frames</td><td>2</td></tr><tr><td>Mounts</td><td>4</td></tr></table>
    <p><a href="mailto:studio@example.org">Email</a> <a href="https://studio.example/prints">View prints</a></p>
  </td></tr></table>`)
  await body.getByText('Prints', {exact:true}).waitFor()
  assert.equal(await body.getByRole('table').count(), 2)
  assert.equal(await body.getByText('Mounts').evaluate(el => getComputedStyle(el).borderTopWidth), '1px')
  assert.equal(await body.getByText('Email', {exact:true}).getAttribute('href'), null)
  const previousLink = await body.getByText('View prints').getAttribute('href')
  await screenshot('15-data-tables')
  await id('email-row-archive').click()
  await sample(`<table role="presentation">
    <tr><td><a href="https://rsvp.example/confirm">Confirm attendance</a></td><td>&nbsp;</td></tr>
    <tr><td><a href="https://banner.example/open"><img src="https://banner.example/hero.png"></a></td></tr>
  </table>`)
  await body.getByText('Confirm attendance', {exact:true}).waitFor()
  assert.equal(await body.getByText('Confirm attendance', {exact:true}).evaluate(el => el.classList.contains('mail-action')), true)
  await body.getByText('rsvp.example', {exact:true}).waitFor()
  assert.equal(await body.locator('a:has(img)').evaluate(el => el.classList.contains('mail-action')), false)
  assert.equal(await body.getByText('banner.example', {exact:true}).count(), 0)
  await id('email-row-archive').click()
  methods['email/get'] = originalGet
  await id('email-row-html').click()
  await id('email-remote-images-notice').waitFor()
  const recipients = id('email-recipients')
  const shownTo = recipients.getByRole('button', {name:/To.*team@example.org/i})
  await shownTo.click()
  await recipients.locator('dt').getByText('Recipient · SMTP', {exact:true}).waitFor()
  await recipients.locator('dd').getByText('design-studio@dmsg.net', {exact:true}).waitFor()
  await shownTo.click()
  const joinMeeting = body.getByText('Join with Google Meet')
  await joinMeeting.waitFor()
  assert.equal(await frame.getAttribute('sandbox'), '')
  assert.equal(await frame.evaluate(el => el.contentDocument === null), true)
  assert.equal(await body.locator('td').evaluateAll(cells => cells.every(cell =>
    getComputedStyle(cell).borderWidth === '0px' && getComputedStyle(cell).fontSize === getComputedStyle(document.body).fontSize)), true)
  assert.equal(await body.locator('body').evaluate(el => el.offsetHeight <= innerHeight + 1), true)
  assert.equal(await body.locator('a').evaluateAll(links => links.every(a =>
    a.href.startsWith('about:srcdoc#mail-') && !a.target)), true)
  assert.equal(await joinMeeting.getAttribute('title'), 'meet.google.com')
  await body.getByText('meet.google.com', {exact:true}).waitFor()
  await window.evaluate((win, url) => win.webContents.send('dmsg:mail-link', url), previousLink)
  const opened = await app.evaluate(() => globalThis.__opened.length)
  // Escape belongs to the modal once focus has crossed the frame boundary.
  const cancelLink = async host => {
    await id('link-host').getByText(host).waitFor()
    await waitFor(() => id('link-confirm').evaluate(el => el.contains(document.activeElement)))
    await close()
  }
  await joinMeeting.press('Enter')
  await cancelLink('meet.google.com')
  await body.getByText('Exhibition schedule').click()
  await cancelLink('studio.example')
  assert.equal(await app.evaluate(() => globalThis.__opened.length), opened)
  await body.getByText('Yes', {exact:true}).click()
  await id('link-host').getByText('calendar.example').waitFor()
  await id('link-open').click()
  await waitFor(async () => await app.evaluate(() => globalThis.__opened.at(-1)) === 'https://calendar.example/rsvp?answer=yes')
  await app.evaluate(() => globalThis.__opened.pop())
  await matrix('html-invitation', '[data-testid="email-html-frame"]')
  await id('email-load-remote-images').click()
  await id('email-remote-images-notice').waitFor({state:'detached'})
  await id('email-row-archive').click()
  await id('email-row-html').click()
  await id('email-remote-images-notice').waitFor()
  await screenshot('15-html-reader')
  await id('email-reply-btn').click()
  assert.match(await id('email-from-select').innerText(), /design-studio@dmsg.net/)
  assert.equal(await id('email-compose-to').inputValue(), 'bookings@example.org')
  await close()
  const reopen = methods['email/get']
  methods['email/get'] = p => p.email_id === 'missing' ? fail() : reopen(p)
  await go('/inbox?open=missing')
  await id('email-detail-pane').getByRole('alert').waitFor()
  assert.equal(await id('email-text-body').count(), 0)
  methods['email/get'] = reopen
  await id('email-folder-sent').click()
  await id('email-row-sent').click()
  await id('email-reply-btn').click()
  assert.equal(await id('email-compose-to').inputValue(), 'team@example.org')
  await id('email-compose-body').fill('Reply draft for the sent message')
  await close()
  await id('email-compose-btn').click()
  assert.equal(await id('email-compose-body').inputValue(), '')
  await id('email-compose-to').fill('mira')
  await id('email-invalid-recipient').waitFor()
  assert.equal(await id('email-compose-send').isDisabled(), true)
  await id('email-compose-to').fill('@mira')
  await id('email-recipient-preview').waitFor()
  await id('email-compose-to').fill('design-studio@dmsg.net')
  await id('email-recipient-preview').getByText(/checks each recipient/).waitFor()
  await id('email-compose-to').fill('')
  await id('email-pick-to').click()
  const picker = id('contact-picker-search')
  await picker.fill('Mira')
  await main.getByRole('option').nth(1).waitFor()
  await picker.press('ArrowDown')
  await picker.press('Enter')
  assert.equal(await id('email-compose-to').inputValue(), 'mira@studio.example')
  await waitFor(() => id('email-pick-to').evaluate(el => el === document.activeElement))
  await id('email-compose-body').fill('Please keep this draft')
  await matrix('compose', '[data-testid="email-compose-dialog"]')
  const send = methods['email/send']
  methods['email/send'] = fail
  const plan = methods['email/plan_send']
  methods['email/plan_send'] = () => ({
    delivery_plan_id: 'confirmed-plan', plaintext_smtp: ['mira@studio.example'], requires_plaintext_confirmation: true
  })
  const beforeConsent = callCount('email/send')
  const confirmGroup = id('email-plaintext-group-confirm')
  await id('email-compose-send').click()
  await confirmGroup.getByText(/mira@studio.example/).waitFor()
  const cancel = confirmGroup.getByRole('button', {name:'Cancel'})
  await waitFor(() => cancel.evaluate(el => el === document.activeElement))
  await screenshot('20-plaintext-confirmation')
  await cancel.press('Enter')
  assert.equal(callCount('email/send'), beforeConsent)
  await id('email-compose-send').click()
  await id('email-plaintext-group-confirm-confirm').press('Enter')
  await waitFor(() => callCount('email/send') === beforeConsent + 1)
  assert.equal(latest('email/send').input.delivery_plan_id, 'confirmed-plan')
  assert.equal(latest('email/send').input.confirm_plaintext_recipients, true)
  assert.equal(latest('email/send').input.body_format, 'plain')
  methods['email/plan_send'] = plan
  await id('email-compose-error').waitFor()
  assert.equal(await id('email-compose-body').inputValue(), 'Please keep this draft')
  methods['email/send'] = () => { throw {code:'EMAIL_SENDER_REQUIRED', message:'EMAIL_SENDER_REQUIRED'} }
  await id('email-compose-send').click()
  await id('email-compose-error').getByText(/Select an outbound email address/).waitFor()
  methods['email/send'] = () => { throw {code:'EMAIL_OUTBOUND_PLAN_REQUIRED', message:'EMAIL_OUTBOUND_PLAN_REQUIRED'} }
  await id('email-compose-send').click()
  await id('email-compose-error').getByText(/requires a paid plan/).waitFor()
  methods['email/send'] = () => ({undelivered: [{recipient:'mira@studio.example'}]})
  await id('email-compose-send').click()
  await id('email-partly-delivered-toast').getByRole('button').click()
  await id('email-compose-btn').click()
  await id('email-compose-to').fill('@mira')
  await id('email-compose-body').fill('Check the send result first')
  methods['email/send'] = () => { throw {code:'EXECUTION_UNKNOWN', message:'fixture lost reply'} }
  await id('email-compose-send').click()
  await id('email-compose-uncertain').getByText(/Check Sent before sending/).waitFor()
  assert.equal(await id('email-compose-send').isDisabled(), true)
  const uncertainWrites = callCount('email/send')
  await screenshot('20-uncertain-send')
  await id('email-compose-uncertain').getByRole('button').click()
  await id('email-compose-dialog').waitFor({state:'detached'})
  assert.equal(callCount('email/send'), uncertainWrites)
  assert.equal(await id('email-folder-sent').getAttribute('aria-current'), 'page')
  await id('email-compose-btn').click()
  assert.equal(await id('email-compose-body').inputValue(), 'Check the send result first')
  await close()
  methods['email/send'] = send
  await id('email-reply-btn').click()
  assert.equal(await id('email-compose-body').inputValue(), 'Reply draft for the sent message')
  await close()

  // Semantic Markdown rich-text authoring, live preview, and markdown send payload.
  await id('email-compose-btn').click()
  await id('email-compose-to').fill('@mira')
  await id('email-compose-subject').fill('Release notes')
  await id('email-compose-body').fill('## Summary\n\nShip v2.2 with notes.\n\n> Verified on all platforms.')
  await id('email-compose-format-toggle').click()
  await id('email-format-toolbar').waitFor()
  await id('email-compose-body').evaluate((el) => {
    const idx = el.value.indexOf('v2.2')
    el.focus()
    el.setSelectionRange(idx, idx + 4)
  })
  await id('email-format-bold').click()
  assert.ok((await id('email-compose-body').inputValue()).includes('**v2.2**'))
  await screenshot('20b-compose-richtext-write')
  await id('email-compose-mode').locator('[data-value="preview"]').click()
  await id('email-compose-preview-frame').waitFor()
  await waitFor(async () => {
    const srcdoc = await id('email-compose-preview-frame').getAttribute('srcdoc')
    return Boolean(srcdoc && srcdoc.includes('<strong>v2.2</strong>') && srcdoc.includes('<h2>Summary</h2>'))
  })
  await id('email-compose-mode').locator('[data-value="write"]').click()
  const revised = '## Revised\n\nShip **v2.2** tomorrow.'
  await id('email-compose-body').fill(revised)
  const releasePreview = hold('email/render_markdown', p => p.text === revised)
  await id('email-compose-mode').locator('[data-value="preview"]').click()
  await waitFor(() => latest('email/render_markdown')?.text === revised)
  assert.equal(await id('email-compose-preview-frame').count(), 0)
  await releasePreview()
  await id('email-compose-preview-frame').waitFor()
  assert.ok((await id('email-compose-preview-frame').getAttribute('srcdoc')).includes('<h2>Revised</h2>'))
  const renderMarkdown = methods['email/render_markdown']
  methods['email/render_markdown'] = () => { throw { code: 'EMAIL_TOO_LARGE', message: 'too large' } }
  await id('email-compose-mode').locator('[data-value="write"]').click()
  await id('email-compose-mode').locator('[data-value="preview"]').click()
  await id('email-compose-preview-error').getByText('This message is too long.').waitFor()
  assert.equal(await id('email-compose-preview').count(), 0)
  assert.equal(await id('email-compose-send').isDisabled(), true)
  methods['email/render_markdown'] = renderMarkdown
  await id('email-compose-preview-retry').click()
  await id('email-compose-preview-frame').waitFor()
  assert.equal(await id('email-compose-send').isDisabled(), false)
  await matrix('compose-richtext', '[data-testid="email-compose-dialog"]')
  const beforeRichSend = callCount('email/send')
  await id('email-compose-send').click()
  await id('email-compose-dialog').waitFor({state:'detached'})
  await waitFor(() => callCount('email/send') === beforeRichSend + 1)
  assert.equal(latest('email/send').input.body_format, 'markdown')
  assert.ok(latest('email/send').input.text.includes('**v2.2**'))
  await id('email-folder-screener').click()
  await id('email-row-screen').click()
  await id('email-screener-block').click()
  await id('email-screener-confirm').getByText('studio@example.org', {exact:true}).waitFor()
  await close()
  assert.equal(callCount('email/screener_decide'), 0)
  await id('email-screener-allow-once').click()
  await waitFor(() => latest('email/screener_decide')?.allow_sender === false)
  await id('email-folder-trash').click()
  await id('email-empty-trash-btn').click()
  const empty = methods['email/empty_trash']
  methods['email/empty_trash'] = () => { throw {code:'EXECUTION_UNKNOWN', message:'fixture'} }
  await id('email-empty-confirm-confirm').click()
  await id('confirmation-review').click()
  assert.equal(callCount('email/empty_trash'), 1)
  methods['email/empty_trash'] = empty
  await id('email-empty-trash-btn').click()
  await id('email-empty-confirm-confirm').click()
  await id('email-list-pane').getByText('No emails here').waitFor()

  await go('/contacts')
  const contactSearch = id('contacts-search')
  await id('contact-row-mira').click()
  await id('contact-detail').waitFor()
  const searchContacts = methods['contacts/search']
  methods['contacts/search'] = fail
  await contactSearch.fill('retry')
  await id('contacts-view').getByRole('alert').waitFor()
  assert.equal(await id('contact-detail').count(), 0)
  methods['contacts/search'] = searchContacts
  await contactSearch.fill('absent')
  await id('contacts-filter-empty').waitFor()
  assert.equal(await id('contacts-empty').count(), 0)
  await id('contacts-filter-empty').getByText('Clear search').click()
  await id('contact-row-mira').click()
  const handle = id('contact-copy-handle')
  assert.equal(await handle.innerText(), '@mira')
  // Visible identifiers use the renderer clipboard. Keep the user's pasteboard intact.
  await main.evaluate(() => {
    navigator.clipboard.writeText = async value => { window.__copiedHandle = value }
  })
  try {
    await handle.press('Enter')
    await waitFor(async () => await handle.getAttribute('data-copied') === 'true')
    assert.equal(await main.evaluate(() => window.__copiedHandle), '@mira')
  } finally {
    await main.evaluate(() => { delete navigator.clipboard.writeText; delete window.__copiedHandle })
  }
  await id('contact-detail').getByRole('button', {name:'Settings', exact:true}).press('Enter')
  assert.equal(await id('contact-detail').getByRole('switch').count(), 2)
  const editContact = id('contact-detail').getByRole('button', {name:'Edit', exact:true})
  await editContact.press('Enter')
  assert.equal(await id('contact-nickname-input').inputValue(), 'Mira Chen')
  await matrix('existing-contact-editor', '[data-testid="contact-editor-dialog"]')
  await close()
  assert.ok(await editContact.evaluate(el => el === document.activeElement))
  await id('contact-row-robin').click()
  await size(1024,600)
  await main.waitForFunction(() => innerWidth === 1024)
  const address = id('contact-detail').getByText(longContactAddress, {exact:true})
  await address.waitFor()
  assert.ok(await address.evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  assert.ok(await id('contact-detail').evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  await id('contact-detail').getByRole('button', {name:'Compose', exact:true}).press('Enter')
  await main.getByRole('menuitem', {name:longContactAddress, exact:true}).press('Enter')
  assert.equal(await id('email-compose-to').inputValue(), longContactAddress)
  await close()
  await size(1180,760)
  await go('/contacts')
  await id('contact-row-mira').click()
  const safety = methods['contacts/check_safety']
  methods['contacts/check_safety'] = () => ({warnings:[{kind:'content_root_reset', known_reset_generation:1, observed_reset_generation:2}]})
  await id('contact-more').click()
  await main.getByRole('menuitem', {name:'Mark verified'}).click()
  await dialog().getByRole('button', {name:'Mark verified'}).click()
  await id('contact-safety-dialog').getByText('Mira Chen', {exact:true}).waitFor()
  assert.deepEqual(latest('contacts/check_safety'), {id:'mira',parent:'r1'})
  assert.equal(callCount('contacts/mark_verified'), 0)
  await id('contact-safety-dialog').getByRole('checkbox').click()
  await screenshot('16-identity-review')
  await id('contact-safety-dialog').getByRole('button').last().click()
  await waitFor(() => latest('contacts/confirm_identity_change')?.new_reset_generation === 2)
  methods['contacts/check_safety'] = safety
  await id('contacts-new').click()
  await id('contact-nickname-input').fill('Editorial desk')
  await main.locator('#contact-email-input').fill('invalid')
  await id('contact-save-btn').click()
  assert.equal(await main.locator('#contact-email-input').getAttribute('aria-invalid'), 'true')
  await main.locator('#contact-email-input').fill('desk@example.org')
  const upsert = methods['contacts/upsert']
  methods['contacts/upsert'] = fail
  await id('contact-save-btn').click()
  await dialog().getByRole('alert').waitFor()
  assert.equal(await id('contact-nickname-input').inputValue(), 'Editorial desk')
  await matrix('contact-editor', '[data-testid="contact-editor-dialog"]')
  methods['contacts/upsert'] = upsert
  await id('contact-save-btn').click()
  await id('contact-detail').getByText('desk@example.org', {exact:true}).waitFor()
  assert.equal(latest('contacts/upsert').input.external_emails[0].address, 'desk@example.org')
  await id('contact-detail').getByRole('button', {name:'Compose', exact:true}).click()
  assert.equal(await id('email-compose-to').inputValue(), 'desk@example.org')
  await close()
  await go('/contacts')
  await id('contact-row-mira').click()
  await matrix('contact', '[data-testid="contact-detail"]')
  await size(760,540)
  await id('contact-back').click()
  assert.equal(await id('contact-row-mira').evaluate(el => el === document.activeElement), true)
  await id('contact-row-mira').press('End')
  await main.keyboard.press('Enter')
  await id('contact-detail').getByText('Editorial desk').waitFor()
  await size(1180,760)
  await id('contact-more').click()
  await main.getByRole('menuitem', {name:'Block globally'}).click()
  await dialog().getByText('Editorial desk', {exact:true}).waitFor()
  await dialog().getByRole('button', {name:'Block globally'}).click()
  await id('contacts-tab-blocked').click()
  await id('contact-row-new').click()
  assert.equal(await id('contact-detail').getByRole('button', {name:'Compose', exact:true}).count(),0)
  const projectionMethod = methods['contacts/projection']
  methods['contacts/projection'] = () => ({projection: {...projectionMethod().projection, standalone_blocked_accounts: ['0123456789abcdefghi1']}, pending_jobs: 0})
  emit('contacts/changed')
  await main.getByRole('button', {name:'Unblock globally', exact:true}).first().click()
  await dialog().getByText('0123456789abcdefghi1').waitFor()
  await close()
  methods['contacts/projection'] = projectionMethod
  await id('contacts-vcard').click()
  const vcf = join(picks, 'contacts.vcf')
  await answer('__save', vcf)
  await id('contacts-vcard-export').click()
  const card = methods['contacts/export_vcard']().vcard
  await waitFor(async () => (await readFile(vcf,'utf8').catch(() => '')) === card)
  await answer('__open', vcf)
  await id('contacts-vcard-pick').click()
  await waitFor(async () => (await id('contacts-vcard-input').inputValue()).includes('Mira Chen'))
  await id('contacts-vcard-import').click()
  await dialog().getByText(/Imported 1/).waitFor()
  await close()
  await go('/inbox')
  await id('email-folder-inbox').click()
  await id('email-row-project').click()
  await matrix('reader', '[data-testid="email-detail-pane"]')
  const getDetail = methods['email/get']
  const longSubject = 'LongSubject'.repeat(28)
  methods['email/get'] = p => {
    const source = getDetail(p)
    return p.email_id === 'notes' ? {...source, summary:{...source.summary, subject:longSubject}, text:'正文'.repeat(900)} : source
  }
  await id('email-row-notes').click()
  await id('email-reader-heading').getByText(longSubject).waitFor()
  await size(760,540)
  await main.waitForFunction(() => innerWidth === 760)
  assert.ok(await id('email-detail-pane').evaluate(el => el.scrollWidth <= el.clientWidth + 1))
  await screenshot('21-long-reader')
  await size(1180,760)
  methods['email/get'] = getDetail
  const settingsRead = methods['email/settings_get']
  methods['email/settings_get'] = fail
  await go('/settings/email')
  await id('email-settings-view').getByRole('alert').waitFor()
  assert.equal(await id('email-add-domain-btn').count(),0)
  methods['email/settings_get'] = settingsRead
  await id('email-settings-view').getByRole('button', {name:'Retry'}).click()
  await id('email-add-domain-btn').waitFor()
  await go('/contacts')
  await id('contacts-view').waitFor()
  const settings = settingsRead()
  settings.excess_aliases = 1
  settings.alias_limit = 1
  settings.aliases.push({alias_norm:'another-alias', status:'active', outbound_enabled:false})
  await go('/settings/email')
  await id('email-settings-downgrade-notice').getByRole('button').click()
  const outboundChoices = id('email-outbound-dialog').getByRole('checkbox')
  assert.equal(await outboundChoices.nth(1).isDisabled(), true)
  await outboundChoices.first().click()
  await outboundChoices.nth(1).click()
  await screenshot('17-outbound-addresses')
  await dialog().getByRole('button', {name:'Save', exact:true}).click()
  await waitFor(() => latest('email/settings_update')?.outbound_aliases?.includes('another-alias'))
  // A late read and a draft both belong to the unlocked session that opened them.
  await go('/inbox')
  await id('email-folder-inbox').click()
  await id('email-compose-btn').click()
  await id('email-compose-body').fill('Only in this unlocked session')
  await close()
  const finishOldRead = hold('email/get', p => p.email_id === 'notes')
  await id('email-row-notes').click()
  await waitFor(() => latest('email/get')?.email_id === 'notes')
  setSession('locked')
  emit('session/changed', {state:'locked'})
  await id('email-view').waitFor({state:'detached'})
  await finishOldRead()
  assert.equal(await id('email-text-body').count(), 0)
  setSession('unlocked')
  emit('session/changed', {state:'unlocked'})
  await id('email-compose-btn').click()
  assert.equal(await id('email-compose-body').inputValue(), '')
  await close()

  // Verify legacy letter unread/archive fix, row hover quick actions, context menu, shortcuts, and batch actions.
  {
    const legacyId = 'legacy:' + '11'.repeat(32)
    const nowMs = Date.now()
    const batchItems = [
      {
        summary: {
          email_id: legacyId, folder: 'inbox', source: 'legacy_letter', security_tier: 'legacy_letter',
          sender_account: contactAccount, from: 'JK', to: [], subject: '', snippet: 'Legacy private letter from JK',
          read: false, starred: false, date_ms: nowMs - 60_000
        },
        text: 'Legacy private letter from JK', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'batch-a', folder: 'inbox', source: 'dmsg_internal', security_tier: 'dmsg_e2ee_pq',
          signature_verified: true, post_quantum_signed: true,
          sender_account: contactAccount, from: 'Mira Chen', to: ['team@example.org'],
          subject: 'Weekly sync notes', snippet: 'Updated schedule for Friday review.',
          read: true, starred: false, date_ms: nowMs - 120_000
        },
        text: 'Updated schedule for Friday review.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'batch-b', folder: 'inbox', source: 'dmsg_internal', security_tier: 'dmsg_e2ee_pq',
          signature_verified: true, post_quantum_signed: true,
          sender_account: contactAccount, from: 'Robin Patel', to: ['team@example.org'],
          subject: 'Release checklist', snippet: 'All three clients are ready for QA.',
          read: false, starred: false, date_ms: nowMs - 180_000
        },
        text: 'All three clients are ready for QA.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'screen-1', folder: 'screener', source: 'smtp_inbound', security_tier: 'external_tls',
          from: 'press@example.org', to: ['me@dmsg.net'],
          subject: 'Newsletter issue 1', snippet: 'Monthly dispatch from the studio.',
          read: false, starred: false, date_ms: nowMs - 240_000
        },
        text: 'Monthly dispatch from the studio.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'screen-2', folder: 'screener', source: 'smtp_inbound', security_tier: 'external_tls',
          from: 'events@example.org', to: ['me@dmsg.net'],
          subject: 'Newsletter issue 2', snippet: 'Autumn gallery schedule.',
          read: false, starred: false, date_ms: nowMs - 300_000
        },
        text: 'Autumn gallery schedule.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      }
    ]
    const prevList = methods['email/list']
    const prevGet = methods['email/get']
    const prevCounts = methods['email/counts']
    const prevMark = methods['email/mark']
    const prevMarkBatch = methods['email/mark_batch']
    const prevScreenerBatch = methods['email/screener_decide_batch']
    methods['email/list'] = ({ folder }) => batchItems.map(m => m.summary).filter(s => s.folder === folder)
    methods['email/get'] = ({ email_id }) => batchItems.find(m => m.summary.email_id === email_id) ?? null
    methods['email/counts'] = () => ({
      ...Object.fromEntries(['inbox', 'screener', 'sent', 'archive', 'trash'].map(f => [f, batchItems.filter(m => m.summary.folder === f).length])),
      inbox_unread: batchItems.filter(m => m.summary.folder === 'inbox' && !m.summary.read).length
    })
    methods['email/mark'] = ({ email_id, ...patch }) => {
      const entry = batchItems.find(m => m.summary.email_id === email_id)
      if (!entry) throw { code: 'NOT_FOUND', message: 'missing' }
      Object.assign(entry.summary, patch)
      return entry.summary
    }
    methods['email/mark_batch'] = ({ email_ids, ...patch }) => {
      const succeeded = [], skipped = []
      for (const email_id of email_ids ?? []) {
        const entry = batchItems.find(m => m.summary.email_id === email_id)
        if (!entry || entry.summary.folder === 'screener' || (email_id.startsWith('legacy:') && (patch.folder === 'trash' || patch.starred !== undefined))) {
          skipped.push({ email_id, reason: 'unsupported_action' })
          continue
        }
        Object.assign(entry.summary, patch)
        succeeded.push(email_id)
      }
      return { requested: (email_ids ?? []).length, succeeded, skipped, failed: [] }
    }
    methods['email/screener_decide_batch'] = ({ email_ids, decision }) => {
      const succeeded = [], skipped = []
      for (const email_id of email_ids ?? []) {
        const idx = batchItems.findIndex(m => m.summary.email_id === email_id && m.summary.folder === 'screener')
        if (idx < 0) { skipped.push({ email_id, reason: 'not_in_screener' }); continue }
        if (decision === 'allow') batchItems[idx].summary.folder = 'inbox'
        else batchItems.splice(idx, 1)
        succeeded.push(email_id)
      }
      return { requested: (email_ids ?? []).length, succeeded, skipped, failed: [] }
    }
    try {
      await size(1180, 760)
      await go('/contacts')
      await go('/inbox')
      await id(`email-row-${legacyId}`).waitFor()

      // 1. Opening an unread legacy letter in Inbox clears unread state and exposes Archive (no Star/Trash).
      await id(`email-row-${legacyId}`).click()
      await waitFor(() => latest('email/mark')?.email_id === legacyId && latest('email/mark')?.read === true)
      assert.equal(await id('email-message-actions').getByRole('button', { name: 'Archive', exact: true }).count(), 1)
      assert.equal(await id('email-message-actions').getByRole('button', { name: 'Toggle star' }).count(), 0)
      assert.equal(await id('email-message-actions').getByRole('button', { name: 'Move to Trash' }).count(), 0)

      // 2. Hover quick actions on legacy letter: Archive works + Undo toast restores it; no Trash button.
      await id(`email-row-${legacyId}`).hover()
      await id(`email-quick-${legacyId}`).waitFor({ state: 'visible' })
      assert.equal(await id(`email-quick-trash-${legacyId}`).count(), 0)
      await id(`email-quick-archive-${legacyId}`).click()
      await id(`email-row-${legacyId}`).waitFor({ state: 'detached' })
      const undoToast = main.locator('[role="status"]').getByRole('button', { name: 'Undo', exact: true }).last()
      await undoToast.waitFor()
      await undoToast.click()
      await id(`email-row-${legacyId}`).waitFor()

      // 3. Hover quick actions + right-click context menu on a regular row.
      await id('email-row-batch-a').hover()
      await id('email-quick-batch-a').waitFor({ state: 'visible' })
      await screenshot('23-hover-quick-actions')
      await id('email-quick-read-batch-a').click()
      await waitFor(() => latest('email/mark')?.email_id === 'batch-a' && latest('email/mark')?.read === false)
      await id('email-row-batch-a').click({ button: 'right' })
      await id('email-row-menu').waitFor()
      await screenshot('24-context-menu')
      await id('email-row-menu').getByRole('menuitem', { name: 'Mark read', exact: true }).click()
      await waitFor(() => latest('email/mark')?.email_id === 'batch-a' && latest('email/mark')?.read === true)

      // Context-menu reply falls back to the row summary when email/get is temporarily unavailable offline.
      const batchGet = methods['email/get']
      methods['email/get'] = fail
      await id('email-row-batch-b').click({ button: 'right' })
      await id('email-row-menu').getByRole('menuitem', { name: 'Reply', exact: true }).click()
      await id('email-compose-dialog').waitFor()
      assert.equal(await id('email-compose-subject').inputValue(), 'Re: Release checklist')
      await close()
      methods['email/get'] = batchGet

      // Keyboard focus may leave the only checked row. Act on the checked message.
      await id('email-select-toggle').click()
      await id('email-batch-pane').getByRole('button', { name: 'Done', exact: true }).waitFor()
      await id('email-check-batch-a').click()
      await id('email-batch-pane').getByText('1 selected', { exact: true }).waitFor()
      await id('email-row-batch-b').press('s')
      await waitFor(() => latest('email/mark_batch')?.starred === true)
      assert.deepEqual(latest('email/mark_batch').email_ids, ['batch-a'])
      await id('email-batch-bar').waitFor({ state: 'detached' })

      // 4. Multi-select mode, batch pane & responsive/theme/RTL screenshot matrix, plus mixed legacy skip.
      await id('email-select-toggle').click()
      await id('email-batch-bar').waitFor()
      await id('email-select-all').click()
      await id('email-batch-pane').waitFor()
      await main.evaluate(() => document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]').forEach(button => button.click()))
      await formMatrix(app, main, out, 'email-batch', '[data-testid="email-view"]', [
        ['en', 'light', 1180, 760],
        ['en', 'dark', 1180, 760],
        ['zh', 'light', 1180, 760],
        ['ar', 'dark', 1180, 760],
        ['en', 'light', 760, 540]
      ])
      await size(1180, 760)
      await id('email-batch-trash').click()
      await waitFor(() => latest('email/mark_batch')?.folder === 'trash')
      await id('email-row-batch-a').waitFor({ state: 'detached' })
      await id('email-row-batch-b').waitFor({ state: 'detached' })
      await id(`email-row-${legacyId}`).waitFor()
      await main.locator('[role="status"]').getByText(/skipped/i).waitFor()

      // 5. Screener batch delete requires confirmation dialog and calls email/screener_decide_batch.
      await id('email-folder-screener').click()
      await id('email-row-screen-1').waitFor()
      await id('email-select-toggle').click()
      await id('email-select-all').click()
      await id('email-batch-screener-delete').click()
      await id('email-batch-delete-confirm').waitFor()
      await id('email-batch-delete-confirm-confirm').click()
      await waitFor(() => latest('email/screener_decide_batch')?.decision === 'delete')
      await id('email-list-pane').getByText('No emails here').waitFor()
    } finally {
      methods['email/list'] = prevList
      methods['email/get'] = prevGet
      methods['email/counts'] = prevCounts
      methods['email/mark'] = prevMark
      methods['email/mark_batch'] = prevMarkBatch
      methods['email/screener_decide_batch'] = prevScreenerBatch
    }
  }

  // Inbox categorization, keyboard navigation, recategorize + sender rule toast, and EmailSettings.
  {
    const nowMs = Date.now()
    const catOrder = ['primary', 'updates', 'purchases', 'promotions', 'social', 'forums']
    const catConfig = {
      enabled: true,
      enabled_categories: [...catOrder],
      rules: [{ sender: 'receipts@shop.example', category: 'purchases', updated_at: nowMs - 86_400_000 }]
    }
    const guardCfg = { fold_suspected_spam: true, learned_spam: 4, learned_ham: 18, learned_features: 112, reset_epoch: 0 }
    const catItems = [
      {
        summary: {
          email_id: 'cat-primary', folder: 'inbox', source: 'dmsg_internal', security_tier: 'dmsg_e2ee_pq',
          signature_verified: true, post_quantum_signed: true,
          from: 'Mira Chen <mira@studio.example>', sender_account: 'mira-studio-peer-01', to: ['me@dmsg.net'],
          subject: 'Studio layout sign-off', snippet: 'Can we finalize the north gallery elevation today?',
          read: false, starred: false, date_ms: nowMs - 60_000,
          raw_category: 'primary', effective_category: 'primary', category_source: 'model',
          mail_guard: { v: 1, engine_rev: 9, body_evaluated: true, category: { category: 'primary', confidence_bps: 9100 } }
        },
        text: 'Can we finalize the north gallery elevation today?', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'cat-updates', folder: 'inbox', source: 'smtp_inbound', security_tier: 'external_tls',
          from: 'Cloud Monitor <alerts@infra.example>', mail_from: 'alerts@infra.example', to: ['me@dmsg.net'],
          subject: 'Certificate renewed for studio.example', snippet: 'Your TLS certificate was renewed automatically.',
          read: false, starred: false, date_ms: nowMs - 120_000,
          raw_category: 'updates', effective_category: 'updates', category_source: 'model',
          mail_guard: { v: 1, engine_rev: 9, body_evaluated: true, category: { category: 'updates', confidence_bps: 8800 } }
        },
        text: 'Your TLS certificate was renewed automatically.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'cat-purchases', folder: 'inbox', source: 'smtp_inbound', security_tier: 'external_tls',
          from: 'Paper Mill <receipts@shop.example>', mail_from: 'receipts@shop.example', to: ['me@dmsg.net'],
          subject: 'Order #4821 shipped', snippet: 'Archival cotton rag paper is on the way.',
          read: false, starred: false, date_ms: nowMs - 180_000,
          raw_category: 'purchases', effective_category: 'purchases', category_source: 'sender_rule',
          mail_guard: { v: 1, engine_rev: 9, body_evaluated: true, category: { category: 'purchases', confidence_bps: 9400 } }
        },
        text: 'Archival cotton rag paper is on the way.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      },
      {
        summary: {
          email_id: 'cat-promo', folder: 'inbox', source: 'smtp_inbound', security_tier: 'external_tls',
          from: 'Frame Co <offers@frames.example>', mail_from: 'offers@frames.example', to: ['me@dmsg.net'],
          subject: 'Autumn framing sale — 20% off', snippet: 'Limited seasonal pricing on oak gallery frames.',
          read: true, starred: false, date_ms: nowMs - 240_000,
          raw_category: 'promotions', effective_category: 'promotions', category_source: 'model',
          mail_guard: { v: 1, engine_rev: 9, body_evaluated: true, category: { category: 'promotions', confidence_bps: 8600 } }
        },
        text: 'Limited seasonal pricing on oak gallery frames.', cc: [], bcc: [], attachments: [], cloud_attachments: []
      }
    ]
    const recompute = () => {
      for (const item of catItems) {
        const s = item.summary
        const raw = s.raw_category ?? 'primary'
        s.effective_category = !catConfig.enabled || !catConfig.enabled_categories.includes(raw) ? 'primary' : raw
      }
    }
    const prev = {
      list: methods['email/list'],
      search: methods['email/search'],
      get: methods['email/get'],
      counts: methods['email/counts'],
      catConfig: methods['email/category_config'],
      catSet: methods['email/category_set'],
      catSetBatch: methods['email/category_set_batch'],
      catRules: methods['email/category_rules'],
      guardConfig: methods['email/guard_config']
    }
    methods['email/list'] = ({ folder, category }) => {
      recompute()
      return catItems
        .map(m => m.summary)
        .filter(s => s.folder === folder && (folder !== 'inbox' || !category || s.effective_category === category))
    }
    methods['email/search'] = ({ folder, query }) => {
      recompute()
      return catItems.filter(({ summary }) => summary.folder === folder && summary.subject.toLowerCase().includes(query.toLowerCase()))
    }
    methods['email/get'] = ({ email_id, allow_remote_images }) => {
      recompute()
      const item = catItems.find(m => m.summary.email_id === email_id)
      return item ? { ...item, blocked_remote_images: allow_remote_images || email_id === 'cat-primary' ? 0 : 1 } : null
    }
    methods['email/counts'] = () => {
      recompute()
      const inbox = catItems.filter(m => m.summary.folder === 'inbox')
      const inbox_categories = {}
      for (const cat of catConfig.enabled_categories) {
        const rows = inbox.filter(m => m.summary.effective_category === cat)
        inbox_categories[cat] = { total: rows.length, unread: rows.filter(m => !m.summary.read).length }
      }
      return {
        inbox: inbox.length,
        inbox_unread: inbox.filter(m => !m.summary.read).length,
        screener: 0, sent: 0, archive: 0, trash: 0,
        categories_enabled: catConfig.enabled,
        enabled_categories: [...catConfig.enabled_categories],
        category_rules_count: catConfig.rules.length,
        inbox_categories
      }
    }
    methods['email/category_config'] = ({ enabled, enabled_categories } = {}) => {
      if (typeof enabled === 'boolean') catConfig.enabled = enabled
      if (Array.isArray(enabled_categories)) {
        catConfig.enabled_categories = catOrder.filter(c => c === 'primary' || enabled_categories.includes(c))
      }
      recompute()
      return { ...catConfig, rules: [...catConfig.rules] }
    }
    methods['email/category_set'] = ({ email_id, category }) => {
      const entry = catItems.find(m => m.summary.email_id === email_id)
      if (!entry) throw { code: 'NOT_FOUND', message: 'missing' }
      entry.summary.raw_category = category ?? entry.summary.mail_guard?.category?.category ?? 'primary'
      entry.summary.category_source = category ? 'manual' : 'model'
      recompute()
      return entry.summary
    }
    methods['email/category_set_batch'] = ({ email_ids, category }) => {
      const succeeded = []
      for (const email_id of email_ids ?? []) {
        const entry = catItems.find(m => m.summary.email_id === email_id)
        if (!entry) continue
        entry.summary.raw_category = category ?? entry.summary.mail_guard?.category?.category ?? 'primary'
        entry.summary.category_source = category ? 'manual' : 'model'
        succeeded.push(email_id)
      }
      recompute()
      return { requested: (email_ids ?? []).length, succeeded, skipped: [], failed: [] }
    }
    methods['email/category_rules'] = ({ action, sender, category } = {}) => {
      if (action === 'set' && sender && category) {
        const norm = sender.trim().toLowerCase()
        catConfig.rules = catConfig.rules.filter(r => r.sender !== norm)
        catConfig.rules.push({ sender: norm, category, updated_at: Date.now() })
      } else if (action === 'remove' && sender) {
        const norm = sender.trim().toLowerCase()
        catConfig.rules = catConfig.rules.filter(r => r.sender !== norm)
      }
      return { ...catConfig, rules: [...catConfig.rules] }
    }
    methods['email/guard_config'] = ({ fold_suspected_spam, reset_learned } = {}) => {
      if (typeof fold_suspected_spam === 'boolean') guardCfg.fold_suspected_spam = fold_suspected_spam
      if (reset_learned) {
        guardCfg.learned_spam = 0
        guardCfg.learned_ham = 0
        guardCfg.learned_features = 0
        guardCfg.reset_epoch += 1
      }
      return { ...guardCfg }
    }
    try {
      await size(1180, 760)
      await go('/contacts')
      await go('/inbox')
      await id('email-folder-inbox').click()
      await id('email-category-bar').waitFor()
      await id('email-row-cat-primary').waitFor()
      await id('email-row-cat-updates').waitFor()
      // Capture responsive/theme/locale/RTL screenshot matrix for Inbox category bar.
      await main.evaluate(() => document.querySelectorAll('[role="status"][aria-live="polite"] button[aria-label]').forEach(button => button.click()))
      await formMatrix(app, main, out, 'email-categories', '[data-testid="email-view"]', [
        ['en', 'light', 1180, 760],
        ['en', 'dark', 1180, 760],
        ['de', 'light', 1180, 760],
        ['zh', 'light', 1180, 760],
        ['ar', 'dark', 1180, 760],
        ['en', 'light', 760, 540]
      ])
      await size(1180, 760)

      // Keyboard navigation across category tabs moves from All -> Primary -> Updates.
      const allTab = id('email-category-all')
      await allTab.focus()
      await allTab.press('ArrowRight')
      await id('email-category-primary').press('ArrowRight')
      await waitFor(() => latest('email/list')?.category === 'updates')
      await id('email-row-cat-updates').waitFor()
      assert.equal(await id('email-row-cat-primary').count(), 0)

      // Selecting hides the bar but not the category, so Select all reaches only what is shown.
      await id('email-select-toggle').click()
      await id('email-category-bar').waitFor({ state: 'detached' })
      await id('email-select-all').click()
      assert.equal(latest('email/list')?.category, 'updates')
      assert.equal(await id('email-row-cat-updates').count(), 1)
      assert.equal(await id('email-row-cat-primary').count(), 0)
      await id('email-select-toggle').click()
      await id('email-category-bar').waitFor()

      // A choice made on another device arrives with the content sync and shows at once.
      const synced = catItems.find(m => m.summary.email_id === 'cat-purchases').summary
      synced.raw_category = 'updates'
      emit('sync/changed')
      await id('email-row-cat-purchases').waitFor()
      synced.raw_category = 'purchases'
      emit('sync/changed')
      await id('email-row-cat-purchases').waitFor({ state: 'detached' })

      // Search spans the whole folder. Recategorizing a hit keeps it open.
      await search.fill('studio')
      await id('email-row-cat-primary').waitFor()
      await id('email-row-cat-updates').click()
      await id('email-detail-category').click()
      await main.getByRole('menuitem', { name: 'Forums', exact: true }).click()
      await waitFor(() => latest('email/category_set')?.category === 'forums')
      await id('email-detail-category').filter({ hasText: 'Forums' }).waitFor()
      assert.equal(await id('email-row-cat-updates').getAttribute('aria-current'), 'true')
      await id('email-detail-category').click()
      await main.getByRole('menuitem', { name: 'Reset to automatic', exact: true }).click()
      await waitFor(() => latest('email/category_set')?.category === null)
      await search.fill('')
      await id('email-row-cat-primary').waitFor({ state: 'detached' })

      // Mail opened from a notice stays open: the list leaves a category that does not hold it.
      await go('/inbox?open=cat-primary')
      await waitFor(() => latest('email/list')?.category === undefined)
      await id('email-row-cat-primary').waitFor()
      await main.getByTestId('email-reader-heading').filter({ hasText: 'Studio layout sign-off' }).waitFor()
      await id('email-category-updates').click()
      await id('email-row-cat-primary').waitFor({ state: 'detached' })

      // Open message and recategorize via reader header dropdown; toast offers "Always for this sender".
      synced.raw_category = 'updates'
      emit('sync/changed')
      await id('email-row-cat-purchases').waitFor()
      await id('email-row-cat-updates').click()
      await id('email-load-remote-images').click()
      await id('email-remote-images-notice').waitFor({ state: 'detached' })
      await id('email-detail-category').waitFor()
      await id('email-detail-category').click()
      await main.getByRole('menuitem', { name: 'Primary', exact: true }).click()
      await waitFor(() => latest('email/category_set')?.email_id === 'cat-updates' && latest('email/category_set')?.category === 'primary')
      await waitFor(() => latest('email/get')?.email_id === 'cat-purchases')
      assert.equal(latest('email/get').allow_remote_images, false)
      await id('email-remote-images-notice').waitFor()
      const alwaysBtn = main.locator('[role="status"]').getByRole('button', { name: 'Always for this sender', exact: true }).last()
      await alwaysBtn.waitFor()
      await alwaysBtn.click()
      await waitFor(() => latest('email/category_rules')?.action === 'set' && latest('email/category_rules')?.sender === 'alerts@infra.example')

      // Reset to All category and verify EmailSettings Inbox categories & Spam filtering sections.
      await id('email-category-all').click()
      await go('/settings/email')
      await id('email-categories-section').waitFor()
      await id('email-guard-section').waitFor()
      await id('email-categories-section').scrollIntoViewIfNeeded()
      await formMatrix(app, main, out, 'email-settings-categories', '[data-testid="email-settings-view"]', [
        ['en', 'light', 1180, 760],
        ['en', 'dark', 1180, 760],
        ['zh', 'light', 1180, 760],
        ['ar', 'dark', 1180, 760]
      ])

      // A change that could not be saved leaves the box showing the setting.
      const social = id('email-category-opt-social')
      const save = methods['email/category_config']
      let refused = 0
      methods['email/category_config'] = params => {
        if (!params?.enabled_categories) return save(params)
        refused++
        throw { code: 'UNAVAILABLE', message: 'offline' }
      }
      await social.click()
      await waitFor(() => refused === 1)
      await main.locator('[data-testid="email-category-opt-social"]:not([disabled])[aria-checked="true"]').waitFor()
      methods['email/category_config'] = save
      await social.click()
      await main.locator('[data-testid="email-category-opt-social"]:not([disabled])[aria-checked="false"]').waitFor()
    } finally {
      methods['email/list'] = prev.list
      methods['email/search'] = prev.search
      methods['email/get'] = prev.get
      methods['email/counts'] = prev.counts
      methods['email/category_config'] = prev.catConfig
      methods['email/category_set'] = prev.catSet
      methods['email/category_set_batch'] = prev.catSetBatch
      methods['email/category_rules'] = prev.catRules
      methods['email/guard_config'] = prev.guardConfig
    }
  }
  async function screenshot(name) { await main.screenshot({path:join(out, name + '.png'), animations:'disabled'}) }
}
