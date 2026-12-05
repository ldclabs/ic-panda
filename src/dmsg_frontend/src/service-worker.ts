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
// Cache non-precached immutable chunks (such as on-demand locale catalogs)
// when first requested instead of precaching all 22 non-English bundles.
registerRoute(
  ({ request, sameOrigin, url }) =>
    sameOrigin &&
    request.destination === 'script' &&
    url.pathname.startsWith('/_app/immutable/chunks/'),
  new CacheFirst({
    cacheName: 'dmsg-lazy-chunks',
    plugins: [new ExpirationPlugin({ maxEntries: 64 })]
  })
)
cleanupOutdatedCaches()
