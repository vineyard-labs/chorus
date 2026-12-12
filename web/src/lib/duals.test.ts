// Duals (IDENTITY §5.4.1, slice D1b): the reader over real projections, the ops the sheet writes put
// through the real core, and the guard that nothing else reads Dual rows (D-443).
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { changeOf, dateProblem, endDual, laterText, removeDual, replaceText, reviveDual, sharesText, subsystemOffer, writeDual, type Draft, type DualOp } from './dual-edit';
import { dualsOf, type Dual, type Duals } from './duals';
import { counts } from './member-directory';
import { rest, type Words } from './remap-preview';
import { wordsFor } from './remap-words';
import type { Projection } from './sync/client';
import { accountOps, DAY, DEC1, ME, nameOf, NOW, who, type Op, type RemapShape } from './testing/lineage-fixture';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const { wren, ember, ash, moss, kai } = who;
const DAY0 = DEC1 - 20 * DAY;
const rowId = (n: number) => `0192f8c2-0000-7000-9000-${n.toString(16).padStart(12, '0')}`;
const typeOps = (): Op[] => { const t = core.dualTemplate(ME); return t.patches.map((p, i) => [DAY0 + i, 'reltype.set', t.id, p]); };
const dualRow = (n: number, ends: string[], more: object = {}): Op =>
  [DAY0 + 10 + n, 'relationship.set', rowId(n), { form: 'v2', type_id: core.dualTemplate(ME).id, ends: ends.map((id) => ({ role: 'peer', kind: 'member', id })), visibility: { mode: 'private' }, ...more }];
const front = (...ids: string[]): Op => [NOW - 1000, 'front.switch', rowId(900), { entries: ids.map((id, i) => ({ subject_type: 'member', subject_id: id, level: 'front', is_primary: i === 0 })) }];
const v2 = (text: string) => JSON.stringify((JSON.parse(text) as { kind: string; payload: Record<string, unknown>; v: number }[]).map((o) =>
  ((o.kind === 'reltype.set' && !('name' in o.payload)) || o.kind === 'relationship.set' ? { ...o, v: 2 } : o)));

const replicaOf = (more: Op[], remaps: RemapShape[] = []) => { const r = new WebReplica('fixture', 1); r.absorb(v2(accountOps(remaps, more)), '[]'); return r; };
const projected = (more: Op[], remaps: RemapShape[] = []) => JSON.parse(replicaOf(more, remaps).projection()) as Projection;
const bind = (more: Op[], remaps: RemapShape[] = []): Duals => dualsOf(projected([...typeOps(), ...more], remaps), ME, NOW)!;
const list = (d: Duals, ids: string[] = Object.values(who)) => d.list(ids.map((id) => ({ id }))).map((r) => nameOf(r.id));
const named = (ids: string[]) => ids.map(nameOf);
const entry = (id: string) => ({ subject_type: 'member', subject_id: id });

describe('who a list and a front show', () => {
  it('no duals: nothing to read, and core is never asked', () => {
    const ask = vi.spyOn(core, 'identityShown');
    const pair: Op[] = [[DAY0, 'reltype.set', rowId(500), { name: 'Friend', is_symmetric: true }], [DAY0 + 1, 'relationship.set', rowId(501), { from_member_id: wren, to_kind: 'member', to_id: kai, type_id: rowId(500) }]];
    for (const p of [projected([]), projected(pair), projected(typeOps()), projected([...typeOps(), dualRow(1, [wren, ember]), [NOW, 'relationship.delete', rowId(1), {}]])]) expect(dualsOf(p, ME, NOW)).toBeNull();
    expect(ask).not.toHaveBeenCalled();
    ask.mockRestore();
  });

  it('a pair: the usual one, else whoever fronts; the other is beside them', () => {
    const quiet = bind([dualRow(1, [wren, ember])]);
    expect(list(quiet)).toEqual(['Wren', 'Ash', 'Kit', 'Moss', 'Kai']);
    expect([quiet.swaps(wren), quiet.swaps(ember), quiet.swaps(kai)].map(named)).toEqual([['Ember'], ['Wren'], []]);
    const away = bind([dualRow(1, [wren, ember]), front(ember)]);
    expect(list(away)).toEqual(['Ember', 'Ash', 'Kit', 'Moss', 'Kai']);
    expect(named(away.swaps(ember))).toEqual(['Wren']);
    expect(away.front(ME, [entry(ember)])).toEqual([entry(ember)]);
    expect(away.frontSwaps(ME, ember)).toEqual([]); // nobody rests on the front itself
  });

  it('both on the front: one shows, the other opens beside them; away is neither', () => {
    const d = bind([dualRow(1, [wren, ember]), front(ember, wren, kai)]);
    const here = [ember, wren, kai].map(entry);
    expect(d.front(ME, here).map((e) => nameOf(e.subject_id))).toEqual(['Ember', 'Kai']);
    expect([ember, wren, kai].map((id) => named(d.frontSwaps(ME, id)))).toEqual([['Wren'], [], []]);
    expect(d.front('another', here)).toBe(here);
    expect(d.away(Object.values(who).map((id) => ({ id })), here).map((r) => nameOf(r.id))).toEqual(['Ash', 'Kit', 'Moss']);
    // the other half is not "away" while their alternate is here
    expect(bind([dualRow(1, [wren, ember]), front(ember)]).away([{ id: wren }, { id: kai }], [entry(ember)])).toEqual([{ id: kai }]);
  });

  it('a list that holds only the resting one still shows them', () => {
    const d = bind([dualRow(1, [wren, ember])]);
    expect(list(d, [ember, kai])).toEqual(['Ember', 'Kai']);
    expect(list(d, [ember, kai, wren])).toEqual(['Kai', 'Wren']);
  });

  it('a triple, and two rows that overlap, are one dual', () => {
    const triple = bind([dualRow(1, [wren, ember, ash])]);
    expect(list(triple)).toEqual(['Wren', 'Kit', 'Moss', 'Kai']);
    expect(named(triple.swaps(wren))).toEqual(['Ember', 'Ash']);
    const both = bind([dualRow(1, [wren, ember]), dualRow(2, [ember, ash])]);
    expect(list(both)).toEqual(['Wren', 'Kit', 'Moss', 'Kai']);
    expect(both.live).toHaveLength(1);
    expect(both.live[0].rows.map((r) => r.id)).toEqual([rowId(1), rowId(2)]);
    expect(named(both.live[0].members)).toEqual(['Wren', 'Ember', 'Ash']);
  });

  it('turned off for one dual: everyone shows, and it is still their dual', () => {
    const d = bind([dualRow(1, [wren, ember], { one_shown: 'off' }), front(ember, wren)]);
    expect(list(d)).toHaveLength(6);
    expect(d.front(ME, [entry(ember), entry(wren)])).toHaveLength(2);
    expect(d.swaps(wren)).toEqual([]);
    expect(named(d.of(ember)[0].members)).toEqual(['Wren', 'Ember']);
  });

  it('an archived half: the other shows alone, and the dual is still on the profile', () => {
    const d = bind([dualRow(1, [wren, ember]), [NOW - 5, 'member.archive', wren, {}]]);
    expect(list(d, [ember, kai])).toEqual(['Ember', 'Kai']);
    expect(d.swaps(ember)).toEqual([]);
    expect(d.of(ember)).toEqual([expect.objectContaining({ ends: [{ id: wren, now: [] }, { id: ember, now: [ember] }], members: [ember] })]);
    expect(d.of(wren)).toHaveLength(1);
  });

  it('a remapped half: the heir is the alternate, and a front still naming the old id rests too', () => {
    const d = bind([dualRow(1, [wren, kai]), front(wren, kai)], [{ at: DEC1, changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
    expect(d.live[0].ends).toEqual([{ id: wren, now: [ember] }, { id: kai, now: [kai] }]);
    expect(named(d.swaps(ember))).toEqual(['Kai']);
    expect(d.front(ME, [entry(wren), entry(kai)])).toEqual([entry(wren)]);
    expect(d.frontSwaps(ME, wren)).toEqual([kai]);
    expect(d.of(ember)).toHaveLength(1);
  });

  it('two heirs of one half both show, beside the same alternate (D-532)', () => {
    const d = bind([dualRow(1, [wren, kai])], [{ changes: [{ from: ['wren'], to: ['ember', 'ash'], mode: 'recreated' }] }]);
    expect(list(d, [ember, ash, kai, moss])).toEqual(['Ember', 'Ash', 'Moss']);
    expect([ember, ash].map((id) => named(d.swaps(id)))).toEqual([['Kai'], ['Kai']]);
    expect(d.live[0].ends[0]).toEqual({ id: wren, now: [ember, ash] });
  });

  it('the answer is bound once, and changes by itself when a dual starts or ends', () => {
    const p = projected([...typeOps(), dualRow(1, [wren, ember], { since_at: NOW + 50 }), dualRow(2, [kai, moss], { until_at: NOW + 90 })]);
    const ask = vi.spyOn(core, 'identityShown');
    const one = dualsOf(p, ME, NOW)!;
    expect(dualsOf({ ...p }, ME, NOW + 1)).toBe(one);
    expect(ask).toHaveBeenCalledTimes(1);
    expect([one.until, named(one.swaps(wren)), named(one.swaps(kai))]).toEqual([NOW + 50, [], ['Moss']]);
    const two = dualsOf(p, ME, NOW + 50)!;
    expect([two.until, named(two.swaps(wren))]).toEqual([NOW + 90, ['Ember']]);
    expect(dualsOf(p, ME, NOW + 90)!.endedOf(kai)).toHaveLength(1);
    ask.mockRestore();
  });

  it('a dual counts once where its list shows one row', () => {
    vi.useFakeTimers({ now: NOW });
    expect(counts(projected([...typeOps(), dualRow(1, [wren, ember, ash]), front(ember, wren, kai)]), ME)).toEqual({ all: 4, fronting: 2, archived: 0 });
    vi.useRealTimers();
  });
});

describe('what the sheet writes', () => {
  let n = 0;
  const writer = (hasType: boolean) => ({ account: ME, template: core.dualTemplate(ME), hasType, newId: () => `0192f8c2-0000-7000-a000-${(++n).toString(16).padStart(12, '0')}` });
  /** Through the real core, as one batch: refused if any op is not valid. */
  const apply = (r: WebReplica, ops: DualOp[], at = NOW): Duals | null => {
    r.createBatch(JSON.stringify(ops), JSON.stringify({ now: at, tz_offset_min: 0 }));
    return dualsOf(JSON.parse(r.projection()) as Projection, ME, at + 1);
  };
  const draft = (d: Partial<Draft>): Draft => ({ from: [], ends: [], since: null, at: NOW, share: null, ...d });
  const kinds = (ops: DualOp[]) => ops.map((o) => [o.kind, Object.keys(o.payload).sort().join()]);

  it('a new dual: the type the first time, one v2 row even for two, and the shared subsystem, together', () => {
    const r = replicaOf([[DAY0, 'group.create', rowId(800), { name: 'Garden', kind: 'subsystem' }], [DAY0 + 1, 'pref.set', rowId(801), { device: '', key: `member_subsystem:${wren}`, value: rowId(800) }]]);
    const ops = writeDual(writer(false), draft({ ends: [wren, ember], since: DEC1, share: { group: rowId(800), members: [ember] } }));
    expect(ops.map((o) => o.kind)).toEqual(['reltype.set', 'reltype.set', 'relationship.set', 'pref.set']);
    expect(ops[2].payload).toEqual({ form: 'v2', type_id: core.dualTemplate(ME).id, visibility: { mode: 'private' }, since_at: DEC1,
      ends: [{ role: 'peer', kind: 'member', id: wren }, { role: 'peer', kind: 'member', id: ember }] });
    const d = apply(r, ops)!;
    expect(list(d)).toEqual(['Wren', 'Ash', 'Kit', 'Moss', 'Kai']);
    expect(d.live[0].since).toBe(DEC1);
    const prefs = (JSON.parse(r.projection()) as Projection).rows.pref;
    expect(Object.entries(prefs).find(([k]) => k.endsWith(`member_subsystem:${ember}`))![1].fields.value).toBe(rowId(800));
    expect(writeDual(writer(true), draft({ ends: [wren, ember] })).map((o) => o.kind)).toEqual(['relationship.set']);
  });

  it('who is usually shown is an edit in place; nothing changed writes nothing', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember, ash], { since_at: DAY0 })]);
    const before = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    expect(writeDual(writer(true), draft({ from: before, ends: [wren, ember, ash] }))).toEqual([]);
    const ops = writeDual(writer(true), draft({ from: before, ends: [ash, wren, ember] }));
    expect(kinds(ops)).toEqual([['relationship.set', 'ends']]);
    expect(ops[0].entity_id).toBe(rowId(1));
    expect(list(apply(r, ops)!)).toEqual(['Ash', 'Kit', 'Moss', 'Kai']);
  });

  it('adding someone ends the old row and starts a fresh one that names it, keeping what it said', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0, note: 'twins', one_shown: { scopes: ['lists'] } })]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    const ops = writeDual(writer(true), draft({ from, ends: [wren, ember, kai] }));
    expect(kinds(ops)).toEqual([['relationship.set', 'until_at'], ['relationship.set', 'ends,form,note,one_shown,since_at,supersedes,type_id,visibility']]);
    expect(ops[1].payload).toMatchObject({ since_at: NOW, supersedes: rowId(1), note: 'twins', one_shown: { scopes: ['lists'] } });
    const d = apply(r, ops)!;
    expect(named(d.live[0].members)).toEqual(['Wren', 'Ember', 'Kai']);
    expect([d.live[0].since, d.live[0].past, d.ended]).toEqual([DAY0, [rowId(1)], []]); // still the dual that began then
    const old = (JSON.parse(r.projection()) as Projection).rows.relationship[rowId(1)].fields;
    expect([old.until_at, (old.ends as unknown[]).length]).toEqual([NOW, 2]); // its own ends are untouched
  });

  it('a change to a combined dual covers every row, and taking it back takes them all', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember]), dualRow(2, [ember, ash])]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    const ops = writeDual(writer(true), draft({ from, ends: [ember, wren] }));
    expect(ops.slice(0, 2).map((o) => [o.entity_id, o.payload])).toEqual([[rowId(1), { until_at: NOW }], [rowId(2), { until_at: NOW }]]);
    const d = apply(r, ops)!;
    expect(d.live).toHaveLength(1);
    expect(named(d.live[0].members)).toEqual(['Ember', 'Wren']);
    expect([...d.live[0].past].sort()).toEqual([rowId(1), rowId(2)]);
    expect(d.endedOf(ash)).toEqual([]);
    expect(apply(r, removeDual(writer(true), d.live[0]), NOW + 10)).toBeNull();
  });

  it('shown usually, when only a later row names them, needs the rows made one', () => {
    const from = bind([dualRow(1, [wren, ember]), dualRow(2, [ember, ash])]).live;
    expect(changeOf({ from, ends: [ember, wren, ash] })).toBe('order');
    expect(changeOf({ from, ends: [ash, wren, ember] })).toBe('replace');
  });

  it('picking someone who already has a dual makes one of them all', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [kai, moss])]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.of(kai);
    const d = apply(r, writeDual(writer(true), draft({ from, ends: [wren, kai, moss] })))!;
    expect(d.live).toHaveLength(1);
    expect(named(d.live[0].members)).toEqual(['Wren', 'Kai', 'Moss']);
  });

  it('ending is dated, can be taken back, and keeps the row', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0 })]);
    const [live] = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    const ops = endDual(writer(true), live, DEC1);
    expect(ops.map((o) => [o.entity_id, o.payload])).toEqual([[rowId(1), { until_at: DEC1 }]]);
    const d = apply(r, ops)!;
    expect([d.live, list(d).length, d.endedOf(ember).map((x) => x.until)]).toEqual([[], 6, [DEC1]]);
    const back = apply(r, reviveDual(writer(true), d.endedOf(ember)[0]), NOW + 10)!;
    expect([back.live.length, back.ended]).toEqual([1, []]);
  });

  it('a date has to be after it started and not in the future', () => {
    const d = [{ rows: [{ id: 'r', ends: [], since: DEC1 }] }] as unknown as Dual[];
    expect(dateProblem(NOW + 1, d, NOW)).toBe("Choose a date that isn't in the future.");
    expect(dateProblem(DEC1, d, NOW)).toMatch(/^This dual started on .*2026\. Choose a later date\.$/);
    expect([dateProblem(DEC1 + 1, d, NOW), dateProblem(1, [], NOW)]).toEqual([null, null]);
  });

  it('offers one subsystem for all, never one that would put someone inside themselves', () => {
    const G = rowId(800), H = rowId(810);
    const sub = (g: string, m: string): Op[] => [[DAY0, 'group.create', g, { name: 'Sub', kind: 'subsystem' }], [DAY0 + 1, 'pref.set', rowId(801), { device: '', key: `member_subsystem:${m}`, value: g }]];
    const inside = (g: string, m: string): Op => [DAY0 + 2, 'group.add_member', g, { member_id: m }];
    const offer = (ops: Op[], members: string[], added = members) => subsystemOffer(projected(ops), ME, members, added);
    expect(offer([], [wren, ember])).toBeNull();
    expect(offer(sub(G, wren), [wren, ember, kai])).toEqual({ kind: 'share', group: G, owner: wren, members: [ember, kai], blocked: [] });
    expect(offer(sub(G, wren), [wren, ember], [])).toBeNull(); // a change that adds nobody asks nothing
    expect(offer([...sub(G, wren), ...sub(H, ember)], [wren, ember, kai])).toEqual({ kind: 'several' });
    expect(offer([...sub(G, wren), inside(G, ash), ...sub(H, ash), inside(H, ember)], [wren, ember])).toMatchObject({ members: [], blocked: [ember] });
    expect(offer([...sub(G, wren), inside(G, kai), inside(G, ember)], [wren, ember, kai])).toMatchObject({ members: [ember], blocked: [kai] });
  });

  it('says it plainly', () => {
    expect(sharesText(['San Tiago'], 'Foxglove')).toBe("San Tiago shares Foxglove's subsystem");
    expect(sharesText(['San Tiago', 'Kai'], 'Foxglove')).toBe("San Tiago and Kai share Foxglove's subsystem");
    expect(laterText(['Foxglove', 'San Tiago'])).toBe("Foxglove and San Tiago share chats, speak in each other's chats, and count as each other for @front, reads and alerts.");
    expect(replaceText(['A', 'B', 'C'], null)).toBe('The dual as it was ends now, and one with A, B and C starts. The old one stays in their records.');
  });
});

it('the remap sheet has a dual’s own words', () => {
  const p = projected([...typeOps(), dualRow(1, [wren, kai])]);
  vi.useFakeTimers({ now: NOW });
  const words: Words = wordsFor(p, ME, new Map(), [], new Map(), () => undefined);
  vi.useRealTimers();
  const said = (more: object) => rest({ gains: [], losses: [], dangling: [], conflicts: [], members: [], rounds: [], ...more } as never, words, []);
  const on = { what: 'relation', id: rowId(1) };
  expect(said({ gains: [{ ...on, heir: ember, via: wren }], losses: [{ ...on, member: wren }] })).toEqual(['Ember becomes a dual of Kai, through Wren.', 'Wren is no longer a dual of Kai.']);
  expect(said({ conflicts: [{ kind: 'degenerate', relation: rowId(1) }] })).toEqual(['The dual of Wren and Kai rests: both sides are the same member now.']);
  expect(said({ dangling: [{ ...on, members: [wren], fate: 'inactive' }] })).toEqual(['The dual of Wren and Kai rests: one side has nobody left.']);
  expect(said({ conflicts: [{ kind: 'degenerate', relation: core.containsRowId(ME, wren) }] })).toEqual(['A subsystem link rests: both sides are the same member now.']);
});

// D-443: "who is whose alternate" and "which one shows" are answered in duals.ts; nothing else asks
// core or reads relationship rows for it.
const READERS: Record<string, string> = {
  'data.ts': 'the plain links of a profile (a v2 row is nobody’s plain link)',
  'duals.ts': 'the choke point',
  'remap-input.ts': "hands the rows to core's preview, unread",
};
const READS = /\bidentityShown\(|\bhidden_(lists|fronts)\b|\brows\.relationship\b|\brelationship, pref\b|['"`]relationship['"`]|===? ['"`]dual['"`]/;
it('only the listed modules read Dual rows (D-443)', () => {
  const root = fileURLToPath(new URL('./', import.meta.url));
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (statSync(path).isDirectory()) { if (!['core', 'testing', 'node_modules'].includes(name)) walk(path); }
      else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name)) files.push(path);
    }
  };
  walk(root);
  const readers = files.filter((f) => READS.test(readFileSync(f, 'utf8'))).map((f) => f.slice(root.length).replaceAll('\\', '/'));
  expect(readers.sort()).toEqual(Object.keys(READERS).sort());
  for (const bad of ['core.identityShown(x)', 'p.rows.relationship ?? {}', "p.rows['relationship']", 'shown.hidden_lists', "t.template === 'dual'"]) expect(READS.test(bad), bad).toBe(true);
});
