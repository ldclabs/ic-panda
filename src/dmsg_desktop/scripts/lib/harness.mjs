import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import electronPath from 'electron'
import { _electron as electron } from 'playwright'
import { WebSocketServer } from 'ws'
import { isManaged, line, matches, sorted } from '../../src/renderer/views/vault/vault.ts'

export async function waitFor(predicate, { timeoutMs = 10000, intervalMs = 20, message = 'fixture condition timed out' } = {}) {
  const until = Date.now() + timeoutMs
  while (Date.now() < until) {
    if (await predicate()) return
    await new Promise((r) => setTimeout(r, intervalMs))
  }
  assert.ok(await predicate(), message)
}

/** The daemon's `vault/browse` answer, for a mock that keeps whole items: summaries without notes, files and fields. */
export function browseVault(entries, { query, kind, tag, favorites, sort, offset = 0, limit = 200 } = {}) {
  const found = entries.filter(({ item }) => matches(item, query ?? '') && (!kind || item.type === kind) && (!tag || item.tags.includes(tag)) && (!favorites || item.favorite))
  return {
    total: found.length,
    hasMore: offset + limit < found.length,
    items: sorted(found, sort === 'title' ? 'title' : 'updated').slice(offset, offset + limit).map(({ id, revision, item, synced = true, save_state, conflict = false, deleted = false }) => ({
      id, revision, kind: item.type, title: item.title, subtitle: line(item, () => ''), favorite: item.favorite, tags: item.tags,
      synced, saveState: save_state ?? (synced ? 'synced' : 'pending'), conflict, deleted, reserved: isManaged(item), createdAt: item.createdAt, updatedAt: item.updatedAt
    }))
  }
}

/** Capture language, theme and window-size combinations, checking for overflow. */
export async function formMatrix(app, page, shots, name, selector, matrix = [
  ['zh', 'light', 1180, 760], ['zh', 'dark', 760, 540],
  ['fr', 'light', 760, 540], ['ar', 'dark', 760, 540]
]) {
  const window = await app.browserWindow(page)
  for (const [locale, theme, width, height] of matrix) {
    await window.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
    await page.evaluate(async ({ locale, theme }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(theme) }, { locale, theme })
    await page.waitForSelector(`html[lang|="${locale}"]`)
    await page.waitForFunction((dark) => matchMedia('(prefers-color-scheme: dark)').matches === dark, theme === 'dark')
    if (!selector.includes('popover')) await page.locator(selector).evaluate((el) => el.scrollIntoView({ block: 'nearest', inline: 'nearest' }))
    if (name === 'channel-retry') await page.getByTestId('outgoing-retry').scrollIntoViewIfNeeded()
    if (name === 'channel-queued') await page.getByTestId('message-outgoing').last().scrollIntoViewIfNeeded()
    if (name === 'vault-tag-dialog') {
      await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h, [width, height])
      await page.locator(selector).getByRole('textbox').click({ trial: true })
      assert.ok(await page.getByTestId('vault-new-dialog').evaluate((dialog) => {
        const bounds = dialog.getBoundingClientRect()
        return dialog.querySelector('header').getBoundingClientRect().top >= bounds.top &&
          dialog.querySelector('footer').getBoundingClientRect().bottom <= bounds.bottom
      }), 'focusing the tags keeps the dialog title and actions visible')
    }
    if (selector.includes('popover') || selector.includes('dialog') || selector.includes('generator') || name.startsWith('transfer-')) {
      await page.waitForFunction((selector) => {
        const r = document.querySelector(selector)?.getBoundingClientRect()
        return r && r.x >= 0 && r.y >= 0 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1
      }, selector)
    }
    assert.ok(await page.locator(selector).evaluate((el) => el.scrollWidth <= el.clientWidth + 1), `${name} fits ${locale} ${width}`)
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} no window overflow`)
    await page.screenshot({ path: join(shots, `controls-${name}-${locale}-${theme}-${width}.png`), animations: 'disabled' })
  }
  await window.evaluate((window) => window.setContentSize(1180, 760))
  await page.evaluate(async () => { await window.dmsg.setLocale('en'); await window.dmsg.setAppearance('light') })
  await page.waitForSelector('html[lang="en"]')
  await page.waitForFunction(() => !matchMedia('(prefers-color-scheme: dark)').matches && innerWidth === 1180 && innerHeight === 760)
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))))
}

/** Launch the built Electron app against an isolated temp profile and mock WebSocket daemon. */
export async function launchMockDesktop({
  methods,
  token = 'desktop-ui-fixture',
  prefix = 'dmsg-desktop-ui-',
  shotsDir = 'test-results/smoke',
  locale = 'en',
  appearance = 'light',
  colorScheme = null,
  fallbackNull = false,
  wrapMode = false,
  defaultErrorCode = 'INVALID_INPUT',
  onRequest,
  env = {},
  timeout = 15000,
  keepProfile = false
}) {
  const calls = []
  const sockets = new Set()
  const pageErrors = []
  let sequence = 0

  const emit = (type = 'approval/changed', data = null) => {
    const event = JSON.stringify({ jsonrpc: '2.0', method: 'event', params: { seq: ++sequence, type, data } })
    for (const socket of sockets) socket.send(event)
  }

  const table = typeof methods === 'function' ? methods({ emit }) : methods
  // A mock names its items once, in `vault/list`; the vault reads them as summaries and opens one in full.
  if (table['vault/list']) {
    table['vault/browse'] ??= async (p) => browseVault(await table['vault/list']({ trash: p.trash }), p)
    table['vault/show'] ??= async (p) => (await table['vault/list']({})).find((entry) => entry.id === p.id)
  }

  const server = createServer((req, res) => {
    if (onRequest) return onRequest(req, res)
    res.writeHead(404).end()
  })
  const wss = new WebSocketServer({ noServer: true })
  server.on('upgrade', (req, socket, head) => {
    if (req.headers.authorization !== `Bearer ${token}`) return socket.destroy()
    wss.handleUpgrade(req, socket, head, (ws) => {
      sockets.add(ws)
      ws.on('close', () => sockets.delete(ws))
      ws.on('message', async (bytes) => {
        const m = JSON.parse(String(bytes))
        calls.push(m)
        try {
          const handler = table[m.method]
          if (!handler && !fallbackNull) {
            ws.send(JSON.stringify({ jsonrpc: '2.0', id: m.id, error: { code: -32601, message: 'Not found', data: { code: 'NOT_FOUND' } } }))
            return
          }
          let result = handler ? await handler(m.params ?? {}) : null
          if (wrapMode && m.params?.mode) {
            result = { state: 'present', data: result, observed_at_ms: Date.now(), stale: false, refreshing: false, error: null }
          }
          ws.send(JSON.stringify({ jsonrpc: '2.0', id: m.id, result: fallbackNull ? (result ?? null) : result }))
        } catch (error) {
          const code = error?.code ?? error?.data?.code ?? (error instanceof Error && /^[A-Z][A-Z0-9_]+$/.test(error.message) ? error.message : defaultErrorCode)
          ws.send(JSON.stringify({ jsonrpc: '2.0', id: m.id, error: { code: -32000, message: error?.message ?? String(error), data: { code } } }))
        }
      })
    })
  })

  await new Promise((r) => server.listen(0, '127.0.0.1', r))
  const port = server.address().port
  const url = `http://127.0.0.1:${port}`
  const profile = await mkdtemp(join(tmpdir(), prefix))
  const shots = resolve(shotsDir)
  await mkdir(shots, { recursive: true })
  if (locale) await writeFile(join(profile, 'locale'), locale)
  if (appearance) await writeFile(join(profile, 'appearance'), appearance)

  const app = await electron.launch({
    executablePath: electronPath,
    ...(colorScheme !== undefined ? { colorScheme } : {}),
    args: [resolve('.')],
    env: {
      ...process.env,
      DMSG_DESKTOP_TEST: '1',
      DMSG_DESKTOP_USER_DATA: profile,
      DMSG_DESKTOP_DAEMON: url,
      DMSG_DESKTOP_TOKEN: token,
      DMSG_HOME: join(profile, 'home'),
      ...env
    }
  })

  const watch = (page) => {
    page.setDefaultTimeout(timeout)
    page.on('pageerror', (error) => {
      pageErrors.push(error.message)
      console.error('Renderer error:', error.message)
    })
  }
  app.on('window', watch)
  for (const page of app.windows()) watch(page)
  const main = await app.firstWindow()

  const close = async () => {
    await app.close().catch(() => {})
    for (const ws of sockets) ws.terminate()
    wss.close()
    await new Promise((r) => server.close(() => r()))
    if (!keepProfile) await rm(profile, { recursive: true, force: true }).catch(() => {})
  }

  return { app, main, methods: table, server, wss, port, url, profile, shots, calls, sockets, pageErrors, emit, waitFor, close }
}
