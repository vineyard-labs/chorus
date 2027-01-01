// A lost chat is kept and hidden, never deleted (D-453, SYNC §6.5): the cases shared with Rust and Android
// (fixtures/sync/access.json) over this host's own storage. The real core and the real persist.ts, every
// step saved and every `open` a new tab that reads what the last one stored, over the fake IndexedDB of
// browser.test.kit.ts.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, FakeIdb, fromDisk, metaJson, opOf, persistOf, wasmBytes } from './browser.test.kit';

type Json = Record<string, unknown>;
interface Step {
  open?: { again?: boolean; clock?: Json };
  closed?: boolean;
  frame?: Json;
  now?: number;
  create?: Json;
  device?: Json;
  random?: number[];
  out?: Json[];
  check?: { shown: string[]; stored: Record<string, number | null>; lost: Json };
}
interface Fixture { device_id: string; node: number; caps: string[]; cases: { name: string; steps: Step[] }[] }
const fixture = JSON.parse(readFileSync(fileURLToPath(new URL('../../../../fixtures/sync/access.json', import.meta.url)), 'utf8')) as Fixture;

beforeEach(() => { browser(); });
afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
});

/** One tab over `idb`: the core as a cold start builds it (client.ts), and the saves of the syncing tab. */
async function open(idb: FakeIdb, name: string) {
  const persist = await persistOf(name, idb);
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { WebReplica } = await import('../core/pkg/chorus_wasm.js');
  const head = await persist.loadHead();
  const r = WebReplica.begin(fixture.device_id, fixture.node, head.meta, head.hlc);
  r.addRecords(JSON.stringify(await persist.loadOps(undefined, 10_000)));
  while (!r.indexStep(1_000_000)) { /* all of it */ }
  r.adopt('');
  r.setCaps(JSON.stringify(fixture.caps));
  const grant = await persist.claimGeneration();
  const save = async () => { await persist.save(persist.readChanges(r.takeRecordChanges()), grant); };
  return { r, save, persist };
}

const texts = (projection: string) => {
  const p = JSON.parse(projection) as { rows: Record<string, Record<string, { fields: Json }>> };
  return Object.values(p.rows.message ?? {}).map((m) => m.fields.text).filter((t) => typeof t === 'string').sort();
};

/** Run the steps of a case; the browser they leave behind. */
async function run(steps: Step[]): Promise<FakeIdb> {
  const idb = new FakeIdb();
  let n = 0;
  let tab = await open(idb, 'tab0');
  for (const s of steps) {
    const at = `step ${steps.indexOf(s)}`;
    let out: string[] | null = null;
    // another tab takes over: the one before it is not asked for anything more
    if (s.open?.again) tab = await open(idb, `tab${++n}`);
    if (s.open?.clock) tab.r.connect(JSON.stringify(s.open.clock), 't');
    if (s.closed) tab.r.disconnect();
    if (s.frame) out = JSON.parse(tab.r.onFrameRecords(JSON.stringify(s.frame), s.now!)) as string[];
    if (s.create) {
      out = (JSON.parse(tab.r.createRecords(JSON.stringify(s.create), JSON.stringify(s.device), Uint8Array.from(s.random!))) as { frames: string[] }).frames;
    }
    if (out) expect(out.map((f) => JSON.parse(f) as Json), at).toEqual(s.out);
    await tab.save();
    if (!s.check) continue;
    expect(texts(tab.r.projection()), at).toEqual(s.check.shown);
    expect(Object.fromEntries(idb.keys('ops').map((id) => [id, opOf(idb, id)!.seq ?? null])), at).toEqual(s.check.stored);
    expect(JSON.parse(tab.r.lostChats()), at).toEqual(s.check.lost);
  }
  return idb;
}

describe('a lost chat (fixtures/sync/access.json)', () => {
  for (const c of fixture.cases) it(c.name, async () => { await run(c.steps); });

  it('is erased with the rest when the browser is wiped', async () => {
    const steps = fixture.cases[0].steps;
    const lost = steps.findIndex((s) => s.check?.shown.length === 1);
    const idb = await run(steps.slice(0, lost + 1));
    expect(idb.keys('ops').some((id) => (opOf(idb, id)!.seq ?? 0) < 0)).toBe(true);
    expect(metaJson(idb)).toContain('"access":{');
    await (await persistOf('last', idb)).wipe();
    expect(idb.keys('ops')).toEqual([]);
    expect(idb.keys('kv')).toEqual(['commit', 'lock_grant']);
    expect((await fromDisk(idb)).messages).toEqual([]);
  });
});
