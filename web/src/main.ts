import './lib/appearance.svelte';
import './lib/design/base.css';
import { mount } from 'svelte';
import App from './App.svelte';
import { loadCore } from './lib/core';
import { sync } from './lib/sync/client';
import { onStorageWait } from './lib/sync/persist';
import { RESTORING_TEXT, STORAGE_BLOCKED_TEXT } from './lib/notices';

import { pathTarget } from './lib/share-links';
import { watchUpdates } from './lib/updates.svelte';
import { warmIcons } from './lib/icons';
import { warmScreens } from './lib/lazy-screens';

// a shared link (D-109) loads the app at /post/<id> or /message/<id>: open what it points at
const shared = pathTarget(location.pathname);
if (shared) {
  history.replaceState(null, '', `/#/${shared.kind === 'post' ? 'journal/post' : 'message'}/${shared.id}`);
  // the router read the address when it was imported, before this
  dispatchEvent(new HashChangeEvent('hashchange'));
}

await loadCore();
/** A note shown before the app opens. */
const note = (text: string): HTMLParagraphElement => {
  const p = document.createElement('p');
  p.setAttribute('role', 'alert');
  p.style.cssText = 'margin: 2rem auto; max-width: 32rem; padding: 0 1rem; font: 16px/1.5 system-ui, sans-serif;';
  p.textContent = text;
  return p;
};
// an older Chorus open in another tab holds the storage: say so until it closes (the app opens then)
const waitNote = note(STORAGE_BLOCKED_TEXT);
const stopWaiting = onStorageWait((w) => { if (w === 'blocked' && !waitNote.isConnected) document.body.prepend(waitNote); });
// changes only the page-close journal holds couldn't be read back: the app stays closed until they
// are (r19). Retry tries again here; a second Retry reloads, which fetches every file again.
const restoring = (attempt: number) => new Promise<void>((retry) => {
  const p = note(`${RESTORING_TEXT} `);
  const b = document.createElement('button');
  b.textContent = 'Retry';
  b.onclick = () => { if (attempt > 1) location.reload(); else { p.remove(); retry(); } };
  p.append(b);
  document.body.prepend(p);
});
await sync.start(restoring);
stopWaiting();
waitNote.remove();
mount(App, { target: document.getElementById('app')! });
performance.mark('chorus:mounted');
warmIcons();
warmScreens();

// offline app shell in production builds (plugins/service-worker.ts)
if (import.meta.env.PROD && 'serviceWorker' in navigator) {
  navigator.serviceWorker.register('/sw.js').then(watchUpdates).catch((e) => console.warn('service worker failed', e));
}
