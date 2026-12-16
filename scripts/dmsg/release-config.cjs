/** One version rule for CI and both desktop packagers. Tags equal the version, without a prefix. */
const { bridgeVersions } = require('./macos-signing.json')

function assertLegacyLatest(tag) {
  if (!bridgeVersions.includes(tag)) throw new Error(`GitHub Latest must point to a published LDC bridge (${bridgeVersions.join(' or ')}); found ${tag}`)
}

function releaseConfig(version) {
  if (typeof version !== 'string' || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-beta\.(0|[1-9]\d*))?$/.test(version)) {
    throw new Error(`Expected X.Y.Z or X.Y.Z-beta.N, got ${version}`)
  }
  const prerelease = version.includes('-')
  if (bridgeVersions.includes(version)) throw new Error('The published bridges must retain their LDC signatures')
  // Older stable clients find their LDC bridge through /releases/latest.
  return { version, channel: prerelease ? 'beta' : 'latest', prerelease, make_latest: false }
}

function publishConfig(version) {
  const { channel } = releaseConfig(version)
  return { provider: 'generic', url: `https://github.com/ldclabs/ic-panda/releases/download/${version}/`, channel, useMultipleRangeRequest: false }
}

function resolvePublishIntent(version, { eventName = '', refType = '', refName = '', ref = '', publishTag = '' } = {}) {
  releaseConfig(version)
  const requested = typeof publishTag === 'string' ? publishTag.trim() : ''
  if (refType === 'tag') {
    if (refName !== version) throw new Error(`Tag ${refName} does not name dMsg ${version}`)
    if (requested) throw new Error('publish_tag is only supported for workflow_dispatch')
    return { publish: true, publish_mode: 'tag' }
  }
  if (!requested) {
    return { publish: false, publish_mode: 'none' }
  }
  if (eventName !== 'workflow_dispatch') {
    throw new Error(`publish_tag is only supported for workflow_dispatch; got ${eventName || '(unset)'}`)
  }
  if (ref !== 'refs/heads/main') {
    throw new Error(`publish_tag is only allowed from main; got ${ref || '(unset)'}`)
  }
  if (requested !== version) {
    throw new Error(`publish_tag ${requested} does not name dMsg ${version}`)
  }
  return { publish: true, publish_mode: 'existing_tag' }
}

function assertAndroidVersion(releaseVersion, androidVersionName) {
  const { prerelease } = releaseConfig(releaseVersion)
  const expectedBase = releaseVersion.split('-')[0]
  if (prerelease) {
    if (androidVersionName !== releaseVersion && androidVersionName !== expectedBase) {
      throw new Error(`Android versionName is ${androidVersionName}, expected ${releaseVersion} or ${expectedBase}`)
    }
  } else if (androidVersionName !== releaseVersion) {
    throw new Error(`Android versionName is ${androidVersionName}, expected ${releaseVersion}`)
  }
}

module.exports = { releaseConfig, publishConfig, assertLegacyLatest, assertAndroidVersion, resolvePublishIntent }

if (require.main === module) {
  const { readFileSync, appendFileSync } = require('node:fs')
  const { resolve } = require('node:path')
  const root = resolve(__dirname, '../..')
  const cli = readFileSync(resolve(root, 'src/dmsg_cli/Cargo.toml'), 'utf8').match(/^version = "([^"]+)"/m)?.[1]
  const desktop = JSON.parse(readFileSync(resolve(root, 'src/dmsg_desktop/package.json'), 'utf8')).version
  const android = readFileSync(resolve(root, 'src/dmsg_android/app/build.gradle.kts'), 'utf8').match(/^\s*versionName\s*=\s*"([^"]+)"/m)?.[1]
  if (cli !== desktop) throw new Error(`dmsg_cli is ${cli}, the desktop is ${desktop}`)
  const config = releaseConfig(cli)
  assertAndroidVersion(cli, android)
  const intent = resolvePublishIntent(cli, {
    eventName: process.env.GITHUB_EVENT_NAME,
    refType: process.env.GITHUB_REF_TYPE,
    refName: process.env.GITHUB_REF_NAME,
    ref: process.env.GITHUB_REF,
    publishTag: process.env.DMSG_PUBLISH_TAG,
  })
  const output = Object.entries({ ...config, ...intent }).map(([key, value]) => `${key}=${value}`).join('\n') + '\n'
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, output)
  process.stdout.write(output)
}
