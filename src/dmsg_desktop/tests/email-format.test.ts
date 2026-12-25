import assert from 'node:assert/strict'
import { test } from 'node:test'
import { applyMarkdownFormat, emailHtmlDocument } from '../src/renderer/views/email/format.ts'
import { mailtoAddress, webDestination } from '../src/shared/links.ts'

test('applyMarkdownFormat wraps and toggles inline markers', () => {
  const wrapped = applyMarkdownFormat('hello world', 6, 11, 'bold')
  assert.equal(wrapped.value, 'hello **world**')
  assert.equal(wrapped.selectionStart, 8)
  assert.equal(wrapped.selectionEnd, 13)

  const both = applyMarkdownFormat(wrapped.value, wrapped.selectionStart, wrapped.selectionEnd, 'italic')
  assert.equal(both.value, 'hello ***world***')
  assert.equal(applyMarkdownFormat(both.value, both.selectionStart, both.selectionEnd, 'italic').value, 'hello **world**')
  assert.equal(applyMarkdownFormat('***word**', 3, 7, 'italic').value, '****word***')
  assert.equal(applyMarkdownFormat('****word****', 4, 8, 'italic').value, '*****word*****')
  const unwrapped = applyMarkdownFormat(wrapped.value, wrapped.selectionStart, wrapped.selectionEnd, 'bold')
  assert.equal(unwrapped.value, 'hello world')
  assert.equal(unwrapped.selectionStart, 6)
  assert.equal(unwrapped.selectionEnd, 11)

  const emptyItalic = applyMarkdownFormat('hi ', 3, 3, 'italic')
  assert.equal(emptyItalic.value, 'hi **')
  assert.equal(emptyItalic.selectionStart, 4)
  assert.equal(emptyItalic.selectionEnd, 4)

  const strike = applyMarkdownFormat('old', 0, 3, 'strike')
  assert.equal(strike.value, '~~old~~')
})

test('applyMarkdownFormat handles code, links, and multi-line lists/quotes/headings', () => {
  const inlineCode = applyMarkdownFormat('run cargo', 4, 9, 'code')
  assert.equal(inlineCode.value, 'run `cargo`')

  const blockCode = applyMarkdownFormat('a\nb', 0, 3, 'code')
  assert.equal(blockCode.value, '```\na\nb\n```')

  const linkWord = applyMarkdownFormat('see docs', 4, 8, 'link')
  assert.equal(linkWord.value, 'see [docs](https://)')
  assert.equal(linkWord.value.slice(linkWord.selectionStart, linkWord.selectionEnd), 'https://')

  const linkUrl = applyMarkdownFormat('https://dmsg.net', 0, 16, 'link')
  assert.equal(linkUrl.value, '[](https://dmsg.net)')
  assert.equal(linkUrl.selectionStart, 1)

  const list = applyMarkdownFormat('one\ntwo', 0, 7, 'ol')
  assert.equal(list.value, '1. one\n2. two')
  const unlist = applyMarkdownFormat(list.value, 0, list.value.length, 'ol')
  assert.equal(unlist.value, 'one\ntwo')

  const heading = applyMarkdownFormat('Title', 0, 5, 'heading')
  assert.equal(heading.value, '## Title')
  const quote = applyMarkdownFormat('note', 2, 2, 'quote')
  assert.equal(quote.value, '> note')
})

test('line formatting keeps the caret and excludes a following unselected line', () => {
  assert.deepEqual(applyMarkdownFormat('one', 1, 1, 'quote'), {
    value: '> one', selectionStart: 3, selectionEnd: 3
  })
  assert.equal(applyMarkdownFormat('one\ntwo', 0, 4, 'quote').value, '> one\ntwo')
  assert.equal(applyMarkdownFormat('\ntwo', 0, 0, 'quote').value, '> \ntwo')
})

test('emailHtmlDocument builds strict CSP and logical RTL semantic styles', () => {
  const doc = emailHtmlDocument('<blockquote><p>Hi</p></blockquote>', {
    allowRemoteImages: false,
    dir: 'rtl',
    ink: '#111',
    muted: '#555',
    paper: '#fff',
    surface2: '#f3f6f1',
    line: '#dae3d9',
    forest: '#156046'
  })
  assert.ok(doc.includes('dir="rtl"'))
  assert.ok(doc.includes("default-src 'none'; style-src 'unsafe-inline';"))
  assert.ok(doc.includes("base-uri 'none'; form-action 'none'"))
  assert.ok(doc.includes('name="referrer" content="no-referrer"'))
  assert.ok(doc.includes('img-src data:;'))
  assert.ok(!doc.includes('https:'))
  assert.ok(doc.includes('border-inline-start:3px solid var(--line)'))
  assert.ok(doc.includes('--line:#dae3d9'))
  assert.ok(doc.includes('<blockquote><p>Hi</p></blockquote>'))
})

test('mail links confirm the actual web host and reject non-web or credentialed URLs', () => {
  assert.deepEqual(webDestination('https://Example.org:8443/meeting?answer=yes'), {
    url: 'https://example.org:8443/meeting?answer=yes', host: 'example.org:8443'
  })
  for (const value of ['#local', '/relative', 'mailto:hi@example.org', 'file:///tmp', 'dmsg://open',
    'javascript:alert(1)', 'data:text/plain,hello', 'https://example.org@other.example/', 'http://user:pass@evil.example/']) {
    assert.equal(webDestination(value), null)
  }
  assert.equal(mailtoAddress('mailto:alice@example.org?subject=Phish&body=Click'), 'alice@example.org')
  assert.equal(mailtoAddress('MAILTO:bob%40example.org#frag'), 'bob@example.org')
  for (const bad of ['https://example.org', 'mailto:?subject=Empty', 'mailto:alice@example.org%0Abcc:mallory@evil.test']) {
    assert.equal(mailtoAddress(bad), null)
  }
})
