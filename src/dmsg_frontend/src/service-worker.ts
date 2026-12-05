/// <reference lib="webworker" />

import { clientsClaim } from 'workbox-core'
import { ExpirationPlugin } from 'workbox-expiration'
import {
  cleanupOutdatedCaches,
  precacheAndRoute,
  type PrecacheEntry
} from 'workbox-precaching'
import { registerRoute } from 'workbox-routing'
import { CacheFirst } from 'workbox-strategies'
import { catalogCacheName, isCatalogResponse } from './lib/i18n/catalog-cache'

declare let self: ServiceWorkerGlobalScope

self.skipWaiting()
clientsClaim()

const precaches = self.__WB_MANIFEST
const indexHtml = precaches.find((entry) =>
  (entry as PrecacheEntry).url.endsWith('index.html')
) as PrecacheEntry | undefined

if (indexHtml) {
  precaches.push(Object.assign({}, indexHtml, { url: 'index.html' }))
}
precacheAndRoute(precaches)
// The asset canister can respond to a missing asset with the HTML shell.
registerRoute(
  ({ sameOrigin, url }) =>
    sameOrigin &&
    /^\/_app\/immutable\/assets\/locale-[^/]+\.json$/.test(url.pathname),
  new CacheFirst({
    cacheName: catalogCacheName,
    plugins: [
      new ExpirationPlugin({ maxEntries: 64 }),
      {
        cacheWillUpdate: async ({ response }) =>
          isCatalogResponse(response) ? response : null
      }
    ]
  })
)
cleanupOutdatedCaches()
