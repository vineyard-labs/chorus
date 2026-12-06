// The web host on the core's record-aware contract (D-488 phase 2C, relay design §3): what the core
// writes (a record row's `json`, the metadata text, every frame) is stored and sent as the string it
// is, never read into JavaScript values and written again; the journal and the other tabs get only
// this device's own unsent writes (`local_ids`); a frame the core refuses closes the socket, and the
// next one resumes from the last saved cursor. The real core, the real persist.ts and client over the
// fake IndexedDB of browser.test.kit.ts.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, CHANNEL, FakeBus, FakeSocket, metaJson, metaOf, opOf, seededBrowser, settle, SPACE, tab, welcome, type FakeIdb, type Op } from './browser.test.kit';

beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  browser();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

/** The checked-in receipt fixture (fixtures/server_auth/bytes/v1.json): its first record, with its
 * receipt, as the server sends it. Integers past 2^53 and 2^64, -0.0, 1.0, 5e-324, a duplicate key. */
const fixture = (JSON.parse(readFileSync(fileURLToPath(new URL('../../../../fixtures/server_auth/bytes/v1.json', import.meta.url)), 'utf8')) as { op_json: string; server_auth: { signature: string } }[])[0];
const SIGNED = '0193a123-4567-7000-8000-000000000002';
const FSCOPE = 'space:0193a123-4567-7000-8000-000000000003';
const signedRecord = `${fixture.op_json.slice(0, -1)},"server_auth":${JSON.stringify(fixture.server_auth)}}`;
const PLAIN = '0193a123-4567-7000-8000-0000000000f1';
const plainRecord = `{"id":"${PLAIN}","kind":"future.client_record","scope":"${FSCOPE}","v":9,"hlc":"0000000003e8-0000-00000001","device_at":1000,"seq":11,"payload":{"wide":9007199254740993,"zero":-0.0,"one":1.0}}`;
/** A page with both, as raw socket text (never built from JavaScript values). */
const page = `{"t":"ops","scope":"${FSCOPE}","ops":[${plainRecord},${signedRecord}],"to":16}`;

/** The seeded browser, also subscribed to the fixture's space. */
async function browserWithFixtureSpace(): Promise<{ idb: FakeIdb; m: Op[] }> {
  const { idb, m } = await seededBrowser();
  const meta = metaOf<{ cursors: Record<string, number>; scopes: string[] }>(idb);
  idb.seed('kv', { ...meta, cursors: { ...meta.cursors, [FSCOPE]: 0 }, scopes: [SPACE, FSCOPE] }, 'meta');
  return { idb, m };
}

/** The real core's module, as the tabs made since the last module reset use it. */
const core = () => import('../core/pkg/chorus_wasm.js');

const send = (n: number) => ({ kind: 'message.send', scope: SPACE, entity: `0190a000-0000-7000-8000-0000000000f${n}`, payload: { channel_id: CHANNEL, text: `t${n}`, authors: [] } });

/** An op another device of the account wrote, confirmed by the server (seq `seq`). */
async function remoteOp(n: number, seq: number): Promise<Op> {
  const { WebReplica } = await core();
  const r = WebReplica.begin('d2', 11, '', '');
  const s = send(n);
  const out = JSON.parse(r.create(JSON.stringify({ kind: s.kind, scope: s.scope, entity_id: s.entity, payload: s.payload, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(n))) as { op: Op };
  r.free();
  return { ...out.op, seq, account_id: 'a1', device_id: 'd2', received_at: Date.now(), occurred_at: Date.now() };
}

class FakeStorage {
  [key: string]: unknown;
  getItem(k: string) { return Object.hasOwn(this, k) ? String(this[k]) : null; }
  setItem(k: string, v: string) { this[k] = String(v); }
  removeItem(k: string) { delete this[k]; }
}

/** localStorage, and the page's listeners (`pagehide`), kept for the test to use. */
function pageGlobals(): { local: FakeStorage; fire(type: string, event?: unknown): void } {
  const local = new FakeStorage();
  const listeners: Record<string, ((e?: unknown) => void)[]> = {};
  vi.stubGlobal('localStorage', local);
  vi.stubGlobal('addEventListener', (type: string, f: (e?: unknown) => void) => { (listeners[type] ??= []).push(f); });
  return { local, fire: (type, event) => { for (const f of listeners[type] ?? []) f(event); } };
}

/** `local` holds at most `quota()` characters (keys and values): a write past it throws as a full
 * localStorage does. */
function bounded(local: FakeStorage, quota: () => number): () => number {
  const used = () => Object.keys(local).reduce((n, k) => n + k.length + String(local[k]).length, 0);
  const set = local.setItem.bind(local);
  vi.spyOn(local, 'setItem').mockImplementation((k: string, v: string) => {
    const was = Object.hasOwn(local, k) ? k.length + String(local[k]).length : 0;
    if (used() - was + k.length + String(v).length > quota()) throw Object.assign(new Error('the quota has been exceeded'), { name: 'QuotaExceededError' });
    set(k, v);
  });
  return used;
}

/** The page-close prompt a `beforeunload` listener asks for (`preventDefault`). */
function unloadEvent(): { asked: boolean; preventDefault(): void; returnValue: unknown } {
  const e = { asked: false, returnValue: undefined as unknown, preventDefault() { e.asked = true; } };
  return e;
}

/** An unsent write of this device (clock node 10), as an older Chorus journalled it. */
async function ownOp(n: number, text = `t${n}`): Promise<Op> {
  const { WebReplica } = await core();
  const r = WebReplica.begin('d1', 10, '', '');
  const s = send(n);
  const o = (JSON.parse(r.create(JSON.stringify({ kind: s.kind, scope: s.scope, entity_id: s.entity, payload: { ...s.payload, text }, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(n))) as { op: Op }).op;
  r.free();
  return o;
}

describe('record rows are stored and handed back as the core wrote them', () => {
  it('a_receipt_survives_save_and_reopen_byte_for_byte', async () => {
    const { idb } = await browserWithFixtureSpace();
    const a = await tab('A', idb);
    const { WebReplica } = await core();
    const packets = vi.spyOn(WebReplica.prototype, 'takeRecordChanges');
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    s.frame(welcome('e1', false, [SPACE, FSCOPE]));
    await settle();
    const before = { rows: idb.keys('ops').map((k) => idb.read('ops', k)), meta: metaJson(idb), hlc: idb.read('kv', 'hlc') as string };
    s.onmessage?.({ data: page });
    await settle(20);
    // stored as the record row the core wrote: three keys, `json` the very string of its packet
    const row = idb.read('ops', SIGNED) as { id: string; record_format: number; json: string };
    expect(Object.keys(row).sort()).toEqual(['id', 'json', 'record_format']);
    expect(row.record_format).toBe(1);
    const written = packets.mock.results.flatMap((r) => (JSON.parse(r.value as string) as { ops: { id: string; json: string }[] }).ops);
    expect(written.find((r) => r.id === SIGNED)!.json).toBe(row.json);
    for (const lexeme of ['9007199254740993', '18446744073709551615', '-9223372036854775808', '-0.0', '1.0', '5e-324', fixture.server_auth.signature]) {
      expect(row.json).toContain(lexeme);
    }
    const plain = (idb.read('ops', PLAIN) as { json: string }).json;
    expect(plain).toContain('"wide":9007199254740993');
    expect(plain).toContain('"zero":-0.0');
    expect(plain).toContain('"one":1.0');
    // the metadata is the core's text too, its cursor at the page's end
    expect(typeof idb.read('kv', 'meta')).toBe('string');
    expect(metaOf<{ cursors: Record<string, number> }>(idb).cursors[FSCOPE]).toBe(16);

    // reopened from the disk, the records are what a replica that took the page straight from the
    // wire holds: an epoch change rewrites both (demotion), and the rewritten rows are the same bytes
    const clock = JSON.stringify({ wall: Date.now(), mono: null, boot_id: null });
    const reconcile = JSON.stringify(welcome('e2', true, [SPACE, FSCOPE]));
    const demoted = (r: InstanceType<typeof WebReplica>) => {
      r.connect(clock, 's1');
      r.onFrameRecords(reconcile, Date.now());
      return (JSON.parse(r.takeRecordChanges()) as { ops: { id: string; json: string }[] }).ops;
    };
    const reopened = WebReplica.restoreRecords('d1', 10, metaJson(idb), JSON.stringify(idb.keys('ops').map((k) => idb.read('ops', k))), idb.read('kv', 'hlc') as string);
    const twin = WebReplica.restoreRecords('d1', 10, before.meta, JSON.stringify(before.rows), before.hlc);
    twin.connect(clock, 's1');
    twin.onFrameRecords(JSON.stringify(welcome('e1', false, [SPACE, FSCOPE])), Date.now());
    twin.onFrameRecords(page, Date.now());
    twin.takeRecordChanges();
    const [fromDisk, fromWire] = [demoted(reopened), demoted(twin)];
    for (const id of [SIGNED, PLAIN]) {
      const disk = fromDisk.find((r) => r.id === id);
      expect(disk, id).toBeDefined();
      expect(disk!.json).toBe(fromWire.find((r) => r.id === id)!.json);
    }
    expect(fromDisk.find((r) => r.id === SIGNED)!.json).toContain(fixture.server_auth.signature);
    reopened.free();
    twin.free();
  });

  it('an_older_row_and_a_record_row_open_side_by_side_and_a_damaged_older_row_is_kept_not_read', async () => {
    const { idb, m } = await seededBrowser();
    // an older Chorus never saved a receipt: an old object claiming one is damaged
    const damaged = { ...(await remoteOp(7, 3)), server_auth: { v: 1, suite: 'ml-dsa-65', purpose: 'authored', key_id: 'x', signature: 'AA' } };
    idb.seed('ops', damaged);
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const shown = Object.keys(a.projection()?.rows.message ?? {});
    for (const o of m) expect(shown).toContain(o.entity_id);
    expect(shown).not.toContain(damaged.entity_id);
    expect(idb.read('ops', damaged.id)).toEqual(damaged); // kept as it is
    expect(vi.mocked(console.warn).mock.calls.some((c) => String(c[0]).includes('claim a receipt'))).toBe(true);
  });

  it('a_row_in_a_wrapper_this_code_does_not_know_stops_the_open_instead_of_syncing_without_it', async () => {
    // r16 medium: it was skipped as if it were the damaged older row above, and sync went on without it
    const { idb, m } = await seededBrowser();
    const unknown = { id: '0190a000-0000-7000-8000-0000000000c9', record_format: 2, json: '{"id":"0190a000-0000-7000-8000-0000000000c9"}' };
    idb.seed('ops', unknown);
    const a = await tab('A', idb);
    await a.start();
    await settle(20);
    expect(FakeSocket.all.length).toBe(0); // nothing syncs without it
    expect(vi.mocked(console.error).mock.calls.some((c) => String(c[0]).includes('opening the replica failed'))).toBe(true);
    expect(idb.read('ops', unknown.id)).toEqual(unknown); // kept as it is
    for (const o of m) expect(idb.read('ops', o.id)).toBeDefined();
  });
});

describe('frames go on the wire as the core wrote them', () => {
  it('sends_the_hello_and_pushes_unchanged', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    const { WebReplica } = await core();
    const hellos = vi.spyOn(WebReplica.prototype, 'connect');
    const creates = vi.spyOn(WebReplica.prototype, 'createRecords');
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    expect(s.raw[0]).toBe(hellos.mock.results[0].value);
    s.frame(welcome('e1', false));
    await settle();
    const n = send(1);
    a.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    const frames = creates.mock.results.flatMap((r) => (JSON.parse(r.value as string) as { frames: string[] }).frames);
    expect(frames.length).toBeGreaterThan(0);
    for (const f of frames) expect(s.raw).toContain(f);
  });
});

describe('the journal and the other tabs get only this device\'s own unsent writes', () => {
  it('journals_only_local_ids_when_the_page_goes_with_saves_failing', async () => {
    const { local, fire } = pageGlobals();
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    s.frame(welcome('e1', false));
    await settle();
    // the disk fills up: nothing more is saved
    idb.fail((r) => r.tab === 'A' && r.kind === 'put');
    // a write of another device arrives, and this tab writes one itself
    const theirs = await remoteOp(5, 4);
    s.frame({ t: 'ops', scope: SPACE, ops: [theirs], to: 4 });
    const n = send(6);
    const mine = a.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    expect(idb.read('ops', theirs.id)).toBeUndefined();
    fire('pagehide');
    // one key per row: `[store, device, id, at, batch]`, holding the record row
    const keys = Object.keys(local).filter((k) => k.startsWith('chorus-unsaved-record:'));
    const journal = keys.map((k) => ({ key: JSON.parse(k.slice('chorus-unsaved-record:'.length)) as unknown[], row: JSON.parse(local.getItem(k)!) as { id: string; record_format: number; json: string } }));
    expect(journal.map((e) => e.key[1])).toEqual(['d1']);
    expect(journal.map((e) => e.row.id)).toEqual([mine]);
    expect(journal[0].row.record_format).toBe(1);
    expect(JSON.stringify(journal)).not.toContain(theirs.id);
  });

  it('a_tab_that_does_not_sync_saves_and_hands_over_only_its_own_writes', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    s.frame(welcome('e1', false));
    await settle();
    const b = await tab('B', idb);
    await b.start();
    await settle();
    const posted: unknown[] = [];
    const post = FakeBus.prototype.postMessage;
    vi.spyOn(FakeBus.prototype, 'postMessage').mockImplementation(function (this: FakeBus, d: unknown) { posted.push(d); post.call(this, d); });
    const commits = idb.commits.length;
    const n = send(8);
    const mine = b.create(n.kind, n.scope, n.entity, n.payload);
    await settle(40);
    // B wrote its own row only, as a record row, and handed the syncing tab only that
    const fromB = idb.commits.slice(commits).filter((c) => c.tab === 'B');
    expect(fromB.flatMap((c) => c.puts.map((p) => `${p.store}:${p.key}`))).toEqual([`ops:${mine}`]);
    const handed = posted.filter((p) => (p as { t: string }).t === 'local') as { v: number; store: string; rows: { id: string; json: string }[] }[];
    expect(handed.length).toBe(1);
    expect(handed[0].v).toBe(2);
    expect(handed[0].rows.map((r) => r.id)).toEqual([mine]);
    expect(typeof handed[0].rows[0].json).toBe('string');
    expect(posted.some((p) => (p as { t: string }).t === 'ops')).toBe(false); // the older message is gone
    // the syncing tab sends it
    expect(s.pushed()).toContain(mine);
  });

  it('imports_an_older_journal_without_overwriting_and_keeps_what_it_cannot_read', async () => {
    const { local } = pageGlobals();
    const { idb, m } = await seededBrowser();
    // an older Chorus journalled every dirty op: an unsent write of this device, a stale copy of a
    // confirmed one (never written over the stored copy), and an entry claiming a receipt
    const { WebReplica } = await core();
    const r = WebReplica.begin('d1', 10, '', '');
    const n = send(9);
    const unsent = (JSON.parse(r.create(JSON.stringify({ kind: n.kind, scope: n.scope, entity_id: n.entity, payload: n.payload, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(9))) as { op: Op }).op;
    r.free();
    const stale = { ...m[0], seq: null, payload: { ...(m[0].payload as object), text: 'stale' } };
    const claims = { id: 'claims-a-receipt', server_auth: { v: 1 } };
    local.setItem('chorus-unsaved-ops', JSON.stringify([unsent, stale, claims]));
    const storedM1 = idb.read('ops', m[0].id);
    const a = await tab('A', idb);
    await a.start();
    await settle();
    expect(opOf(idb, unsent.id)?.id).toBe(unsent.id);
    expect(idb.read('ops', m[0].id)).toEqual(storedM1);
    expect(idb.read('ops', 'claims-a-receipt')).toBeUndefined();
    // the older journal is never written (an older tab may be writing it, r17 H2): the import is
    // recorded beside the rows instead
    expect(JSON.parse(local.getItem('chorus-unsaved-ops')!)).toEqual([unsent, stale, claims]);
    expect(idb.read('kv', 'legacy-journal-imported')).toEqual([unsent.id]);
    FakeSocket.all[0].frame(welcome('e1', false));
    await settle(20);
    expect(FakeSocket.all[0].pushed()).toContain(unsent.id);
  });

  it('never_loses_an_older_tabs_edit_journalled_during_the_import_and_never_brings_back_an_imported_row', async () => {
    // r17 H2: an older tab, still open through the upgrade, appended its only copy of an offline
    // edit to the older journal after this tab's last read of it; this tab then rewrote or removed
    // the whole key from what it had read, and the edit was gone
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const { WebReplica } = await core();
    const own = (n: number): Op => {
      const r = WebReplica.begin('d1', 10, '', ''); // this device's clock node
      const s = send(n);
      const o = (JSON.parse(r.create(JSON.stringify({ kind: s.kind, scope: s.scope, entity_id: s.entity, payload: s.payload, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(n))) as { op: Op }).op;
      r.free();
      return o;
    };
    const [u1, u2, u3] = [own(1), own(2), own(3)];
    local.setItem('chorus-unsaved-ops', JSON.stringify([u1]));
    // the older tab writes right after each read of the older journal, and right before any write
    // of it by this tab (the window between a final check and the write)
    const older = (ops: Op[]) => { local['chorus-unsaved-ops'] = JSON.stringify(ops); };
    const get = local.getItem.bind(local);
    let readOnce = false;
    vi.spyOn(local, 'getItem').mockImplementation((k: string) => {
      const v = get(k);
      if (k === 'chorus-unsaved-ops' && !readOnce) { readOnce = true; older([u1, u2]); }
      return v;
    });
    const set = local.setItem.bind(local);
    const remove = local.removeItem.bind(local);
    const touched: string[] = [];
    vi.spyOn(local, 'setItem').mockImplementation((k: string, v: string) => {
      if (k === 'chorus-unsaved-ops') { touched.push(k); older([u1, u2, u3]); }
      set(k, v);
    });
    vi.spyOn(local, 'removeItem').mockImplementation((k: string) => {
      if (k === 'chorus-unsaved-ops') { touched.push(k); older([u1, u2, u3]); }
      remove(k);
    });
    const a = await tab('A', idb);
    await a.start();
    await settle();
    expect(opOf(idb, u1.id)?.id).toBe(u1.id);
    expect(touched).toEqual([]); // the older journal is never written
    expect(JSON.parse(get('chorus-unsaved-ops')!)).toEqual([u1, u2]); // u2 is still there
    // u1 leaves the disk (sent and gone, a cancel, a lost scope); the next start imports u2 and
    // does not bring u1 back, though the older journal still lists it
    (idb as unknown as { stores: Map<string, { data: Map<string, unknown> }> }).stores.get('ops')!.data.delete(u1.id);
    const b = await tab('B', idb);
    await b.start();
    await settle();
    expect(opOf(idb, u2.id)?.id).toBe(u2.id);
    expect(idb.read('ops', u1.id)).toBeUndefined();
    expect((idb.read('kv', 'legacy-journal-imported') as string[]).slice().sort()).toEqual([u1.id, u2.id].sort());
  });

  it('never_imports_server_history_from_an_older_journal_whose_id_a_repair_forgot', async () => {
    // r16 finding 1: an older tab journalled every dirty row, another account's message (M3) among
    // them; a permission repair then forgot M3 while the space stayed in the saved scopes
    const { local } = pageGlobals();
    const { idb, m } = await seededBrowser();
    (idb as unknown as { stores: Map<string, { data: Map<string, unknown> }> }).stores.get('ops')!.data.delete(m[2].id);
    const confirmed = m[2]; // stamped, with its seq: readable at once if it were stored
    const demoted = { ...m[1], id: '0190a000-0000-7000-8000-0000000000d1', entity_id: '0190a000-0000-7000-8000-0000000000d2', seq: null }; // stamped, no seq
    const { WebReplica } = await core();
    const r = WebReplica.begin('d9', 99, '', ''); // an unsent write of another device (node 99)
    const n = send(7);
    const foreign = (JSON.parse(r.create(JSON.stringify({ kind: n.kind, scope: n.scope, entity_id: n.entity, payload: n.payload, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(7))) as { op: Op }).op;
    r.free();
    const legacy = [confirmed, demoted, foreign];
    local.setItem('chorus-unsaved-ops', JSON.stringify(legacy));
    const a = await tab('A', idb);
    await a.start();
    await settle();
    for (const o of legacy) expect(idb.read('ops', o.id)).toBeUndefined();
    const shown = Object.keys(a.projection()?.rows.message ?? {});
    expect(shown).not.toContain(confirmed.entity_id);
    expect(shown).not.toContain(demoted.entity_id);
    // kept where they were, for the server to deliver again
    expect(JSON.parse(local.getItem('chorus-unsaved-ops')!)).toEqual(legacy);
    FakeSocket.all[0].frame(welcome('e1', false));
    await settle(20);
    for (const o of legacy) expect(FakeSocket.all[0].pushed()).not.toContain(o.id);
  });

  it('an_edit_the_page_close_journal_cannot_hold_stays_visibly_unsaved_and_the_older_journal_is_never_touched', async () => {
    // r18 high: the older journal, imported and kept (r17 H2), filled localStorage; the next edit's
    // journal entry did not fit when the page went, its save never landed, and it was gone
    const { local, fire } = pageGlobals();
    let quota = Infinity;
    const used = bounded(local, () => quota);
    const { idb } = await seededBrowser();
    const u1 = await ownOp(1, 'x'.repeat(20_000));
    const older = JSON.stringify([u1]);
    local.setItem('chorus-unsaved-ops', older);
    const a = await tab('A', idb) as unknown as { start(): Promise<void>; create(k: string, s: string, e: string | null, p: unknown): string; atRisk: boolean; subscribe(f: () => void): () => void };
    await a.start();
    await settle();
    expect(opOf(idb, u1.id)?.id).toBe(u1.id); // imported, and the older journal kept
    // localStorage is nearly full: the next entry fits only where the older journal is
    quota = used() + 300;
    const release = idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops'); // the save never lands
    let told = 0;
    a.subscribe(() => { told++; });
    const n = send(2);
    const mine = a.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    expect(idb.read('ops', mine)).toBeUndefined();
    expect(Object.keys(local).filter((k) => k.startsWith('chorus-unsaved-record:'))).toEqual([]);
    // neither store holds it: the app says so, and closing the page asks first
    expect(a.atRisk).toBe(true);
    expect(told).toBeGreaterThan(0);
    const leaving = unloadEvent();
    fire('beforeunload', leaving);
    expect(leaving.asked).toBe(true);
    fire('pagehide');
    expect(local.getItem('chorus-unsaved-ops')).toBe(older); // never written, never removed
    // the save lands: nothing is at risk any more
    release();
    await settle(20);
    expect(opOf(idb, mine)?.id).toBe(mine);
    const row = idb.read('ops', mine) as { id: string; json: string };
    expect(JSON.stringify(row).length).toBeGreaterThan(300); // it would have fit without the older journal
    expect(a.atRisk).toBe(false);
    const later = unloadEvent();
    fire('beforeunload', later);
    expect(later.asked).toBe(false);
  });

  it('journals_an_edit_when_it_is_made_and_forgets_the_entry_once_it_is_saved', async () => {
    // r18: the journal is written ahead (so a page that can't hold it is known before it goes), and
    // the entry goes once IndexedDB holds the row
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const a = await tab('A', idb) as unknown as { start(): Promise<void>; create(k: string, s: string, e: string | null, p: unknown): string; atRisk: boolean };
    await a.start();
    await settle();
    const release = idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops');
    const n = send(3);
    const mine = a.create(n.kind, n.scope, n.entity, n.payload);
    const entries = () => Object.keys(local).filter((k) => k.startsWith('chorus-unsaved-record:'));
    expect(entries().map((k) => JSON.parse(local.getItem(k)!).id)).toEqual([mine]);
    expect(a.atRisk).toBe(false);
    release();
    await settle(20);
    expect(opOf(idb, mine)?.id).toBe(mine);
    expect(entries()).toEqual([]);
  });

  it('a_pluralkit_id_in_both_journal_shapes_with_two_bodies_imports_neither_and_keeps_both', async () => {
    // r18 medium: two imports of one PluralKit member derive one op id (import.rs) with their own
    // clocks; with no stored row, the older journal's body was put over the current journal's, and
    // the current entry was removed
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const { WebReplica } = await core();
    const pk = JSON.stringify({ id: 'sysab', name: 'Sys', members: [{ id: 'mbrab', name: 'Ada' }] });
    const imported = (now: number) => {
      const r = WebReplica.begin('d1', 10, '', '');
      r.importPluralkitRecords(pk, 'account:0190a000-0000-7000-8000-0000000000aa', JSON.stringify({ now, tz_offset_min: 0 }));
      const rows = (JSON.parse(r.takeRecordChanges()) as { ops: { id: string; record_format: 1; json: string }[] }).ops;
      r.free();
      return rows.find((x) => (JSON.parse(x.json) as { kind: string }).kind === 'member.create')!;
    };
    const current = imported(Date.now());
    const before = JSON.parse(imported(Date.now() - 60_000).json) as Op; // an older Chorus's import of it
    expect(before.id).toBe(current.id);
    expect(JSON.stringify(before)).not.toBe(current.json);
    const key = `chorus-unsaved-record:${JSON.stringify(['', 'd1', current.id, Date.now(), 'b1'])}`;
    local.setItem(key, JSON.stringify(current));
    local.setItem('chorus-unsaved-ops', JSON.stringify([before]));
    expect(idb.read('ops', current.id)).toBeUndefined();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    // neither is imported; both stay where they are; the start says so
    expect(idb.read('ops', current.id)).toBeUndefined();
    expect(local.getItem(key)).toBe(JSON.stringify(current));
    expect(JSON.parse(local.getItem('chorus-unsaved-ops')!)).toEqual([before]);
    expect((idb.read('kv', 'legacy-journal-imported') as string[] | undefined) ?? []).not.toContain(current.id);
    expect(vi.mocked(console.warn).mock.calls.some((c) => String(c[0]).includes('two different copies'))).toBe(true);
  });
});

describe('a frame the core refuses', () => {
  it('closes_the_socket_and_the_next_one_resumes_from_the_saved_cursor', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    s.frame(welcome('e1', false));
    await settle();
    // a page lands and is saved (cursor 4), then one the core refuses (a row without an id)
    const ok = await remoteOp(1, 4);
    s.frame({ t: 'ops', scope: SPACE, ops: [ok], to: 4 });
    await settle(20);
    expect(metaOf<{ cursors: Record<string, number> }>(idb).cursors[SPACE]).toBe(4);
    const bad = await remoteOp(2, 5);
    s.frame({ t: 'ops', scope: SPACE, ops: [{ ...bad, id: undefined }], to: 5 });
    await settle();
    expect(s.readyState).toBe(3);
    expect(a.status).toBe('offline');
    // what the server sent after it on that socket is never applied
    const later = await remoteOp(3, 6);
    s.frame({ t: 'ops', scope: SPACE, ops: [later], to: 6 });
    await settle();
    expect(idb.read('ops', later.id)).toBeUndefined();
    // connecting again after the backoff: the hello says the cursor that was saved
    await vi.advanceTimersByTimeAsync(5_000);
    await settle(20);
    expect(FakeSocket.all.length).toBe(2);
    const hello = FakeSocket.all[1].sent[0] as { t: string; cursors: Record<string, number> };
    expect(hello.t).toBe('hello');
    expect(hello.cursors[SPACE]).toBe(4);
    // a welcome then doesn't reset the backoff until a page is accepted again
    FakeSocket.all[1].frame(welcome('e1', false));
    await settle();
    expect(a.status).toBe('live');
  });

  it('routes_by_the_kind_the_core_reads_so_an_ops_page_read_as_typing_never_lets_a_caught_pass_it', async () => {
    // r16 finding 3: JSON.parse keeps the last of two `t` keys, so this page was typing to the tab,
    // never reached the core, and the caught after it moved the saved cursor past its row
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    s.frame(welcome('e1', false));
    await settle();
    const row = await remoteOp(1, 4);
    const body = JSON.stringify({ scope: SPACE, ops: [row], to: 4, from: 'a1', member: null });
    s.onmessage?.({ data: `{"t":"ops",${body.slice(1, -1)},"t":"typing"}` });
    await settle(20);
    expect(s.readyState).toBe(3);
    expect(a.status).toBe('offline');
    s.frame({ t: 'caught', scope: SPACE, to: 4, digest: { count: 0, xor: '00000000000000000000000000000000' } });
    await settle(20);
    expect(idb.read('ops', row.id)).toBeUndefined();
    expect(metaOf<{ cursors: Record<string, number> }>(idb).cursors[SPACE]).toBe(3);
    // a pong read two ways is refused too, before anything else
    await vi.advanceTimersByTimeAsync(5_000);
    await settle(20);
    const s2 = FakeSocket.all[1];
    s2.frame(welcome('e1', false));
    await settle();
    s2.onmessage?.({ data: '{"t":"pong","t":"ops","scope":"x","ops":[],"to":9}' });
    await settle();
    expect(s2.readyState).toBe(3);
  });
});

describe('reading the journals back, and what is at risk (r19)', () => {
  type R19 = {
    start(restoring?: (attempt: number) => Promise<void>): Promise<void>;
    create(k: string, s: string, e: string | null, p: unknown): string;
    projection(): unknown;
    atRisk: boolean;
    subscribe(f: () => void): () => void;
    loadRecovery: () => Promise<unknown>;
  };
  const journalKey = (id: string) => `chorus-unsaved-record:${JSON.stringify(['', 'd1', id, Date.now(), 'b1'])}`;
  /** A record row this device (clock node 10) wrote and never saved: what only a journal holds. */
  async function ownRow(n: number): Promise<{ id: string; record_format: 1; json: string }> {
    const { WebReplica } = await core();
    const r = WebReplica.begin('d1', 10, '', '');
    const s = send(n);
    r.createRecords(JSON.stringify({ kind: s.kind, scope: s.scope, entity_id: s.entity, payload: s.payload, member_id: null, user_time: null }), JSON.stringify({ now: Date.now(), tz_offset_min: 0 }), new Uint8Array(10).fill(n));
    const rows = (JSON.parse(r.takeRecordChanges()) as { ops: { id: string; record_format: 1; json: string }[] }).ops;
    r.free();
    return rows[0];
  }
  const fetchFailed = () => Promise.reject(new TypeError('Failed to fetch dynamically imported module'));

  it('a_journal_whose_reading_back_cannot_be_fetched_keeps_the_app_closed_until_a_retry_reads_it', async () => {
    // r18 re-check, new 1: the failed fetch was logged and the replica opened without the row
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const row = await ownRow(4);
    const key = journalKey(row.id);
    local.setItem(key, JSON.stringify(row));
    const a = await tab('A', idb) as unknown as R19;
    const real = a.loadRecovery;
    let fail = true;
    a.loadRecovery = () => (fail ? fetchFailed() : real());
    const asked: number[] = [];
    let retry: () => void = () => {};
    let opened = false;
    const started = a.start((n) => { asked.push(n); return new Promise<void>((r) => { retry = r; }); });
    void started.then(() => { opened = true; });
    await settle(20);
    // nothing opens: no replica, no edit, no socket; the journal and the database as they were
    expect(asked).toEqual([1]);
    expect(opened).toBe(false);
    expect(a.projection()).toBeNull();
    const n = send(5);
    expect(() => a.create(n.kind, n.scope, n.entity, n.payload)).toThrow('not set up');
    expect(FakeSocket.all).toHaveLength(0);
    expect(local.getItem(key)).toBe(JSON.stringify(row));
    expect(idb.read('ops', row.id)).toBeUndefined();
    // Retry, and it fails again: asked again, still closed
    retry();
    await settle(20);
    expect(asked).toEqual([1, 2]);
    expect(opened).toBe(false);
    expect(local.getItem(key)).toBe(JSON.stringify(row));
    // Retry once the file loads: the row is in IndexedDB as the journal held it, then the app opens
    fail = false;
    retry();
    await started;
    await settle(20);
    expect(opened).toBe(true);
    expect(idb.read('ops', row.id)).toEqual(row);
    expect(local.getItem(key)).toBeNull();
    expect(FakeSocket.all).toHaveLength(1);
  });

  it('a_start_with_no_retry_fails_and_removes_nothing', async () => {
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const row = await ownRow(6);
    const key = journalKey(row.id);
    local.setItem(key, JSON.stringify(row));
    const a = await tab('A', idb) as unknown as R19;
    a.loadRecovery = fetchFailed;
    await expect(a.start()).rejects.toThrow('Failed to fetch');
    expect(a.projection()).toBeNull();
    expect(local.getItem(key)).toBe(JSON.stringify(row));
    expect(FakeSocket.all).toHaveLength(0);
  });

  it('a_pluralkit_member_imported_again_before_the_journal_was_read_back_keeps_the_first_import_in_the_journal', async () => {
    // r18 re-check, new 1: the journal held the only copy of the first import; the second import
    // committed the same id with other fields; the next start removed the journal key because the
    // id was stored, without comparing the bodies
    const { local } = pageGlobals();
    const { idb } = await seededBrowser();
    const { WebReplica } = await core();
    const imported = (now: number, name: string) => {
      const r = WebReplica.begin('d1', 10, '', '');
      r.importPluralkitRecords(JSON.stringify({ id: 'sysab', name: 'Sys', members: [{ id: 'mbrab', name }] }), 'account:0190a000-0000-7000-8000-0000000000aa', JSON.stringify({ now, tz_offset_min: 0 }));
      const rows = (JSON.parse(r.takeRecordChanges()) as { ops: { id: string; record_format: 1; json: string }[] }).ops;
      r.free();
      return rows.find((x) => (JSON.parse(x.json) as { kind: string }).kind === 'member.create')!;
    };
    const first = imported(Date.now() - 60_000, 'Ada');
    const again = imported(Date.now(), 'Ada Revised');
    expect(again.id).toBe(first.id);
    const key = journalKey(first.id);
    local.setItem(key, JSON.stringify(first));
    idb.seed('ops', again);
    const a = await tab('A', idb);
    await a.start();
    await settle();
    expect(idb.read('ops', first.id)).toEqual(again); // nothing put over it
    expect(local.getItem(key)).toBe(JSON.stringify(first)); // the first import is still there
    expect(vi.mocked(console.warn).mock.calls.some((c) => String(c[0]).includes('two different copies'))).toBe(true);
  });

  it('a_row_another_tab_committed_and_handed_over_is_not_at_risk_in_the_syncing_tab', async () => {
    // r18 re-check, new 2: the syncing tab adopted the row, the core named it in `local_ids`, the
    // full localStorage refused its journal copy, and the tab said to stay while its own save waited
    const { local } = pageGlobals();
    let quota = Infinity;
    const used = bounded(local, () => quota);
    const { idb } = await seededBrowser();
    const a = await tab('A', idb) as unknown as R19;
    await a.start();
    await settle();
    const b = await tab('B', idb) as unknown as R19;
    await b.start();
    await settle();
    quota = used(); // nothing more fits
    const release = idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops'); // A's save waits
    const n = send(7);
    const mine = b.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    expect(opOf(idb, mine)?.id).toBe(mine); // B committed it
    expect(b.atRisk).toBe(false);
    expect(a.atRisk).toBe(false);
    release();
    await settle(20);
    expect(a.atRisk).toBe(false);
  });

  it('a_page_close_retry_that_journals_the_last_row_at_risk_tells_the_app', async () => {
    // r18 re-check, new 4: the risk went without a word, so a page back from the bfcache kept the note
    const { local, fire } = pageGlobals();
    let quota = Infinity;
    const used = bounded(local, () => quota);
    const { idb } = await seededBrowser();
    const a = await tab('A', idb) as unknown as R19;
    await a.start();
    await settle();
    quota = used();
    idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops');
    const n = send(8);
    a.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    expect(a.atRisk).toBe(true);
    let told = 0;
    a.subscribe(() => { told++; });
    quota = Infinity; // room again
    fire('pagehide');
    expect(a.atRisk).toBe(false);
    expect(told).toBe(1);
  });

  it('an_erasure_another_tab_made_clears_what_was_at_risk_so_its_reload_is_not_asked_about', async () => {
    // r18 re-check, new 4: the tab told of the erasure reloaded with its risk ids kept, and its own
    // leave prompt asked the person to cancel that reload
    const { local, fire } = pageGlobals();
    let quota = Infinity;
    const used = bounded(local, () => quota);
    const reload = vi.fn();
    vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', reload });
    const { idb } = await seededBrowser();
    const a = await tab('A', idb) as unknown as R19;
    await a.start();
    await settle();
    quota = used();
    idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops');
    const n = send(9);
    a.create(n.kind, n.scope, n.entity, n.payload);
    await settle(20);
    expect(a.atRisk).toBe(true);
    new FakeBus().postMessage({ t: 'erased' }); // another tab erased this browser's copy
    await settle();
    expect(reload).toHaveBeenCalled();
    expect(a.atRisk).toBe(false);
    const leaving = unloadEvent();
    fire('beforeunload', leaving);
    expect(leaving.asked).toBe(false);
  });
  it('setup_shows_the_note_while_a_change_made_there_is_held_by_neither_store', async () => {
    // r18 re-check, open from r17: setup renders in its own branch of App.svelte, without the
    // shell's note; a change made there with localStorage full and the save held said nothing
    const { local } = pageGlobals();
    let quota = Infinity;
    const used = bounded(local, () => quota);
    vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', hash: '', pathname: '/', reload() {} });
    vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
    vi.stubGlobal('window', globalThis);
    const el = { dataset: {}, style: { setProperty() {}, removeProperty() {} }, setAttribute() {}, removeAttribute() {} };
    vi.stubGlobal('document', { hidden: false, addEventListener() {}, documentElement: el, querySelector: () => null });
    const { idb } = await seededBrowser();
    await tab('A', idb); // the modules a tab uses; the app's own client is the module's `sync`
    const { sync } = await import('./client');
    local.setItem('chorus.setup:a1', 'Sys'); // setup is owed
    await sync.start();
    await settle();
    const { render } = await import('svelte/server');
    const App = (await import('../../App.svelte')).default;
    const note = "A change made here isn't saved on this device yet.";
    const before = render(App).body;
    expect(before).toContain('aria-label="Setup"');
    expect(before).not.toContain(note);
    quota = used();
    idb.gate((r) => r.kind === 'put' && r.store === 'ops'); // the save is held
    // a change made while setup shows (the kit's account id isn't one a member scope takes: a message
    // stands in for the member Setup adds; the note is about any row)
    const n = send(0);
    sync.create(n.kind, n.scope, n.entity, n.payload);
    expect(sync.atRisk).toBe(true);
    await settle(20);
    const held = render(App).body;
    expect(held).toContain('aria-label="Setup"');
    expect(held).toContain(note);
    expect(held).toMatch(/role="status"[^>]*>\s*A change made here/);
  }, 30_000); // App.svelte imports every screen: slow to load beside the other test files
});
