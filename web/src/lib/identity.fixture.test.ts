import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { identityShown } from './core/pkg/chorus_wasm.js';

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)));
beforeAll(async () => {
  await loadCore(read('./core/pkg/chorus_wasm_bg.wasm'));
});

const fixtures = JSON.parse(read('../../../fixtures/identity/relations/dual_groups.json').toString());
for (const c of fixtures.cases) {
  it(c.name, () => {
    expect(JSON.parse(identityShown(JSON.stringify(c.projection), 'acct', 10))).toEqual(c.expect);
  });
}
