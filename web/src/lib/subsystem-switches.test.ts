// The switches against the table shared with Android (fixtures/subsystem_switches), with the real core.
import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { decidingRelationship, planFlip, SWITCHES, switchesOf, turnedStates, turnSwitch, type Flip, type SwitchOp, type SwitchStates, type SwitchStore, type Turn } from './subsystem-switches';
import type { Projection } from './sync/client';

interface Case {
  name: string;
  input: { account_id: string; member: string; now: number; op_ids: string[]; flip: Flip; projection: { rows: object }; history: { v: number }[] };
  expect: { before?: SwitchStates; after?: SwitchStates; ops?: SwitchOp[]; blocked?: object };
}
const fixture = JSON.parse(readFileSync(new URL('../../../fixtures/subsystem_switches/switches.json', import.meta.url), 'utf8')) as {
  account_id: string; names: Record<string, string>; base: object[]; cases: Case[];
  switches: { switch: string; label: string; default: boolean | string[]; effects: string[][] }[];
};
const ME = fixture.account_id;
const id = (name: string) => Object.entries(fixture.names).find(([, n]) => n === name)![0];
beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const only = (projection: { rows: object }) => ({ opaque: 0, fronts: {}, sets: {}, ...projection }) as unknown as Projection;
function replicaOf(c: Case) {
  const replica = new WebReplica('here', 1);
  replica.absorb(JSON.stringify([...fixture.base, ...c.input.history]), '[]');
  return replica;
}
const named = (name: string) => fixture.cases.find((c) => c.name.startsWith(name))!;

it('is the shared table', () => {
  expect(SWITCHES.map((s) => ({ switch: s.id, label: s.label, effects: s.parts.map((p) => [p.effect, ...(p.purpose ? [p.purpose] : []), p.way]) })))
    .toEqual(fixture.switches.map(({ switch: s, label, effects }) => ({ switch: s, label, effects })));
});

describe('every case of the fixture', () => {
  for (const c of fixture.cases) it(c.name, () => {
    const { input, expect: want } = c;
    const ids = [...input.op_ids];
    const p = only(input.projection);
    const plan = planFlip(p, ME, input.member, input.flip, input.now, () => ids.shift()!);
    const before = switchesOf(p, ME, input.member, input.now)!;
    if (want.blocked) {
      expect(plan).toEqual({ blocked: want.blocked });
      expect(before.blocked).toEqual(want.blocked);
      expect(ids).toEqual(input.op_ids);
      return;
    }
    expect(before).toMatchObject({ states: want.before, blocked: null });
    expect(plan).toEqual({ ops: want.ops });
    const replica = replicaOf(c);
    replica.createUnit(JSON.stringify((plan as { ops: SwitchOp[] }).ops), JSON.stringify({ now: input.now, tz_offset_min: 0 }));
    expect(switchesOf(JSON.parse(replica.projection()), ME, input.member, input.now)).toMatchObject({ states: want.after, blocked: null });
  });
});

/** A store as the sync client is one: what is written shows in the next read. */
function storeOf(c: Case) {
  const replica = replicaOf(c);
  const units: SwitchOp[][] = [];
  let n = 0;
  const store = {
    accountId: ME, caps: ['ident1', 'ident4'], units, replica,
    mayWriteCapability: (cap: string) => store.caps.includes(cap),
    projection: () => JSON.parse(replica.projection()) as Projection,
    newId: () => `0190a000-0000-7000-9000-${(++n).toString(16).padStart(12, '0')}`,
    createUnit: (ops: SwitchOp[]) => { replica.createUnit(JSON.stringify(ops), JSON.stringify({ now: c.input.now, tz_offset_min: 0 })); units.push(ops); },
  };
  return store satisfies SwitchStore;
}
const garden = id('Garden'), first = id('The garden');
const fresh = () => named('see: on, the first');

describe('writing a press', () => {
  it('plans each quick press on what the last one left, and loses none', () => {
    const store = storeOf(fresh());
    const turns: Turn[] = [
      { switch: 'see', on: true }, { switch: 'side', on: false }, { switch: 'present', purpose: 'reading', on: true },
      { switch: 'present', purpose: 'mentions', on: true }, { switch: 'act', on: true }, { switch: 'see', on: false },
    ];
    const start = switchesOf(store.projection(), ME, garden, fresh().input.now)!.states;
    for (const t of turns) expect(turnSwitch(store, ME, garden, first, t, fresh().input.now)).toBe(true);
    const states = switchesOf(store.projection(), ME, garden, fresh().input.now)!.states;
    expect(states).toEqual({ side: false, chat: true, posts: true, see: false, act: true, shown: false, present: ['mentions', 'reading'] });
    expect(turnedStates(start, turns)).toEqual(states);
    expect(store.units.map((u) => u.map((o) => o.kind))).toEqual([['reltype.set', 'reltype.set', 'relationship.set'], ...Array(5).fill(['relationship.set'])]);
    // already as asked: nothing to write
    expect(turnSwitch(store, ME, garden, first, { switch: 'act', on: true }, fresh().input.now)).toBe(true);
    expect(store.units).toHaveLength(6);
  });

  it('asks the store again: a link that moved, another group, account or capability writes nothing', () => {
    const turn: Turn = { switch: 'see', on: true };
    const none = (c: Case, change: (s: ReturnType<typeof storeOf>) => void = () => {}, group = first) => {
      const store = storeOf(c);
      change(store);
      expect(turnSwitch(store, ME, garden, group, turn, c.input.now)).toBe(false);
      expect(store.units).toEqual([]);
    };
    for (const c of fixture.cases.filter((x) => x.expect.blocked)) none(c);
    none(fresh(), undefined, id('The hill'));
    none(fresh(), (s) => { s.accountId = 'someone else'; });
    none(fresh(), (s) => { s.caps = ['ident4']; });
    none(fresh(), (s) => { s.caps = ['ident1']; });
  });
});

it('names the relationship that decides, by the group core has the link go to', () => {
  const said = (name: string) => {
    const c = named(name);
    const p = storeOf(c).projection();
    return decidingRelationship(p, ME, garden, (c.expect.blocked as { relationship: string }).relationship, c.input.now);
  };
  expect(said('another Contains row of theirs wins')).toEqual({ name: 'The hill', opens: true });
  expect(said('moved to another group')).toEqual({ name: 'The hill', opens: true });
  // the row's `ends` are the flip's here, The garden
  expect(said('a switch turned offline meets a move')).toEqual({ name: 'The hill', opens: true });
  expect(said('the row itself is over')).toEqual({ name: 'The garden', opens: true });
  expect(said('the row itself is yet to begin')).toEqual({ name: 'The garden', opens: true });
  expect(said('linked to the same group')).toEqual({ name: 'The garden', opens: true });
  expect(said('another relationship sits')).toEqual({ name: 'Kai and Moss', opens: true });
});

it('only this module asks core who the switches are for (D-443)', () => {
  const root = fileURLToPath(new URL('./', import.meta.url));
  const askers = (readdirSync(root, { recursive: true }) as string[]).map((f) => f.replaceAll('\\', '/'))
    .filter((f) => /\.(ts|svelte)$/.test(f) && !f.endsWith('.test.ts') && !f.startsWith('core/') && /\bsubsystemLink\b/.test(readFileSync(root + f, 'utf8')));
  expect(askers).toEqual(['subsystem-switches.ts']);
});
