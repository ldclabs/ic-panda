/**
 * The `dmsg` the desktop runs. A packaged app carries its release's `dmsg`
 * and runs it only as `dmsg install`, which puts it at the shared location
 * unless the one there is newer or Homebrew's and, on macOS, signed by the
 * same Developer ID team; the app then runs the
 * installed one, so the CLI, agents and the app share one binary and one
 * daemon. Development builds use `DMSG_BIN` or `dmsg` on PATH.
 */
import { execFile } from 'node:child_process'
import { mkdirSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { promisify } from 'node:util'
import { gte, valid } from 'semver'

const run = promisify(execFile)

export interface Runtime {
  /** The binary to run. */
  binary: string
  /** What `dmsg install` did: installed, upgraded, replaced, current, kept_newer or homebrew. */
  action?: string
  /** The installed binary's version, when known. */
  version?: string
}

interface RuntimeStamp {
  bundledPath: string
  bundledSize: number
  bundledMtimeMs: number
  installedPath: string
  installedSize: number
  installedMtimeMs: number
  version?: string
}

/** A retained or already-running daemon must understand the desktop release using it. */
export function requireRuntimeVersion(version: unknown, minimum: string) {
  if (typeof version !== 'string' || !valid(version) || !gte(version, minimum)) {
    throw new Error(`dMsg ${minimum} needs daemon ${minimum} or newer; found ${String(version ?? 'unknown')}. Let pending work finish and retry. If Homebrew manages dmsg, run brew upgrade dmsg dmsg-desktop.`)
  }
}

function readCachedRuntime(bundled: string, cacheFile?: string): Runtime | null {
  if (!cacheFile) return null
  try {
    const stamp = JSON.parse(readFileSync(cacheFile, 'utf8')) as Partial<RuntimeStamp>
    if (stamp.bundledPath !== bundled || typeof stamp.installedPath !== 'string' || typeof stamp.version !== 'string' || !valid(stamp.version)) {
      return null
    }
    const bStat = statSync(bundled)
    const iStat = statSync(stamp.installedPath)
    if (
      !bStat.isFile() ||
      !iStat.isFile() ||
      bStat.size !== stamp.bundledSize ||
      bStat.mtimeMs !== stamp.bundledMtimeMs ||
      iStat.size !== stamp.installedSize ||
      iStat.mtimeMs !== stamp.installedMtimeMs
    ) {
      return null
    }
    return { binary: stamp.installedPath, action: 'current', version: stamp.version }
  } catch {
    return null
  }
}

function writeCachedRuntime(bundled: string, runtime: Runtime, cacheFile?: string) {
  if (!cacheFile || !runtime.version || !valid(runtime.version)) return
  try {
    const bStat = statSync(bundled)
    const iStat = statSync(runtime.binary)
    const stamp: RuntimeStamp = {
      bundledPath: bundled,
      bundledSize: bStat.size,
      bundledMtimeMs: bStat.mtimeMs,
      installedPath: runtime.binary,
      installedSize: iStat.size,
      installedMtimeMs: iStat.mtimeMs,
      version: runtime.version
    }
    mkdirSync(dirname(cacheFile), { recursive: true })
    const tmp = `${cacheFile}.tmp.${process.pid}`
    writeFileSync(tmp, JSON.stringify(stamp), { mode: 0o600 })
    renameSync(tmp, cacheFile)
  } catch {
    /* Cache persistence is best effort. */
  }
}

export async function resolveRuntime(
  packaged: boolean,
  resources: string,
  cacheFile?: string,
  runner: (file: string, args: string[], options: { timeout: number; windowsHide: boolean }) => Promise<{ stdout: string }> = run
): Promise<Runtime> {
  if (!packaged) return { binary: process.env.DMSG_BIN || 'dmsg' }
  const bundled = join(resources, 'runtime', process.platform === 'win32' ? 'dmsg.exe' : 'dmsg')
  const cached = readCachedRuntime(bundled, cacheFile)
  if (cached) return cached
  const { stdout } = await runner(bundled, ['--json', 'install'], { timeout: 60_000, windowsHide: true })
  const report = JSON.parse(stdout.trim().split('\n').pop()!) as { action: string; path: string; version?: string }
  const runtime: Runtime = { binary: report.path, action: report.action, version: report.version }
  writeCachedRuntime(bundled, runtime, cacheFile)
  return runtime
}
