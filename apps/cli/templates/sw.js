// ag's service worker: it shows the notices the server pushes, and opens the
// page a notice is about when it is clicked. It caches nothing.
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('push', (event) => {
  let data = {};
  try {
    data = event.data ? event.data.json() : {};
  } catch {
    data = { body: event.data ? event.data.text() : '' };
  }
  const options = { body: data.body || '', data: { url: data.url || '/' } };
  if (data.tag) {
    options.tag = data.tag;
    options.renotify = true;
  }
  event.waitUntil(self.registration.showNotification(data.title || 'ag', options));
});

// A browser may renew its subscription on its own, even with no page open.
// Tell the server the new one, while the session lasts, and forget the old.
self.addEventListener('pushsubscriptionchange', (event) => {
  const post = (url, body) => fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    credentials: 'same-origin',
  });
  event.waitUntil((async () => {
    let fresh = event.newSubscription;
    if (!fresh) {
      const options = event.oldSubscription && event.oldSubscription.options;
      if (!options || !options.applicationServerKey) return;
      fresh = await self.registration.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: options.applicationServerKey,
      });
    }
    await post('/notifications/push', fresh.toJSON());
    if (event.oldSubscription && event.oldSubscription.endpoint !== fresh.endpoint) {
      await post('/notifications/push/remove', { endpoint: event.oldSubscription.endpoint });
    }
  })());
});

self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const wanted = (event.notification.data && event.notification.data.url) || '/';
  const target = new URL(wanted, self.location.origin);
  // A notice only ever opens a page of this server.
  if (target.origin !== self.location.origin) return;
  event.waitUntil((async () => {
    const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const client of windows) {
      if (new URL(client.url).origin !== target.origin) continue;
      if ('navigate' in client) {
        try {
          await client.navigate(target.href);
        } catch {
          // A page the worker does not control cannot be moved; focus it.
        }
      }
      if ('focus' in client) await client.focus();
      return;
    }
    await self.clients.openWindow(target.href);
  })());
});
