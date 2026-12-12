// IDENTITY §11.2, the upgrade recovery: the state an older build saved after the server refused it
// `upgrade_required`, reopened by this build's core as persist.ts hands it over (the metadata text
// and the rows as stored). The cases are shared with Rust and Android (fixtures/upgrade_recovery/).
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './index';
import { WebReplica } from './pkg/chorus_wasm.js';

beforeAll(async () => {
  await loadCore(readFileSync(new URL('./pkg/chorus_wasm_bg.wasm', import.meta.url)));
});

interface Row { id: string; record_format: number; json: string }
interface Fixture {
  saved: { device_id: string; node: number; meta: string; rows: Row[]; hlc: string };
  cases: { name: string; caps: string[]; welcome: Record<string, unknown>; pushed: string[]; issues: string[] }[];
}
const fixture = JSON.parse(readFileSync(fileURLToPath(new URL('../../../../fixtures/upgrade_recovery/saved_by_60da0ba6.json', import.meta.url)), 'utf8')) as Fixture;
const NOW = 1_765_600_000_000;

type Op = Record<string, unknown> & { id: string; device_at: number };
const written = (o: Op) => Object.fromEntries(Object.entries(o).filter(([, v]) => v !== null));

describe('refusals an older build saved', () => {
  for (const c of fixture.cases) {
    it(c.name, () => {
      const { device_id, node, meta, rows, hlc } = fixture.saved;
      const replica = WebReplica.restoreRecords(device_id, node, meta, JSON.stringify(rows), hlc);
      replica.setCaps(JSON.stringify(c.caps));
      replica.connect(JSON.stringify({ wall: NOW }), 'tok');
      const frames = JSON.parse(replica.onFrameRecords(JSON.stringify(c.welcome), NOW)) as string[];
      const pushed: Op[] = [];
      let seq = 100;
      while (frames.length) {
        const f = JSON.parse(frames.shift()!) as { t: string; batch: string; ops: Op[] };
        if (f.t !== 'push') continue;
        pushed.push(...f.ops);
        const results = f.ops.map((o) => ({ id: o.id, seq: ++seq, occurred_at: o.device_at, received_at: NOW, error: null }));
        frames.push(...(JSON.parse(replica.onFrameRecords(JSON.stringify({ t: 'ack', batch: f.batch, results }), NOW)) as string[]));
      }
      expect(pushed.map((o) => o.id)).toEqual(c.pushed);
      for (const o of pushed) expect(written(o)).toEqual(written(JSON.parse(rows.find((r) => r.id === o.id)!.json) as Op));
      expect((JSON.parse(replica.syncIssues()) as { id: string }[]).map((i) => i.id)).toEqual(c.issues);
      replica.free();
    });
  }
});
