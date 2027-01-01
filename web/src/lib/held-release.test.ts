// The two halves of stating `ident3` (IDENTITY §11.1, I2a2c step 10): against a server that doesn't acknowledge it
// (release A, and every one before) an app that states it writes and sends what it did before; against one that does,
// a real tab turns held review on before anything else and carries a change through waiting, Trash and deletion.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as ui from './held-ui';
import { remapPlanMode } from './remap';
import { capabilitySnapshot, STATED_CAPS, welcomeGrant } from './sync/caps';
import type { HeldView, SyncClient } from './sync/client';
import { browser, device, FakeSocket, metaOf, opOf, seededBrowser, settle, tab, wasmBytes, type Op } from './sync/browser.test.kit';

const id = (n: number) => `0190a000-0000-7000-8000-000000000${n.toString(16).padStart(3, '0')}`;
const [ACCT, KIT, MOSS, KB] = [id(0xacc), id(0x101), id(0x102), id(0x103)];
const scope = `account:${ACCT}`;
/** What release A's server acknowledges (`ENABLED_CAPS_FOR_RELEASE`), and what one with held review on does. */
const RELEASE_A = ['ident2', 'ident4', 'seal1'];
const HELD_ON = ['ident2', 'ident3', 'ident4', 'seal1'];
const NOW = 1_800_000_000_000;

const op = (n: number, kind: string, entity_id: string | null, payload: Record<string, unknown>) => ({ id: id(n), kind, scope, entity_id, payload });
const switchTo = (n: number, who: string) => op(n, 'front.change', ACCT, {
  action: 'switch', effective_at: NOW - 1000, entries: [{ subject_type: 'member', subject_id: who, layer_id: 'front' }],
});
const remap = (n: number, to: string, companions: string[] = []) => op(n, 'remap.create', id(n + 0x100), {
  effective_at: 1000, scope: 'partial', visibility: { mode: 'private' }, companion_ids: companions,
  entries: [{ id: id(n + 0x200), from: [KIT], to: [to], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }],
});
/** What the person did before the app was connected: one of everything that held review keeps back. */
const queue = () => [
  op(0x401, 'member.create', KB, { name: 'Kb' }), op(0x402, 'member.archive', KIT, {}), remap(0x403, KB, [id(0x401), id(0x402)]),
  switchTo(0x404, KB), op(0x405, 'remap.reverse', id(0x5ff), { reversed: true }),
];
const welcome = (enabled_caps: string[]) => ({
  t: 'welcome', server_time: NOW, epoch: 'e1', account_id: ACCT, offset_ms: 0, scopes: [scope], max_seq: {}, reconcile: false, core_min: '', enabled_caps,
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

/** A device stating `stated` writes the queue offline, then meets a server acknowledging `enabled`: all it sends, saves
 * and shows. */
async function meets(stated: readonly string[], enabled: string[]) {
  const { loadCore } = await import('./core/index');
  await loadCore(wasmBytes);
  const { WebReplica } = await import('./core/pkg/chorus_wasm.js');
  const r = WebReplica.begin('d1', 10, JSON.stringify({ epoch: 'e1', cursors: { [scope]: 0 }, scopes: [scope], account: ACCT }), '');
  while (!r.indexStep(10_000)) { /* finish */ }
  r.adopt('');
  r.setCaps(JSON.stringify(stated));
  for (const [i, o] of queue().entries()) r.createBatch(JSON.stringify([o]), JSON.stringify({ now: NOW + i, tz_offset_min: 0 }));
  const hello = JSON.parse(r.connect(JSON.stringify({ wall: NOW, mono: null, boot_id: null }), 's1')) as { caps: string[] };
  const frame = welcome(enabled);
  const sent = JSON.parse(r.onFrameRecords(JSON.stringify(frame), NOW + 100)) as string[];
  const view = JSON.parse(r.heldView()) as HeldView;
  const grant = capabilitySnapshot(welcomeGrant(frame, 'srv', ACCT), 'srv', ACCT, false, stated);
  const out = {
    sent, saved: r.takeRecordChanges(), projection: r.projection(), issues: r.syncIssues(), view, deferred: r.deferredCount(),
    plan: remapPlanMode(view.on, grant.mayWrite('ident3')),
  };
  r.free();
  return { caps: hello.caps, ...out };
}

it('cap_off_outbox_unchanged', async () => {
  const before = await meets(['ident2', 'ident4'], RELEASE_A);
  const { caps, ...now } = await meets(STATED_CAPS, RELEASE_A);
  expect([...caps].sort()).toEqual(['access1', 'ident1', 'ident2', 'ident3', 'ident4', 'ident4m']);
  expect({ ...now, caps: before.caps }).toEqual(before);
  const pushed = now.sent.map((f) => JSON.parse(f) as { t: string; ops: Op[] }).filter((f) => f.t === 'push');
  expect(pushed.flatMap((f) => f.ops.map((o) => o.id))).toEqual(queue().map((o) => o.id));
  expect(now.view.on || now.plan).toBe(false);
  // an older server names nothing at all
  expect((await meets(STATED_CAPS, [])).sent).toEqual(before.sent);
  // and the same queue is held back once the server says it, so the above compares something
  const on = await meets(STATED_CAPS, HELD_ON);
  expect(on.plan).toBe(true);
  expect(on.sent).not.toEqual(before.sent);
});

it('nothing but the hello and the grant reads what this build states', () => {
  const root = fileURLToPath(new URL('.', import.meta.url));
  const files = (readdirSync(root, { recursive: true }) as string[]).map((f) => f.replaceAll('\\', '/'))
    .filter((f) => /\.(ts|svelte)$/.test(f) && !f.startsWith('core/pkg/') && !/\.test(\.kit)?\.ts$/.test(f));
  const reading = (what: RegExp) => files.filter((f) => what.test(readFileSync(join(root, f), 'utf8'))).sort();
  expect(reading(/\b(STATED_CAPS|statedCaps)\b/)).toEqual(['sync/caps.ts', 'sync/client.ts']);
  expect(reading(/['"]ident3['"]/)).toEqual(['sync/caps.ts', 'ui/RemapSheet.svelte']);
});

describe('web_held_waiting_trash_erase_and_holds_on_barrier', () => {
  const words = {
    name: (m: string) => ({ [KIT]: 'Kit', [MOSS]: 'Moss', [KB]: 'Kb' })[m] ?? 'Someone', subject: () => 'Someone', layer: String, front: () => null,
    devices: new Map([['phone', 'Phone']]), me: 'd1', date: () => '3 Nov', time: String,
  };

  /** A tab with a switch to Moss written offline, connected and answered by `enabled`. */
  async function connected(enabled: string[]) {
    vi.useFakeTimers({ now: NOW });
    browser();
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    const { idb } = await seededBrowser();
    idb.seed('kv', { ...device, account_id: ACCT }, 'device');
    idb.seed('kv', { epoch: 'e1', cursors: { [scope]: 0 }, scopes: [scope], local_order: [], rejected: {}, restoring: [], account: ACCT }, 'meta');
    const c = (await tab('A', idb)) as unknown as SyncClient;
    await c.start();
    await settle(12);
    c.createBatch([switchTo(0x404, MOSS)]);
    await settle();
    const socket = FakeSocket.all.at(-1)!;
    const send = async (f: object) => { socket.frame(f); await settle(12); };
    await send(welcome(enabled));
    return { c, idb, socket, send };
  }
  type Push = { batch: string; ops: Op[] };
  const pushes = (s: FakeSocket) => s.sent.filter((f) => f.t === 'push') as unknown as Push[];

  it('states ident3 and, unacknowledged, sends the switch at once and turns nothing on', async () => {
    const { c, socket } = await connected(RELEASE_A);
    expect(socket.sent[0].caps).toEqual([...STATED_CAPS]);
    expect(pushes(socket).map((p) => p.ops.map((o) => o.id))).toEqual([[id(0x404)]]);
    expect(c.heldView()?.on).toBe(false);
    expect(c.mayWriteCapability('ident3')).toBe(false);
  });

  it('acknowledged: the turn-on alone, then the switch; then a change waits, goes to Trash and is deleted for good', async () => {
    const { c, idb, socket, send } = await connected(HELD_ON);
    expect(c.mayWriteCapability('ident3')).toBe(true);
    let seq = 0;
    let read = 0;
    let turnOn = '';
    const late = remap(0x203, KB);
    let erased: string[] = [];
    /** Evidence up to `seq`, as the server sends it: what it holds, never what was decided about it. */
    const evidence = () => send({
      t: 'held_evidence', snapshot: `s${seq}-${erased.length}`, chunk: 0,
      head: { account_id: ACCT, epoch: 'e1', covered: seq, through_seq: seq, ...(turnOn ? { t_held_op: turnOn, t_held: 1 } : {}) },
      items: seq > 3 && !erased.length ? { [`held:${late.id}`]: { op_id: late.id, kind: 'remap.create', reason: 'late', detail: [id(0x202)], decided_by: late.id } } : {},
      ...(erased.length ? { erased } : {}),
    });
    /** The one push since the last look, taken by the server. */
    const taken = async (): Promise<Op[]> => {
      const p = pushes(socket).slice(read);
      expect(p).toHaveLength(1);
      read += 1;
      await send({ t: 'ack', batch: p[0].batch, results: p[0].ops.map((o) => ({ id: o.id, seq: ++seq, received_at: NOW, occurred_at: NOW })) });
      return p[0].ops;
    };

    // ── the barrier ──
    expect(pushes(socket)).toEqual([]); // it does not know yet whether another device turned it on
    await evidence();
    await send({ t: 'caught', scope, to: 0, digest: { count: 0, xor: '0'.repeat(32) } });
    const [on, ...more] = await taken();
    expect(more).toEqual([]);
    expect([on.kind, on.payload]).toEqual(['pref.set', { device: '', key: 'identity.holds_on', value: true }]);
    turnOn = on.id;
    expect((await taken()).map((o) => o.id)).toEqual([id(0x404)]);

    // ── waiting: two devices remapped Kit at the same time ──
    const { WebReplica } = await import('./core/pkg/chorus_wasm.js');
    const theirs = [remap(0x202, MOSS), late].map((o, i) => {
      const r = WebReplica.begin('phone', 20 + i, '', '');
      const made = (JSON.parse(r.create(JSON.stringify({ ...o, member_id: null, user_time: null }), JSON.stringify({ now: NOW, tz_offset_min: 0 }), new Uint8Array(10).fill(i + 1))) as { op: Op }).op;
      r.free();
      return { ...made, id: o.id, seq: ++seq, seen_seq: 2, account_id: ACCT, device_id: 'phone', received_at: NOW, occurred_at: NOW };
    });
    await evidence();
    await send({ t: 'ops', scope, ops: theirs, to: seq });
    const erasable = () => new Set((c.heldView()?.items ?? []).map((i) => i.item_id).filter((i) => c.canEraseHeld(i)));
    const waiting = () => ui.section(c.heldView(), words, erasable()).groups.flatMap((g) => g.cards);
    const trash = () => ui.trash(c.heldView(), words, erasable(), { leader: c.isLeader, live: c.status === 'live' }).groups.flatMap((g) => g.cards);
    expect(waiting().map((x) => x.id)).toEqual([late.id]);
    expect(trash()).toEqual([]);

    // ── Trash ──
    let n = 0x600;
    c.createBatch(ui.asideOps(ACCT, waiting(), () => id(n++)));
    await settle();
    expect((await taken()).map((o) => (o.payload as { resolution: string }).resolution)).toEqual(['discard']);
    await evidence();
    expect(waiting()).toEqual([]);
    expect(trash().map((x) => x.id)).toEqual([late.id]);
    expect(trash()[0].whyNot).toBeNull();

    // ── deleted for good: only once the server says so, and from what is saved too ──
    c.createUnit(ui.eraseOps(ACCT, trash()[0], () => id(n++)));
    await settle();
    expect(JSON.stringify(opOf(idb, late.id))).toContain(KB);
    expect((await taken()).map((o) => (o.payload as { resolution: string }).resolution)).toEqual(['erase']);
    erased = [late.id];
    await evidence();
    expect([waiting(), trash(), c.syncIssues(), metaOf<{ local_order: string[] }>(idb).local_order]).toEqual([[], [], [], []]);
    expect(opOf(idb, late.id)?.payload).toEqual({ purged: true, held_erase: true });
    expect(pushes(socket)).toHaveLength(read);
  });
});
