export const PRIMARY_DOMAIN = 'pandadao.org'
export const PRIMARY_ORIGIN = `https://${PRIMARY_DOMAIN}`
export const RETIRING_DOMAIN = 'panda.fans'

/** Returns true when the page is served from the retiring panda.fans host. */
export function isRetiringHost(hostname: string): boolean {
  return hostname.trim().toLowerCase() === RETIRING_DOMAIN
}

/**
 * Builds the equivalent URL on the primary domain.
 * The /_/airdrop route keeps its legacy II wallet on panda.fans during
 * sunset, so its primary-site CTA points to the pandadao.org homepage
 * rather than implying the same Principal exists on /_/airdrop there.
 */
export function primaryDomainUrl(url: {
  pathname: string
  search?: string
  hash?: string
}): string {
  if (url.pathname.startsWith('/_/')) {
    return `${PRIMARY_ORIGIN}/`
  }
  return `${PRIMARY_ORIGIN}${url.pathname || '/'}${url.search || ''}${url.hash || ''}`
}
