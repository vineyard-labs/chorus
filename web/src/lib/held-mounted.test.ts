import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT as root } from './testing/mounted';

it('Review scrolls the actual heading into view and leaves it keyboard focused at phone width with large text', async () => {
  const { cases } = JSON.parse(readFileSync(new URL('../../../fixtures/identity/held/ui_cards.json', import.meta.url), 'utf8'));
  const input = cases.find((c: {name: string}) => c.name === 'a remap beside another remap').input;
  const script = await bundleMounted({
    name: 'held-review',
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source.endsWith('/held-app')) return 'test:app';
    },
    load(id) {
      if (id === 'test:client') return 'export const sync = {subscribe: () => () => {}}';
      if (id === 'test:app') return `
        export const heldWords = () => ({ name: String, subject: String, layer: String, front: () => null,
          devices: new Map(), time: String, date: String });
        export const heldApp = words => ({ words, reach: () => ({live: true, leader: true}), remapTimes: () => [], canErase: () => true });`;
      if (id === 'test:entry') return `
        import { mount } from 'svelte';
        import Waiting from '${root}/src/lib/ui/WaitingForYou.svelte';
        import { held } from '${root}/src/lib/held-state.svelte.ts';
        mount(Waiting, {target: document.querySelector('main'), props: {projection:{}, deepLinked:true}});
        setTimeout(() => held.view = ${JSON.stringify(input.view)}, 10);`;
    },
  });
  const browser = await launchChrome();
  try {
    const page = await browser.newPage({ viewport: { width: 320, height: 600 } });
    await page.setContent('<!doctype html><style>html{font-size:200%}body{height:4000px}</style><main></main>');
    await page.evaluate(() => scrollTo(0, 2200));
    await page.addScriptTag({ content: script });
    await page.waitForFunction(() => document.activeElement?.id === 'held-heading', null, { timeout: 5000 });
    expect(await page.evaluate(() => scrollY)).toBeLessThan(100);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
    await page.keyboard.press('Tab');
    expect(await page.evaluate(() => document.activeElement?.textContent)).toBe('Apply');
  } finally { await browser.close(); }
});
