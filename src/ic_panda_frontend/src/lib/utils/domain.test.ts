import { describe, expect, it } from 'vitest'
import { isRetiringHost, primaryDomainUrl } from './domain'

describe('domain migration helpers', () => {
  it('matches only the retiring panda.fans host', () => {
    expect(isRetiringHost('panda.fans')).toBe(true)
    expect(isRetiringHost('PANDA.FANS')).toBe(true)
    expect(isRetiringHost(' panda.fans ')).toBe(true)
    expect(isRetiringHost('pandadao.org')).toBe(false)
    expect(isRetiringHost('dmsg.net')).toBe(false)
    expect(isRetiringHost('localhost')).toBe(false)
    expect(isRetiringHost('sub.panda.fans')).toBe(false)
    expect(isRetiringHost('')).toBe(false)
  })

  it('preserves homepage paths and hashes while keeping /_/ routes on root', () => {
    expect(primaryDomainUrl({ pathname: '/' })).toBe('https://pandadao.org/')
    expect(
      primaryDomainUrl({ pathname: '/', search: '?ref=old', hash: '#projects' })
    ).toBe('https://pandadao.org/?ref=old#projects')
    expect(primaryDomainUrl({ pathname: '/_/airdrop' })).toBe(
      'https://pandadao.org/'
    )
    expect(primaryDomainUrl({ pathname: '/_/airdrop', hash: '#top' })).toBe(
      'https://pandadao.org/'
    )
  })
})
