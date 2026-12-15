// The notifications page: turns web push on or off in this browser and
// sends a test. The server keeps the subscription; the browser keeps the
// permission.
(() => {
  const box = document.getElementById('ag_push');
  if (!box) return;
  const state = document.getElementById('ag_push-state');
  const on = document.getElementById('ag_push-on');
  const off = document.getElementById('ag_push-off');
  const test = document.getElementById('ag_push-test');
  const say = (text) => { state.textContent = text; };
  const show = (known) => {
    on.hidden = known;
    off.hidden = !known;
    test.hidden = !known;
  };

  const call = async (url, body) => {
    const response = await fetch(url, {
      method: body === undefined ? 'GET' : 'POST',
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: 'same-origin',
    });
    let answer = {};
    try {
      answer = await response.json();
    } catch {
      answer = {};
    }
    if (!response.ok) throw new Error(answer.error || `the server answered ${response.status}`);
    return answer;
  };

  const standalone = window.matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
  const ios = /iPad|iPhone|iPod/.test(navigator.userAgent)
    || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
  if (!window.isSecureContext) {
    say('Browsers allow notifications only on an https address, or on localhost.');
    return;
  }
  if (!('serviceWorker' in navigator) || !('PushManager' in window) || !('Notification' in window)) {
    say(ios && !standalone
      ? 'On an iPhone or iPad, add ag to your Home Screen first: choose Share, then Add to Home Screen. Open ag from the Home Screen and come back to this page.'
      : 'This browser cannot show web notifications.');
    return;
  }

  const bytes = (text) => {
    const padded = text + '='.repeat((4 - (text.length % 4)) % 4);
    const raw = atob(padded.replace(/-/g, '+').replace(/_/g, '/'));
    return Uint8Array.from(raw, (c) => c.charCodeAt(0));
  };
  const current = async () => {
    const registration = await navigator.serviceWorker.getRegistration('/');
    return registration ? registration.pushManager.getSubscription() : null;
  };

  async function refresh() {
    if (Notification.permission === 'denied') {
      show(false);
      on.hidden = true;
      say('Notifications are blocked for this site in the browser settings. Allow them there, then reload this page.');
      return;
    }
    const subscription = await current();
    let known = false;
    if (subscription && Notification.permission === 'granted') {
      try {
        known = (await call('/notifications/push/state', { endpoint: subscription.endpoint })).subscribed === true;
      } catch (error) {
        // Not knowing is not off: keep both ways open and say why.
        on.hidden = false;
        off.hidden = false;
        test.hidden = true;
        say(`Could not check this browser: ${error.message}. Reload the page to try again.`);
        return;
      }
    }
    show(known);
    say(known ? 'Notifications are on in this browser.' : 'Notifications are off in this browser.');
  }

  on.addEventListener('click', async () => {
    on.disabled = true;
    try {
      const permission = await Notification.requestPermission();
      if (permission !== 'granted') {
        say('The browser did not allow notifications.');
        return;
      }
      const registration = await navigator.serviceWorker.register('/sw.js', { scope: '/' });
      await navigator.serviceWorker.ready;
      const { key } = await call('/notifications/push/key');
      let subscription = await registration.pushManager.getSubscription();
      if (!subscription) {
        subscription = await registration.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: bytes(key),
        });
      }
      await call('/notifications/push', subscription.toJSON());
      await refresh();
    } catch (error) {
      say(`Notifications did not turn on: ${error.message}`);
    } finally {
      on.disabled = false;
    }
  });

  off.addEventListener('click', async () => {
    const subscription = await current();
    if (subscription) {
      try {
        await call('/notifications/push/remove', { endpoint: subscription.endpoint });
      } catch {
        // The browser still forgets it below.
      }
      await subscription.unsubscribe();
    }
    await refresh();
  });

  test.addEventListener('click', async () => {
    test.disabled = true;
    try {
      const { delivered } = await call('/notifications/push/test', {});
      say(delivered === 1 ? 'Sent a test to 1 browser.' : `Sent a test to ${delivered} browsers.`);
    } catch (error) {
      say(`The test did not go: ${error.message}`);
    } finally {
      test.disabled = false;
    }
  });

  refresh();
})();
