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
    it(`${file}: ${c.name}`, (ctx) => {
      // The preview is behind the wasm `remap-preview` feature until D-108's budget allows it
      // (crates/chorus-wasm/Cargo.toml): a default build skips these cases, a feature build runs them.
      if (c.call === 'remap_preview' && !core.hasRemapPreview()) ctx.skip();
      expect(run()).toEqual(c.expect);
    });
  }
});
