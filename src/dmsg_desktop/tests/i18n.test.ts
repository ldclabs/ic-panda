import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { textFor } from '../src/main/text.ts'
import { localeDir, locales, matchLocale, resolveLocale, type Locale } from '../src/shared/locales.ts'
import { windowsMovedState } from '../src/shared/session-state.ts'
import en, { type Catalog } from '../src/renderer/i18n/messages/en.ts'
import { windowsLabels } from '../src/renderer/i18n/windows.ts'
import { locales as webLocales, matchLocale as webMatchLocale } from '../../dmsg_frontend/src/lib/i18n/locales.ts'

const catalogs = Object.fromEntries(
  locales.map((locale) => [
    locale,
    locale === 'en'
      ? en
      : (JSON.parse(readFileSync(new URL(`../src/renderer/i18n/messages/${locale}.json`, import.meta.url), 'utf8')) as Catalog)
  ])
) as Record<Locale, Catalog>

test('the stored choice wins, then the system languages in order, then English', () => {
  assert.equal(resolveLocale('fr', ['zh-CN', 'en-US']), 'fr')
  assert.equal(resolveLocale(null, ['sv-SE', 'es-MX', 'en-US']), 'es')
  assert.equal(resolveLocale('xx', ['ar-SA']), 'ar')
  assert.equal(resolveLocale(undefined, ['sv', 'fi']), 'en')
  for (const tag of ['zh', 'zh-CN', 'zh-SG', 'zh-Hans-CN', 'zh-Hans-TW']) assert.equal(matchLocale(tag), 'zh')
  for (const tag of ['zh-Hant', 'zh-TW', 'zh_HK', 'zh-MO', 'ZH_hANT_cn']) assert.equal(matchLocale(tag), 'zh-Hant')
  assert.equal(matchLocale(' RU-ru '), 'ru')
  assert.equal(matchLocale(''), null)
  assert.equal(localeDir('ar'), 'rtl')
  assert.equal(localeDir('fr'), 'ltr')
})

test('the tray, notifications and dialogs speak every interface language', () => {
  const tables = locales.map((locale) => textFor(locale))
  assert.equal(new Set(tables).size, locales.length)
  assert.equal(textFor('fr-CA'), textFor('fr'))
  assert.equal(textFor('de-DE'), textFor('de'))
  assert.equal(textFor('sv-SE'), textFor('en'))
  assert.equal(textFor('zh-HK'), textFor('zh-Hant'))
  assert.equal(textFor('pt-PT'), textFor('pt-BR'))
  for (const text of tables) {
    for (const [key, value] of Object.entries(text)) {
      const call = value as (...args: string[]) => unknown
      const shown: unknown = typeof value === 'function' ? call(...Array<string>(value.length).fill('1')) : value
      assert.ok(typeof shown === 'string' && shown.length > 0, key)
    }
  }
  for (const text of tables.slice(1)) assert.notEqual(text.state('locked'), 'locked')
  // A file name is shown as it is, whatever it contains.
  for (const text of tables) assert.ok(text.nameTaken(1, "$& $$ $' {n}.txt").includes("$& $$ $' {n}.txt"))
})

/** The `{name}` placeholders of a label, sorted. */
const placeholders = (text: string) => [...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort()

test('every window catalog has the labels and placeholders of the English one', () => {
  for (const [name, catalog] of Object.entries(catalogs)) {
    if (name === 'en') continue
    for (const part of ['messages', 'approvalStates', 'sessionStates'] as const) {
      const source: Record<string, string> = en[part]
      const target: Record<string, string> = catalog[part]
      assert.deepEqual(Object.keys(target).sort(), Object.keys(source).sort(), `${name}.${part}`)
      for (const key of Object.keys(source)) {
        assert.ok(target[key].trim(), `${name}.${part}.${key} is empty`)
        assert.deepEqual(placeholders(target[key]), placeholders(source[key]), `${name}.${part}.${key}`)
      }
    }
  }
})

test('Windows shows its own hardware where a label names the Mac’s', () => {
  const mac = /\bMacs?\b|Touch ID|Secure Enclave|Mac-/
  for (const [name, catalog] of Object.entries(catalogs)) {
    const messages: Record<string, string> = catalog.messages
    for (const [label, windows] of Object.entries(windowsLabels)) {
      assert.notEqual(windows, label)
      assert.ok(!mac.test(messages[windows!]), `${name}.${windows} names the Mac`)
      assert.deepEqual(placeholders(messages[windows!]), placeholders(messages[label]), `${name}.${windows}`)
    }
    const moved = windowsMovedState('moved', name as Locale, 'win32')
    assert.ok(moved && !mac.test(moved), `${name} moved state on Windows`)
    assert.equal(windowsMovedState('locked', name as Locale, 'win32'), undefined)
    assert.equal(windowsMovedState('moved', name as Locale, 'darwin'), undefined)
  }
  const elsewhere = ['afterApprovalKey', 'approvalKeysUnavailable', 'touchIdOnly', 'biometryOnly', 'wallet.softwareKeyBody', 'wallet.nativeHardware', 'wallet.nativeSoftwareBody', 'presencePassword']
  const named = Object.keys(en.messages).filter((key) => /Touch ID|Secure Enclave|another Mac|Mac password/.test(en.messages[key as keyof typeof en.messages]))
  assert.deepEqual(named.filter((key) => !(key in windowsLabels) && !elsewhere.includes(key)), [])
})

test('desktop and website use the same canonical tags and regional matching', () => {
  assert.deepEqual(locales, webLocales)
  const cases: Record<string, string | null> = {
    'hi-IN': 'hi', 'id-ID': 'id', 'in_ID': 'id', 'pt': 'pt-BR', 'pt-PT': 'pt-BR',
    'PT_br': 'pt-BR', 'ja-JP': 'ja', 'de-AT': 'de', 'de-CH': 'de', 'ko-KR': 'ko',
    'it-CH': 'it', 'tr-TR': 'tr', 'zh-HK': 'zh-Hant', 'zh-MO': 'zh-Hant',
    'zh-Hant-CN': 'zh-Hant', 'zh-Hans-HK': 'zh', 'sv-SE': null, 'vi-VN': 'vi', 'th-TH': 'th', 'fil-PH': 'fil', 'tl_PH': 'fil',
    'ms-MY': 'ms', 'ms-BN': 'ms', 'bn-BD': 'bn', 'bn-IN': 'bn', 'ur-PK': 'ur', 'ur-IN': 'ur',
    'pl-PL': 'pl', 'nl-NL': 'nl', 'nl-BE': 'nl'
  }
  for (const [tag, expected] of Object.entries(cases)) {
    assert.equal(matchLocale(tag), expected, tag)
    assert.equal(webMatchLocale(tag), expected, tag)
  }
  for (const language of locales) {
    assert.equal(matchLocale(language), language)
    assert.equal(resolveLocale(language, ['en']), language)
    assert.equal(localeDir(language), (language === 'ar' || language === 'ur') ? 'rtl' : 'ltr')
  }
})
