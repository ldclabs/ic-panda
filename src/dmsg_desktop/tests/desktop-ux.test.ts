import assert from 'node:assert/strict'
import { test } from 'node:test'
import { boundsOnScreen, isViewRoute, readDesktopState, trayVariant } from '../src/main/desktop-state.ts'
import { linkParts } from '../src/renderer/components/links.ts'
import { entryOf, groups, shortcuts, viewOf, views } from '../src/renderer/shell/nav.ts'
import { best, GROUP_LIMIT, matchScore, tokensOf } from '../src/renderer/shell/palette.ts'
import { arrange, firstUnread, listTime } from '../src/renderer/views/channels/channels.ts'
import { forgetPlain, lastRoute, noteRoute, remember, remembered, rememberedPlain, rememberPlain, settleMemory } from '../src/renderer/view-memory.ts'

test('the palette ranks a name that starts with the search first and stops at its limit', () => {
  const tokens = tokensOf('  Git  Hub ')
  assert.deepEqual(tokens, ['git', 'hub'])
  assert.equal(matchScore('GitHub token', [], tokens), 3)
  assert.equal(matchScore('My github key', [], tokens), 2)
  assert.equal(matchScore('Work key', ['github'], tokens), 1)
  assert.equal(matchScore('Work key', ['gitlab'], tokens), 0)
  const entries = [{ label: 'Work key', keywords: ['github'] }, { label: 'My github key' }, { label: 'GitHub token' }, { label: 'Unrelated' }]
  assert.deepEqual(best(entries, tokens).map((e) => e.label), ['GitHub token', 'My github key', 'Work key'])
  let scored = 0
  const many = Array.from({ length: GROUP_LIMIT * 3 }, (_, i) => ({
    get label() { scored++; return `Item ${i}` }
  }))
  const found = best(many, ['item'])
  assert.equal(found.length, GROUP_LIMIT)
  assert.equal(scored, GROUP_LIMIT, 'prefix matches are already the highest rank')
  assert.equal(found[0].label, 'Item 0', 'equal scores keep their order')
  const mixed = [{ label: 'else', keywords: ['item'] }, { label: 'an item' }, ...many]
  assert.deepEqual(best(mixed, ['item'], 2), many.slice(0, 2))
  assert.deepEqual(best(mixed, [], 2), mixed.slice(0, 2))
})

test('addresses become links without the punctuation of their sentence', () => {
  assert.deepEqual(linkParts('see https://dmsg.net/a, then'), [
    { text: 'see ' },
    { text: 'https://dmsg.net/a', url: 'https://dmsg.net/a', host: 'dmsg.net' },
    { text: ', then' }
  ])
  assert.deepEqual(linkParts('（https://dmsg.net）。'), [{ text: '（' }, { text: 'https://dmsg.net', url: 'https://dmsg.net', host: 'dmsg.net' }, { text: '）。' }])
  const parts = linkParts('(https://en.wikipedia.org/wiki/A_(b))')
  assert.equal(parts[1].text, 'https://en.wikipedia.org/wiki/A_(b)')
  assert.equal(linkParts('dmsg://channels/1')[0].url, 'dmsg://channels/1')
  assert.deepEqual(linkParts('visit https://Example.org:8443/path.'), [
    { text: 'visit ' },
    { text: 'https://Example.org:8443/path', url: 'https://Example.org:8443/path', host: 'example.org:8443' },
    { text: '.' }
  ])
  for (const plain of ['no address here', 'javascript:alert(1)', 'file:///etc/passwd', 'ftp://host/x', 'https://dmsg.net@evil.example/phish', 'dmsg://user@connect/pair']) {
    assert.deepEqual(linkParts(plain), [{ text: plain }])
  }
  // Long enough that trimming brackets in quadratic time would take far longer than the limit.
  const deepUrl = 'https://example.org/path' + ')'.repeat(300_000)
  const started = performance.now()
  const deepParts = linkParts(`(${deepUrl})`)
  assert.ok(performance.now() - started < 2_000, 'trailing brackets are trimmed in linear time')
  assert.equal(deepParts[1].url, 'https://example.org/path')
})

test('locking and unlocking preserve the independent approval badge without claiming unconfirmed locks', () => {
  assert.equal(trayVariant('unlocked', 0), 'idle')
  assert.equal(trayVariant('locked', 0), 'locked')
  assert.equal(trayVariant('locked', 2), 'lockedWaiting')
  assert.equal(trayVariant('unlocked', 2), 'waiting')
  for (const state of ['connecting', 'unknown', 'logged_out', 'pairing_required', 'no_account', 'root_required']) {
    assert.equal(trayVariant(state, 0), 'idle')
    assert.equal(trayVariant(state, 1), 'waiting')
  }
})

test('places last until the account changes, and plaintext only until it locks', () => {
  settleMemory({ account: 'a', state: 'unlocked' })
  remember('vault.selected', 'id')
  noteRoute('/vault', '/vault/ssh')
  rememberPlain('draft', 'hello')
  settleMemory({ account: 'a', state: 'locked' })
  assert.equal(remembered('vault.selected'), 'id')
  assert.equal(lastRoute('/vault'), '/vault/ssh')
  assert.equal(rememberedPlain('draft'), undefined)
  rememberPlain('draft', 'again')
  forgetPlain()
  assert.equal(rememberedPlain('draft'), undefined)
  settleMemory({ account: 'b', state: 'unlocked' })
  assert.equal(remembered('vault.selected'), undefined)
  assert.equal(lastRoute('/vault'), '/vault')
  remember('vault.selected', 'id')
  remember('vault.selected', null)
  assert.equal(remembered('vault.selected'), undefined)
})

test('a route that asks for something once is not gone back to', () => {
  settleMemory({ account: 'c', state: 'unlocked' })
  noteRoute('/channels', '/channels?open=1')
  assert.equal(lastRoute('/channels'), '/channels')
  noteRoute('/wallet', '/wallet/w?tab=team')
  assert.equal(lastRoute('/wallet'), '/wallet/w?tab=team')
  noteRoute('/wallet', '/wallet/w?move=3')
  assert.equal(lastRoute('/wallet'), '/wallet/w?tab=team')
})

test('a departing view cannot put plaintext back after the session was invalidated', () => {
  settleMemory({ account: 'a', state: 'unlocked' })
  rememberPlain('draft', 'before lock')
  forgetPlain()
  // Svelte destroys the old view after App handles session/changed.
  rememberPlain('draft', 'saved by the old view on destroy')
  assert.equal(rememberedPlain('draft'), undefined)
  settleMemory({ account: 'a', state: 'locked' })
  rememberPlain('draft', 'locked view teardown')
  assert.equal(rememberedPlain('draft'), undefined)
  settleMemory({ account: 'a', state: 'unlocked' })
  rememberPlain('draft', 'new draft')
  assert.equal(rememberedPlain('draft'), 'new draft')
})

test('the desktop state keeps only what it knows and only views', () => {
  assert.equal(isViewRoute('/vault/ssh'), true)
  assert.equal(isViewRoute('/contacts'), true)
  assert.equal(readDesktopState('{"route":"/reminders"}').route, '/reminders')
  assert.equal(isViewRoute('/reminders?ended=1'), false)
  assert.equal(isViewRoute('/reminders/private'), false)
  assert.equal(isViewRoute('/approval/abc'), false)
  assert.equal(isViewRoute('/channels?open=secret'), false)
  const state = readDesktopState(JSON.stringify({ bounds: { x: 1, y: 2, width: 0, height: 5 }, route: '/approval/1', maximized: 'yes', other: 1 }))
  assert.deepEqual(state, { bounds: undefined, maximized: false, route: undefined, lockOnScreenLock: true, closeHintShown: false })
  assert.equal(readDesktopState('{"lockOnScreenLock":false}').lockOnScreenLock, false)
})

test('multisig wallets stay out of default navigation while keeping their route', () => {
  assert.equal('key' in views.wallet, false)
  assert.equal(groups.flatMap((g) => g.views).includes(views.wallet), false)
  assert.equal(shortcuts.includes(views.wallet), false)
  assert.deepEqual(shortcuts.map((v) => v.key), ['1', '2', '3', '4', '5', '6', '7', '8', ','])
  assert.equal(viewOf('/wallet'), views.wallet)
  assert.equal(viewOf('/wallet/rrkah-fqaaa-aaaaa-aaaaq-cai/12'), views.wallet)
  assert.equal(entryOf('/wallet/rrkah-fqaaa-aaaaa-aaaaq-cai'), views.wallet)
})

test('a window out of reach opens where the system puts it', () => {
  const display = { x: 0, y: 0, width: 1440, height: 900 }
  const kept = { x: 100, y: 100, width: 900, height: 600 }
  assert.deepEqual(boundsOnScreen(kept, [display]), kept)
  assert.equal(boundsOnScreen({ ...kept, x: 3000 }, [display]), undefined)
  assert.equal(boundsOnScreen({ ...kept, y: 880 }, [display]), undefined, 'its title bar would be off the screen')
  assert.equal(boundsOnScreen(undefined, [display]), undefined)
})

test('pinned channels lead the list and the rest follow by activity', () => {
  const member = (id: string, at: number) => ({ id, name: id, active_at: at, ledger: { status: 'active', members: { me: {} } } })
  const list = [member('old', 1), member('new', 3), member('pinned', 2), { id: 'left', name: 'left', ledger: { status: 'active', members: {} } }]
  const { live, other } = arrange(list, 'me', ['pinned'])
  assert.deepEqual(live.map((c) => c.id), ['pinned', 'new', 'old'])
  assert.deepEqual(other.map((c) => c.id), ['left'])
})

test('a channel opens at the first message of someone else that is new', () => {
  const messages = [{ seq: 1, account: 'them' }, { seq: 2, account: 'me' }, { seq: 3, account: 'them' }]
  assert.equal(firstUnread(messages, 1, 'me'), 3)
  assert.equal(firstUnread(messages, 3, 'me'), null)
})

test('a list row says when in as few words as it can', () => {
  const now = new Date(2026, 10, 6, 15, 0).getTime()
  assert.match(listTime(new Date(2026, 10, 6, 9, 5).getTime(), now, 'en'), /9:05/)
  assert.match(listTime(new Date(2026, 10, 5, 9, 5).getTime(), now, 'en'), /yesterday/i)
  assert.match(listTime(new Date(2026, 10, 3, 9, 5).getTime(), now, 'en'), /Tue/)
  assert.match(listTime(new Date(2025, 10, 3, 9, 5).getTime(), now, 'en'), /25/)
})
