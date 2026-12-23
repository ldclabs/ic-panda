#!/usr/bin/env node
/** Keep fixed native/APNs notification copy aligned with the desktop catalogs. */
import { notificationCatalogs } from '../../src/dmsg_desktop/src/shared/notification-text.ts'
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { spawnSync } from 'node:child_process'

const root = fileURLToPath(new URL('../../', import.meta.url))
const check = process.argv.includes('--check')
const catalogs = Object.fromEntries(Object.entries(notificationCatalogs).map(([language, values]) => [language === 'zh' ? 'zh-Hans' : language, values]))
const result = spawnSync('python3', ['-c', `
import json,plistlib,sys
from pathlib import Path
root=Path(sys.argv[1]); check=sys.argv[2]=='check'; catalogs=json.load(sys.stdin)
for language,values in catalogs.items():
    path=root/'src/dmsg_ios/Resources/Localizations'/f'{language}.lproj/Localizable.strings'
    original=path.read_bytes(); content=plistlib.loads(original)
    expected={'dmsg.'+key:value for key,value in values.items()}
    for category,key in [('SECURITY','noticeSecurityBody'),('ACTION','noticeActionBody'),('MESSAGE','noticeMessageBody'),('SERVICE','noticeServiceBody'),('GENERIC','noticeUpdatesBody')]:
        expected['DMSG_NOTIFICATION_'+category]=values[key]
    if check:
        if any(content.get(key)!=value for key,value in expected.items()): raise SystemExit('Notification copy drift: '+language)
    else:
        content.update(expected); path.write_bytes(plistlib.dumps(content,fmt=plistlib.FMT_XML,sort_keys=True))
`, root, check ? 'check' : 'write'], { input: JSON.stringify(catalogs), encoding: 'utf8' })
if (result.status !== 0) throw new Error(result.stderr || result.stdout || 'Notification localization failed')
const path = new URL('../../src/dmsg_ios/Platform/NotificationModels.swift', import.meta.url)
let source = readFileSync(path, 'utf8')
// The fallback also holds native-only copy; only the shared keys follow the catalog.
for (const [key, value] of Object.entries(notificationCatalogs.en)) {
  const line = new RegExp(`^( {8}${JSON.stringify(key)}: )".*"(,?)$`, 'm')
  const next = source.replace(line, (_, name, comma) => name + JSON.stringify(value) + comma)
  if (!line.test(source)) throw new Error(`Missing notification fallback: ${key}`)
  if (check && next !== source) throw new Error(`Notification fallback drift: ${key}`)
  source = next
}
if (!check) writeFileSync(path, source)
console.log(`Notification copy ${check ? 'verified' : 'updated'} in ${Object.keys(catalogs).length} languages`)
