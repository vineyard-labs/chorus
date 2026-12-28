import { expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT } from '../testing/mounted';

it('asks for device warnings with each capability alone before signalling ready', async () => {
  const code = await bundleMounted({
    name: 'warnings',
    resolveId: s => s === 'test:entry' || s === '../sync/client' ? s : undefined,
    load: id => id === '../sync/client' ? `
      export const sync = { newId: () => 'snapshot', enabledCaps: [window.cap],
        relationshipDevices: async () => ({}), relationshipWarnings: (_, ops) => [ops[0]] };`
      : id === 'test:entry' ? `
        import { mount } from 'svelte';
        import Warnings from '${WEB_ROOT}/src/lib/ui/RelationshipWarnings.svelte';
        mount(Warnings, { target: document.body, props: { plan: () => ['warning'], onready: () => document.body.dataset.ready = 'yes' } });` : undefined,
  });
  const browser = await launchChrome();
  try {
    for (const cap of ['ident1', 'ident4m', 'ident4']) {
      const page = await browser.newPage();
      await page.addScriptTag({ content: `window.cap = '${cap}';` + code });
      await page.waitForSelector('[role=status]', { timeout: 5000 });
      expect(await page.textContent('[role=status]')).toContain('warning');
      expect(await page.getAttribute('body', 'data-ready')).toBe('yes');
      await page.close();
    }
  } finally { await browser.close(); }
});

it('a request that ends after the draft it was for was replaced says nothing', async () => {
  const code = await bundleMounted({
    name: 'late-warnings',
    resolveId: s => s === 'test:entry' || s === '../sync/client' ? s : undefined,
    load: id => id === '../sync/client' ? `
      window.asked = [];
      export const sync = { newId: () => 'snapshot', enabledCaps: ['ident1'],
        relationshipDevices: () => new Promise((yes, no) => window.asked.push({ yes, no })), relationshipWarnings: () => ['line'] };`
      : id === 'test:entry' ? `
        import { mount, unmount } from 'svelte';
        import Warnings from '${WEB_ROOT}/src/lib/ui/RelationshipWarnings.svelte';
        window.ready = [];
        window.draft = (name) => mount(Warnings, { target: document.body, props: { plan: () => [name], onready: () => window.ready.push(name) } });
        window.drop = unmount;` : undefined,
  });
  const browser = await launchChrome();
  try {
    const page = await browser.newPage();
    await page.addScriptTag({ content: code });
    const ready = await page.evaluate(async () => {
      const w = window as any;
      for (const name of ['none', 'failed', 'devices']) { const old = w.draft(name); await Promise.resolve(); await w.drop(old); }
      w.draft('new');
      await new Promise((r) => setTimeout(r, 20));
      w.asked[0].yes(null); w.asked[1].no(new Error('offline')); w.asked[2].yes({});
      await new Promise((r) => setTimeout(r, 300));
      const before = [...w.ready];
      w.asked[3].yes({});
      await new Promise((r) => setTimeout(r, 300));
      return [w.asked.length, before, w.ready];
    });
    expect(ready).toEqual([4, [], ['new']]);
  } finally { await browser.close(); }
}, 30_000);
