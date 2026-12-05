export const catalogCacheName = 'dmsg-locale-catalogs'

export function isCatalogResponse(response: Response): boolean {
  const contentType = response.headers.get('Content-Type')?.split(';', 1)[0]
  return (
    response.status === 200 &&
    contentType?.trim().toLowerCase() === 'application/json'
  )
}
