import assert from 'node:assert/strict'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { requireRuntimeVersion, resolveRuntime } from '../src/main/runtime.ts'

test('a desktop beta cannot attach to an older stable daemon or an earlier beta', () => {
  assert.throws(() => requireRuntimeVersion('1.2.4', '1.3.0-beta.1'), /needs daemon/)
  assert.throws(() => requireRuntimeVersion('1.3.0-beta.2', '1.3.0-beta.10'), /needs daemon/)
  assert.throws(() => requireRuntimeVersion(undefined, '1.3.0'), /unknown/)
  requireRuntimeVersion('1.3.0-beta.10', '1.3.0-beta.2')
  requireRuntimeVersion('1.3.0', '1.3.0-beta.10')
  requireRuntimeVersion('1.3.0', '1.3.0')
})

test('resolveRuntime reuses verified install stamp until bundled or installed binary changes', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'dmsg-runtime-cache-'))
  try {
    const resources = join(dir, 'resources')
    const runtimeDir = join(resources, 'runtime')
    mkdirSync(runtimeDir, { recursive: true })
    const exeName = process.platform === 'win32' ? 'dmsg.exe' : 'dmsg'
    const bundled = join(runtimeDir, exeName)
    const installed = join(dir, 'bin', exeName)
    mkdirSync(join(dir, 'bin'), { recursive: true })
    writeFileSync(bundled, 'bundled-v2.2.8')
    writeFileSync(installed, 'installed-v2.2.8')
    const cacheFile = join(dir, 'userData', 'runtime-cache.json')

    let spawns = 0
    const runner = async () => {
      spawns++
      return { stdout: JSON.stringify({ action: 'current', path: installed, version: '2.2.8' }) }
    }

    const first = await resolveRuntime(true, resources, cacheFile, runner)
    assert.equal(spawns, 1)
    assert.equal(first.binary, installed)
    assert.equal(first.version, '2.2.8')

    // Warm start with unchanged binaries skips spawning `dmsg install`.
    const second = await resolveRuntime(true, resources, cacheFile, runner)
    assert.equal(spawns, 1)
    assert.equal(second.binary, installed)
    assert.equal(second.version, '2.2.8')

    // Any modification to the installed binary invalidates the stamp and re-runs `dmsg install`.
    writeFileSync(installed, 'upgraded-installed-v2.2.9-bytes')
    await resolveRuntime(true, resources, cacheFile, runner)
    assert.equal(spawns, 2)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
