import { readdirSync, readFileSync } from 'node:fs';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';

// The shared `last_leaves_*` vectors (fixtures/member_state) through a real replica: when each member last
// stopped fronting, over all of our fronts, from the operations themselves.
const dir = new URL('../../../fixtures/member_state/', import.meta.url);
const vectors = readdirSync(dir).filter((f) => f.startsWith('last_leaves_'))
  .map((f) => [f, JSON.parse(readFileSync(new URL(f, dir), 'utf8'))] as const);

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

it('has the vectors', () => expect(vectors).toHaveLength(3));
it.each(vectors)('%s', (_, { args: [account, ops], expect: left }) => {
  const r = new WebReplica('device', 1);
  try {
    r.absorb(JSON.stringify(ops), '[]');
    expect(JSON.parse(r.lastLeaves(account))).toEqual(left);
  } finally { r.free(); }
});
