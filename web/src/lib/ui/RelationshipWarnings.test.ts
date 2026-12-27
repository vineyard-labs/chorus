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
