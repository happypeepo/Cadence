self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(shell)
      .then((cache) => cache.addAll(urls))
      .then(() => self.skipWaiting()),
  )
})
self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      for (const key of await caches.keys()) {
        if (
          (key.startsWith('cadence-shell-') && key !== shell) ||
          (key.startsWith('cadence-runtime') && key !== runtimeCache)
        )
          await caches.delete(key)
      }
      await self.clients.claim()
    })(),
  )
})
self.addEventListener('fetch', (event) => {
  const url = new URL(event.request.url)
  if (url.origin !== location.origin || event.request.method !== 'GET') return
  const runtime = /^\/(ort|runtime)\//.test(url.pathname)
  if (!runtime && !urls.includes(url.pathname)) return
  event.respondWith(
    (async () => {
      const cache = await caches.open(runtime ? runtimeCache : shell)
      if (!runtime && event.request.mode === 'navigate') {
        try {
          const online = await fetch(event.request)
          if (online.ok) return online
        } catch {}
      }
      const hit = await cache.match(url.pathname)
      if (hit) return hit
      const response = await fetch(event.request)
      if (runtime && response.ok) await cache.put(url.pathname, response.clone()).catch(() => {})
      return response
    })(),
  )
})
