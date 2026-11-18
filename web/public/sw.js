// Service worker for installing the dashboard as an app. It caches nothing:
// the data is live, and a cached page could hide a new version after an
// update. When the monitor can't be reached, page loads get a short offline
// notice instead of the browser's error page. API calls (including the live
// stream) are left alone.
const OFFLINE = `<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sunsynk Monitor</title>
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b0f14;color:#e6edf3;
font:16px system-ui,sans-serif;text-align:center;padding:16px}button{margin-top:16px;padding:10px 18px;
border-radius:8px;border:1px solid #2a3442;background:#151b23;color:inherit;font:inherit}</style></head>
<body><div><p><b>Can't reach the monitor.</b></p><p>Check your connection, then try again.</p>
<button onclick="location.reload()">Try again</button></div></body></html>`

self.addEventListener('install', () => self.skipWaiting())
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()))

self.addEventListener('fetch', (e) => {
  if (e.request.mode !== 'navigate') return
  e.respondWith(
    fetch(e.request).catch(
      () => new Response(OFFLINE, { status: 503, headers: { 'Content-Type': 'text/html; charset=utf-8' } }),
    ),
  )
})
