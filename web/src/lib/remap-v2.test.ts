// Remaps with a plan (D-548, IDENTITY §3.2, §4.11; slice S1W): fixture conformance against
// `fixtures/remap_batch_v2/plan_v2.json`, cold offline start staying v2 (H4), RemapList reverse /
// waiting-to-apply / waiting-remaps rules (M8), and SyncClient heldView wrapper checks.
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  batchTrashCount, opCount, recordBatch, remapAppliedArchives, remapAppliedMoves, remapPlanMode,
  remapRecordedToast, remapSaved, remapWaitingEdits, STALE, waitingRemapsLine, CHECKING_HELD, emptyRemaps,
  type BatchInput, type SwitchRef,
} from './remap';
import type { RecordedRemap } from './remap-input';
import type { SyncClient } from './sync/client';
import { browser, device, seededBrowser, settle, SPACE, tab } from './sync/browser.test.kit';

interface RepeatSwitches {
  member: string;
  count: number;
  at: number;
  id_length: number;
}

interface V2Case {
  name: string;
  why: string;
  build: 'record';
  input: BatchInput & { repeat?: { switches?: RepeatSwitches } };
  expect: { ops?: unknown[]; error?: string; sizes?: { edits: number; trash: number } };
}

function expandInput(raw: V2Case['input']): BatchInput {
  const input = structuredClone(raw);
  const rep = input.repeat?.switches;
  if (rep) {
    const list: SwitchRef[] = [...(input.switches[rep.member] ?? [])];
    for (let n = 1; n <= rep.count; n++) {
      const base = `s${String(n).padStart(5, '0')}`;
      const id = rep.id_length > base.length ? base.padEnd(rep.id_length, 'x') : base;
      list.push({ id, front: null, at: rep.at + (n - 1) });
    }
    input.switches = { ...input.switches, [rep.member]: list };
  }
  return input;
}

const fixturePath = new URL('../../../fixtures/remap_batch_v2/plan_v2.json', import.meta.url);
const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as { cases: V2Case[] };

describe('web_remap_v2_plan_fixture_conformance', () => {
  it('loads all plan_v2 fixture cases', () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(10);
  });

  for (const c of fixture.cases) {
    it(c.name, () => {
      const input = expandInput(c.input);
      const before = structuredClone(input);
      const out = recordBatch(input);
      expect(input, 'input is left untouched').toEqual(before);

      if (c.expect.error !== undefined) {
        const expectedError = c.expect.error === 'STALE' ? STALE : c.expect.error;
        expect(out, c.why).toEqual({ error: expectedError });
        return;
      }

      expect('ops' in out, `${c.why}: got ${JSON.stringify(out)}`).toBe(true);
      if (!('ops' in out)) return;

      expect(opCount(input)).toBeGreaterThanOrEqual(out.ops.length);

      if (c.expect.ops) {
        expect(out.ops, c.why).toEqual(c.expect.ops);
      }
      if (c.expect.sizes) {
        const create = out.ops.find((o) => o.kind === 'remap.create');
        expect(create, c.why).toBeDefined();
        const plan = create!.payload.plan as { edits: unknown[]; trash: unknown[] };
        expect(plan.edits.length, `${c.why}: edits`).toBe(c.expect.sizes.edits);
        expect(plan.trash.length, `${c.why}: trash`).toBe(c.expect.sizes.trash);
        expect(batchTrashCount(out.ops)).toBe(c.expect.sizes.trash);
      }
    });
  }
});

describe('web_remap_list_reverse_and_waiting_v2', () => {
  const baseRemap = (more: Partial<RecordedRemap> = {}): RecordedRemap => ({
    id: 'r1',
    effective_at: 1000,
    until_at: null,
    scope: 'partial',
    root: null,
    entries: [{ id: 'e1', from: ['wren'], to: ['ember'], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'pass' }],
    reversed: false,
    companions: [],
    ...more,
  });

  it('shows Waiting to apply edits pill iff plan has edits or trash, unpacked is empty, and not reversed', () => {
    const withPlan = baseRemap({
      plan: { edits: [{ kind: 'member.archive', entity_id: 'wren', payload: {} }], trash: [] },
      unpacked: [],
    });
    expect(remapWaitingEdits(withPlan)).toBe(true);
    expect(remapWaitingEdits({ ...withPlan, reversed: true })).toBe(false);
    expect(remapWaitingEdits({ ...withPlan, unpacked: [{ part: 'edits', outcomes: [] }] })).toBe(false);
    expect(remapWaitingEdits(baseRemap({ plan: { edits: [], trash: ['s1'] }, unpacked: [] }))).toBe(true);
    expect(remapWaitingEdits(baseRemap({ plan: { edits: [], trash: [] }, unpacked: [] }))).toBe(false);
    expect(remapWaitingEdits(baseRemap())).toBe(false);
  });

  it('reads archives and handle/group moves from plan edits only when unpacked includes edits, excluding refused and superseded indexes', () => {
    const r = baseRemap({
      plan: {
        edits: [
          { kind: 'member.archive', entity_id: 'wren', payload: {} },
          { kind: 'member.archive', entity_id: 'kai', payload: {} },
          { kind: 'member.archive', entity_id: 'moss', payload: {} },
          { kind: 'handle.move', payload: { handle: 'wren', from: 'wren', to: 'ember' } },
          { kind: 'group.add_member', entity_id: 'g1', payload: { member_id: 'ember' } },
        ],
        trash: [],
      },
      unpacked: [],
    });

    // Not unpacked yet: nothing from plan counts as applied
    expect(remapAppliedArchives(r)).toEqual([]);
    expect(remapAppliedMoves(r)).toBe(false);

    // Only trash unpacked, edits not unpacked yet
    expect(remapAppliedArchives({ ...r, unpacked: [{ part: 'trash', outcomes: [] }] })).toEqual([]);
    expect(remapAppliedMoves({ ...r, unpacked: [{ part: 'trash', outcomes: [] }] })).toBe(false);

    // Edits unpacked with index 1 refused, index 2 superseded, index 3 refused, index 4 superseded
    const partial: RecordedRemap = {
      ...r,
      unpacked: [{
        part: 'edits',
        outcomes: [
          { result: 'refused', why: 'gone', indexes: [1, 3] },
          { result: 'superseded', indexes: [2, 4] },
        ],
      }],
    };
    expect(remapAppliedArchives(partial)).toEqual(['wren']);
    expect(remapAppliedMoves(partial)).toBe(false);

    // Edits unpacked where handle.move succeeded
    const handleApplied: RecordedRemap = {
      ...r,
      unpacked: [{ part: 'edits', outcomes: [{ result: 'refused', why: 'gone', indexes: [0, 1, 2, 4] }] }],
    };
    expect(remapAppliedArchives(handleApplied)).toEqual([]);
    expect(remapAppliedMoves(handleApplied)).toBe(true);

    // v1 remap (no plan) still reads companions unchanged
    const v1 = baseRemap({
      companions: [
        { id: 'c1', kind: 'member.archive', entity_id: 'wren' },
        { id: 'c2', kind: 'member.set', entity_id: 'wren' },
      ],
    });
    expect(remapAppliedArchives(v1)).toEqual(['wren']);
    expect(remapAppliedMoves(v1)).toBe(true);
  });

  it('reads every part of the edits that were made, and keeps a remap\'s own companions beside them', () => {
    const edits = ['wren', 'kai', 'moss'].map((entity_id) => ({ kind: 'member.archive' as const, entity_id, payload: {} }));
    const r = baseRemap({
      companions: [{ id: 'c1', kind: 'member.archive', entity_id: 'fern' }],
      plan: { edits, trash: [] },
      unpacked: [
        { part: 'edits', outcomes: [{ result: 'refused', why: 'gone', indexes: [0] }] },
        { part: 'edits', outcomes: [{ result: 'superseded', indexes: [2] }] },
      ],
    });
    expect(remapAppliedArchives(r)).toEqual(['fern', 'kai']);
  });

  it('never says there are no remaps while one waits or core is checking', () => {
    const view = { on: true, waiting_remaps: 0, checking: false };
    expect(emptyRemaps(null)).toBe('No remaps yet');
    expect(emptyRemaps(view)).toBe('No remaps yet');
    expect(emptyRemaps({ ...view, checking: true })).toBe(CHECKING_HELD);
    expect(emptyRemaps({ ...view, waiting_remaps: 1, checking: true })).toBeNull();
    // held review off: as before, however little core knows
    expect(emptyRemaps({ on: false, waiting_remaps: 0, checking: true })).toBe('No remaps yet');
  });

  it('counts a remap that waits as recorded already', () => {
    const ops = { a: { entity_id: 'r2' }, b: { entity_id: null } } as never;
    expect(remapSaved('r1', [{ id: 'r1' }], null)).toBe(true);
    expect(remapSaved('r2', [{ id: 'r1' }], { ops })).toBe(true);
    expect(remapSaved('r3', [{ id: 'r1' }], { ops })).toBe(false);
  });

  it('formats waiting remaps banner only when held review is on and waiting_remaps > 0', () => {
    expect(waitingRemapsLine(null)).toBeNull();
    expect(waitingRemapsLine({ on: false, waiting_remaps: 2 })).toBeNull();
    expect(waitingRemapsLine({ on: true, waiting_remaps: 0 })).toBeNull();
    expect(waitingRemapsLine({ on: true, waiting_remaps: 1 })).toBe('1 remap is waiting for you');
    expect(waitingRemapsLine({ on: true, waiting_remaps: 3 })).toBe('3 remaps are waiting for you');
  });

  it('chooses the exact recorded toast for online, offline plain, and offline with a plan', () => {
    expect(remapRecordedToast(true, true)).toBe('Remap recorded.');
    expect(remapRecordedToast(true, false)).toBe('Remap recorded.');
    expect(remapRecordedToast(false, false)).toBe("Remap recorded on this device. Your other devices get it when you're online.");
    expect(remapRecordedToast(false, true)).toBe("Remap recorded on this device. Its archives, handles and moves to Trash happen when you're online.");
  });

  it('counts trash switches in both v1 and v2 batches', () => {
    expect(batchTrashCount([
      { id: '1', kind: 'remap.create', scope: 'account:a', entity_id: 'r', payload: { plan: { edits: [], trash: ['s1', 's2'] } } },
    ])).toBe(2);
    expect(batchTrashCount([
      { id: '1', kind: 'remap.create', scope: 'account:a', entity_id: 'r', payload: {} },
      { id: '2', kind: 'front.retract', scope: 'account:a', entity_id: '2', payload: { target_op_id: 's1' } },
      { id: '3', kind: 'front.change', scope: 'account:a', entity_id: 'f', payload: { action: 'retract', target_op_id: 's2' } },
    ])).toBe(2);
  });
});

describe('cold_offline_start_writes_v2', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it('writes a v2 plan batch after a cold offline start when held_view.on is true and mayWriteCapability(ident3) is false', async () => {
    vi.useFakeTimers({ now: 1_800_000_000_000 });
    const locks = browser();
    vi.spyOn(console, 'warn').mockImplementation(() => {});

    const id = (n: number) => `0190a000-0000-7000-8000-000000000${n.toString(16).padStart(3, '0')}`;
    const [ACCT, WREN, EMBER, REMAP, ENTRY, ON_OP] = [id(0xacc), id(0xa01), id(0xa02), id(0xa03), id(0xa04), id(0xa05)];

    const { idb } = await seededBrowser();
    const acctScope = `account:${ACCT}`;
    idb.seed('kv', { ...device, account_id: ACCT }, 'device');

    // First verify cap-off default: without persisted held_sync, heldView().on is false.
    const a = (await tab('A', idb)) as unknown as SyncClient;
    await a.start();
    await settle();
    expect(a.isLeader).toBe(true);
    expect(a.heldView()?.on).toBe(false);
    expect(a.canEraseHeld(`held:${ON_OP}`)).toBe(false);
    expect(a.deferredCount).toBe(0);
    expect(remapPlanMode(a.heldView()?.on ?? false, a.mayWriteCapability('ident3'))).toBe(false);
    locks.letGo();

    // Now seed persisted `held_sync` (from a prior online session where `ident3` was active) and the
    // `identity.holds_on` op, then open a cold offline tab B with no welcome frame received.
    idb.seed('ops', {
      id: ON_OP,
      kind: 'pref.set',
      v: 1,
      scope: acctScope,
      entity_id: null,
      hlc: '0000000003e8-0000-00000001',
      device_at: 1000,
      seq: 1,
      seen_seq: 0,
      account_id: ACCT,
      device_id: 'pc',
      occurred_at: 1000,
      received_at: 1000,
      payload: { device: '', key: 'identity.holds_on', value: true },
    });
    idb.seed('kv', {
      epoch: 'e1',
      cursors: { [SPACE]: 3, [acctScope]: 1 },
      scopes: [SPACE, acctScope],
      local_order: [],
      rejected: {},
      restoring: [],
      account: ACCT,
      held_sync: {
        epoch: 'e1',
        adopted: {
          account_id: ACCT,
          epoch: 'e1',
          covered: 1,
          evidence: {
            t_held: 1,
            t_held_unproven: false,
            epoch_on: false,
            quarantined: false,
            items: {},
            judged: {},
            before: [],
            ever_won: [],
            unproven_ranges: [],
            through_seq: 1,
          },
          purged: [],
          erased: [],
        },
      },
    }, 'meta');

    const b = (await tab('B', idb)) as unknown as SyncClient;
    await b.start();
    await settle(12);

    // Cold offline start: in-memory capability grant is false, but persisted heldView().on is true.
    expect(b.mayWriteCapability('ident3')).toBe(false);
    const view = b.heldView();
    expect(view?.on).toBe(true);
    expect(view?.checking).toBe(true);

    const planMode = remapPlanMode(view?.on ?? false, b.mayWriteCapability('ident3'));
    expect(planMode).toBe(true);

    const batch = recordBatch({
      account_id: ACCT,
      remap_id: REMAP,
      op_ids: Array.from({ length: 6 }, (_, n) => id(0xb00 + n)),
      plan_mode: planMode,
      members: { [WREN]: { name: 'Wren', active: true } },
      handles: {},
      switches: {},
      draft: {
        scope: 'partial',
        root: null,
        effective_at: Date.now() - 60_000,
        until_at: null,
        new_members: [{ id: EMBER, name: 'Ember' }],
        entries: [{ id: ENTRY, from: [WREN], to: [EMBER], mode: 'recreated', past: 'heirs', counts: 'merged', handles: 'keep' }],
      },
      preview: {
        members: [{ entry: ENTRY, create: [EMBER], archive: [{ member: WREN, ticked: true, beyond_us: false }] }],
        past_switches: [],
      },
      answers: { archive: {}, trash: [], groups: [] },
    });

    expect('ops' in batch).toBe(true);
    if (!('ops' in batch)) return;
    expect(batch.ops.map((o) => o.kind)).toEqual(['member.create', 'remap.create']);
    expect(batch.ops[1].payload.plan).toEqual({
      edits: [{ kind: 'member.archive', entity_id: WREN, payload: {} }],
      trash: [],
    });

    // Core accepts the v2 batch offline without error.
    b.createBatch(batch.ops);
    await settle();
    expect(b.remaps().some((r) => r.id === REMAP && r.plan?.edits.length === 1)).toBe(true);
  });
});
