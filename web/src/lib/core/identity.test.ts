// IDENTITY §11.5: the identity call cases (fixtures/identity/*/*.json with a `call`) through the
// actual wasm bridge, the same vectors chorus-core/tests/identity.rs and Android's
// IdentityConformanceTest run. Resolver cases (no `call`) need a bridge for the whole resolver and
// are Rust-only for now.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { core, loadCore, type LineageReading } from './index';

interface CallCase { name: string; why: string; call: string; input: Record<string, unknown>; expect: unknown }

const root = new URL('../../../../fixtures/identity/', import.meta.url);
const cases: { file: string; c: CallCase }[] = [];
for (const area of readdirSync(root).sort()) {
  const dir = new URL(`${area}/`, root);
  if (!statSync(dir).isDirectory()) continue;
  for (const file of readdirSync(dir).filter((f) => f.endsWith('.json')).sort()) {
    const data = JSON.parse(readFileSync(new URL(file, dir), 'utf8')) as { cases: Record<string, unknown>[] };
    for (const c of data.cases) if (typeof c.call === 'string') cases.push({ file: `${area}/${file}`, c: c as unknown as CallCase });
  }
}

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('./pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

describe('identity call cases through the actual wasm bridge', () => {
  it('finds the lineage and remap preview cases', () => {
    expect(cases.filter(({ c }) => c.call.startsWith('lineage_')).length).toBeGreaterThan(0);
    expect(cases.filter(({ c }) => c.call === 'remap_preview').length).toBeGreaterThan(0);
  });

  for (const { file, c } of cases) {
    const input = c.input;
    const run = (): unknown => {
      switch (c.call) {
        case 'lineage_resolve':
          return core.lineageResolve(input.rows, input.id as string, (input.written_at as number) ?? 0,
            input.at as number, input.reading as LineageReading);
        case 'lineage_resolve_many':
          return core.lineageResolveMany(input.rows, input.items as { id: string; written_at?: number }[],
            input.at as number, input.reading as LineageReading);
        case 'remap_preview':
          return core.remapPreview(input);
        default:
          throw new Error(`Unsupported identity call: ${c.call}`);
      }
    };
    it(`${file}: ${c.name}`, () => {
      expect(run()).toEqual(c.expect);
    });
  }
});

// The wrappers let core's error throw, as every other wrapper in index.ts does: a malformed call is
// a bug in the caller, never an empty answer.
describe('identity calls with malformed input throw', () => {
  const rows = { remaps: [], entries: [], members: [] };
  it('lineageResolve: rows that are not a lineage', () => {
    expect(() => core.lineageResolve('not rows', 'a', 0, 0, 'current')).toThrow();
  });
  it('lineageResolve: an unknown reading', () => {
    expect(() => core.lineageResolve(rows, 'a', 0, 0, 'sideways' as LineageReading)).toThrow();
  });
  it('lineageResolveMany: items that are not a list', () => {
    expect(() => core.lineageResolveMany(rows, { id: 'a' } as unknown as { id: string }[], 0, 'record')).toThrow();
  });
  it('remapPreview: input without a config or a remap', () => {
    expect(() => core.remapPreview({ at: 0 })).toThrow();
  });
});
