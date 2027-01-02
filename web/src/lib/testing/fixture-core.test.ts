// The shipped core has none of the fixture tests' exports, and the app never reaches for the core that has them:
// the wasm budget (SPEC §9) measures what the app downloads.
import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { expect, it } from 'vitest';
import { fixtureCore } from './fixture-core';

const exported = async (path: string): Promise<string[]> => WebAssembly.Module
  .exports(await WebAssembly.compile(readFileSync(new URL(path, import.meta.url))))
  .filter((e) => e.kind === 'function').map((e) => e.name);

it('ships a core without the exports only fixtures call, and otherwise the same', async () => {
  const [shipped, fixtures] = await Promise.all(
    ['../core/pkg/chorus_wasm_bg.wasm', '../../../fixture-core/chorus_wasm_bg.wasm'].map(exported));
  expect(shipped.length).toBeGreaterThan(50);
  const extra = (a: string[], b: string[]) => a.filter((name) => !b.includes(name)).sort();
  expect(extra(fixtures, shipped)).toEqual(Object.keys(fixtureCore).sort());
  expect(extra(shipped, fixtures)).toEqual([]);
});

it('only tests import the fixture core', () => {
  const src = fileURLToPath(new URL('../../', import.meta.url));
  const files = readdirSync(src, { recursive: true, encoding: 'utf8' }).map((f) => f.replaceAll('\\', '/'))
    .filter((f) => /\.(ts|svelte|js)$/.test(f) && !f.startsWith('lib/core/pkg/'));
  const users = files.filter((f) => /['"`][^'"`\n]*fixture-core/.test(readFileSync(src + f, 'utf8')));
  expect(users.filter((f) => !f.endsWith('.test.ts'))).toEqual(['lib/testing/fixture-core.ts']);
  expect(users.length).toBeGreaterThan(4);
});
