// Duals (IDENTITY §5.4.1, slice D1b): the reader over real projections, the ops the sheet writes put
// through the real core, and the guard that nothing else reads Dual rows (D-443).
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { blockedBy, CHANGED, changedSince, changeOf, dateProblem, endDual, proposedDual, removeDual, replaceText, reviveDual, shareOne, sharesText, subsystemOffer, writeDual, type Draft, type DualOp } from './dual-edit';
import { dualsOf, type Dual, type Duals } from './duals';
import { counts } from './member-directory';
import { rest, type Words } from './remap-preview';
import { wordsFor } from './remap-words';
import type { Projection } from './sync/client';
import { DAY0, dualOps, dualRow, front, rowId, typeOps } from './testing/dual-fixture';
import { DAY, DEC1, ME, nameOf, NOW, who, type Op, type RemapShape } from './testing/lineage-fixture';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const { wren, ember, ash, moss, kai } = who;

const replicaOf = (more: Op[], remaps: RemapShape[] = []) => { const r = new WebReplica('fixture', 1); r.absorb(dualOps(more, remaps), '[]'); return r; };
const projected = (more: Op[], remaps: RemapShape[] = []) => JSON.parse(replicaOf(more, remaps).projection()) as Projection;
const bind = (more: Op[], remaps: RemapShape[] = []): Duals => dualsOf(projected([...typeOps(), ...more], remaps), ME, NOW)!;
const list = (d: Duals, ids: string[] = Object.values(who)) => d.list(ids.map((id) => ({ id }))).map((r) => nameOf(r.id));
const named = (ids: string[]) => ids.map(nameOf);
const entry = (id: string) => ({ subject_type: 'member', subject_id: id });

describe('who a list and a front show', () => {
  it('no dual groups: the display resolver can still check custom types', () => {
    const ask = vi.spyOn(core, 'identityResolve');
    const pair: Op[] = [[DAY0, 'reltype.set', rowId(500), { name: 'Friend', is_symmetric: true }], [DAY0 + 1, 'relationship.set', rowId(501), { from_member_id: wren, to_kind: 'member', to_id: kai, type_id: rowId(500) }]];
    for (const p of [projected([]), projected(pair), projected(typeOps()), projected([...typeOps(), dualRow(1, [wren, ember]), [NOW, 'relationship.delete', rowId(1), {}]])]) expect(dualsOf(p, ME, NOW)).toBeNull();
    expect(ask).toHaveBeenCalledTimes(2);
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
    const ask = vi.spyOn(core, 'identityResolve');
    const one = dualsOf(p, ME, NOW)!;
    expect(dualsOf({ ...p }, ME, NOW + 1)).toBe(one);
    expect(ask).toHaveBeenCalledTimes(1);
    expect([one.until, named(one.swaps(wren)), named(one.swaps(kai))]).toEqual([NOW + 50, [], ['Moss']]);
    const two = dualsOf(p, ME, NOW + 50)!;
    expect([two.until, named(two.swaps(wren))]).toEqual([NOW + 90, ['Ember']]);
    expect(dualsOf(p, ME, NOW + 90)!.past(kai)).toHaveLength(1);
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
    expect(d.with(d.live[0], wren)).toEqual([{ end: { id: ember, now: [ember] }, since: DEC1 }]);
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
    // each since when they have been alternates: Ember through both rows, Kai from now
    expect(d.with(d.live[0], wren).map((w) => [nameOf(w.end.id), w.since])).toEqual([['Ember', DAY0], ['Kai', NOW]]);
    expect([d.past(wren), d.past(ember)]).toEqual([[], []]); // nobody stopped being their alternate
    const old = (JSON.parse(r.projection()) as Projection).rows.relationship[rowId(1)].fields;
    expect([old.until_at, (old.ends as unknown[]).length]).toEqual([NOW, 2]); // its own ends are untouched
  });

  it('a replacement keeps the condition and every explicit clear, and the preview reads the same row (R2d2b r2)', () => {
    const condition = { present: { who: { member: wren } } };
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0, condition, see: null, see_messages: null, one_shown: 'off' })]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    const d = draft({ from, ends: [wren, ember, kai] });
    const ops = writeDual(writer(true), d);
    const fresh = ops[1].payload;
    expect(fresh).toMatchObject({ condition, see: null, see_messages: null, one_shown: 'off' });
    expect('see' in fresh && 'see_messages' in fresh).toBe(true); // a clear stays a clear, never "follows the type"
    // a row that never overrode anything follows the type in its replacement too: no clear made up
    const plain = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0 })]);
    const plainFrom = dualsOf(JSON.parse(plain.projection()) as Projection, ME, NOW)!.live;
    const plainNew = writeDual(writer(true), draft({ from: plainFrom, ends: [wren, ember, kai] }))[1].payload;
    expect(['see', 'act', 'see_messages', 'one_shown', 'present', 'condition'].filter((k) => k in plainNew)).toEqual([]);
    // what "What this dual does" reads is the row Save writes, field for field
    const { row } = proposedDual(JSON.parse(r.projection()) as Projection, ME, d);
    const { form: _form, ...written } = fresh;
    expect(row.fields).toEqual(written);
    apply(r, ops);
  });

  it('a change to a combined dual covers every row, and taking it back takes them all', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember]), dualRow(2, [ember, ash])]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    const ops = writeDual(writer(true), draft({ from, ends: [ember, wren] }));
    expect(ops.slice(0, 2).map((o) => [o.entity_id, o.payload])).toEqual([[rowId(1), { until_at: NOW }], [rowId(2), { until_at: NOW }]]);
    const d = apply(r, ops)!;
    expect(d.live).toHaveLength(1);
    expect(named(d.live[0].members)).toEqual(['Ember', 'Wren']);
    // Ash was taken out: under Ended on their page, with nothing to bring back while it went on
    expect(d.past(ash).map((p) => [p.who.map((w) => nameOf(w.end.id)), p.until, p.wentOn])).toEqual([[['Wren', 'Ember'], NOW, true]]);
    expect(d.before(d.live[0]).map((b) => b.rows.map((x) => x.id).sort())).toEqual([[rowId(1), rowId(2)]]);
    const back = apply(r, removeDual(writer(true), d.live[0], d.before(d.live[0])), NOW + 10)!;
    expect([back.live.map((x) => x.rows.map((y) => y.id)), back.ended]).toEqual([[[rowId(1), rowId(2)]], []]);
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
    expect([d.live, list(d).length, d.past(ember).map((x) => [x.until, x.who[0].since, x.wentOn])]).toEqual([[], 6, [[DEC1, DAY0, false]]]);
    const back = apply(r, reviveDual(writer(true), d.past(ember)[0].dual!), NOW + 10)!;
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
    expect([shareOne(projected(sub(G, wren)), ME, [wren, ember]), shareOne(projected([...sub(G, wren), [DAY0 + 3, 'pref.set', rowId(802), { device: '', key: `member_subsystem:${ember}`, value: G }]]), ME, [wren, ember])]).toEqual([false, true]);
    expect(offer([...sub(G, wren), inside(G, kai), inside(G, ember)], [wren, ember, kai])).toMatchObject({ members: [ember], blocked: [kai] });
  });

  it('says it plainly', () => {
    expect(sharesText(['San Tiago'], 'Foxglove')).toBe("San Tiago shares Foxglove's subsystem");
    expect(sharesText(['San Tiago', 'Kai'], 'Foxglove')).toBe("San Tiago and Kai share Foxglove's subsystem");
    expect(replaceText(['A', 'B', 'C'], null)).toBe('The dual as it was ends now, and one with A, B and C starts. The old one stays in their records.');
  });
});

// The steps of each finding of the review of round 1 (identity-d1b-astra.md), through the real core.
describe('round 2: the rows are the record', () => {
  let n = 0;
  const writer = () => ({ account: ME, template: core.dualTemplate(ME), hasType: true, newId: () => `0192f8c2-0000-7000-a000-${(++n).toString(16).padStart(12, '0')}` });
  const apply = (r: WebReplica, ops: DualOp[], at = NOW) => {
    r.createBatch(JSON.stringify(ops), JSON.stringify({ now: at, tz_offset_min: 0 }));
    return dualsOf(JSON.parse(r.projection()) as Projection, ME, at + 1);
  };
  const ids = (d: Dual) => d.rows.map((x) => x.id).sort();
  const draft = (d: Partial<Draft>): Draft => ({ from: [], ends: [], since: null, at: NOW, share: null, ...d });

  it('removing a mistaken join removes only its own row; the two it joined come back where asked', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0 }), dualRow(2, [ash, kai], { since_at: DAY0 })]);
    const from = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW - 10)!.live;
    const joined = apply(r, writeDual(writer(), draft({ from, ends: [wren, ember, ash, kai], at: NOW - 5 })), NOW - 5)!;
    const [mistake] = joined.live;
    const before = joined.before(mistake);
    expect(before.map(ids)).toEqual([[rowId(1)], [rowId(2)]]); // each its own: they share nobody
    const ops = removeDual(writer(), mistake, [before[0]]);
    expect(ops.map((o) => [o.kind, o.entity_id, o.payload])).toEqual([['relationship.delete', mistake.rows[0].id, {}], ['relationship.set', rowId(1), { until_at: null }]]);
    const after = apply(r, ops)!;
    expect(after.live.map(ids)).toEqual([[rowId(1)]]);
    expect(after.ended.map(ids)).toEqual([[rowId(2)]]); // unticked: still there to bring back
    expect(after.past(ash).map((p) => [named(p.who.map((w) => w.end.id)), p.wentOn])).toEqual([[['Kai'], false]]);
  });

  it('a write checks the rows on screen against the latest: ended, changed or deleted elsewhere is refused', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0 })]);
    const seen = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!;
    const [shown] = seen.live;
    expect(changedSince(seen, [shown], [wren, ember])).toBeNull();
    const ended = apply(r, endDual(writer(), shown, NOW - DAY), NOW)!; // on another device
    expect(changedSince(ended, [shown])).toBe(CHANGED);
    // the ended one, revived and joined elsewhere meanwhile, can't come back from an old menu
    const [over] = ended.ended;
    expect(changedSince(ended, [over])).toBeNull();
    const later = apply(r, [...reviveDual(writer(), over)], NOW + 1)!;
    expect(changedSince(later, [over])).toBe(CHANGED);
    // a new dual for someone who got one meanwhile
    expect(changedSince(later, [], [wren, kai])).toBe(CHANGED);
    expect(changedSince(null, [shown])).toBe(CHANGED);
  });

  it('bringing back is refused while a dual in force holds one of its members', () => {
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0, until_at: DEC1 }), dualRow(2, [wren, ash], { since_at: DEC1 + DAY })]);
    const d = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!;
    const [past] = d.past(ember);
    expect(past.wentOn).toBe(false);
    expect(blockedBy(d, [past.dual!], null, null, nameOf)).toBe('Wren already has a dual with Ash. End that one first.');
    expect(blockedBy(d, [past.dual!], null, d.live[0], nameOf)).toBeNull(); // the one in the way is the one going
  });

  it('a resting end is kept: both stored ends stay in the dual and in its replacement', () => {
    const remaps = [{ at: DEC1, changes: [{ from: ['wren' as const], to: ['kai' as const], mode: 'replaced' }] }];
    const r = replicaOf([...typeOps(), dualRow(1, [wren, kai], { since_at: DAY0 })], remaps);
    const d = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!;
    const [rests] = d.of(kai);
    expect(rests.ends).toEqual([{ id: wren, now: [kai], twin: true }, { id: kai, now: [kai] }]);
    expect(d.with(rests, kai).map((w) => [w.end.id, w.since])).toEqual([[wren, DAY0]]); // named as recorded, never nobody
    const ops = writeDual(writer(), draft({ from: [rests], ends: [kai, wren, ash] }));
    expect(ops.at(-1)!.payload.ends).toEqual([kai, wren, ash].map((id) => ({ role: 'peer', kind: 'member', id })));
  });

  it('rows that ended together are one entry, and come back together', () => {
    const T = DEC1, T2 = DEC1 + 5 * DAY;
    const r = replicaOf([...typeOps(), dualRow(1, [wren, ember], { since_at: DAY0, until_at: T }),
      dualRow(2, [wren, ember, ash], { since_at: T, supersedes: rowId(1) }), dualRow(3, [wren, ember, kai], { since_at: T, supersedes: rowId(1) })]);
    const live = dualsOf(JSON.parse(r.projection()) as Projection, ME, NOW)!.live;
    expect(live.map(ids)).toEqual([[rowId(2), rowId(3)]]);
    const d = apply(r, endDual(writer(), live[0], T2))!;
    expect(d.ended.map(ids)).toEqual([[rowId(2), rowId(3)], [rowId(1)]]);
    expect(d.past(wren).map((p) => [named(p.who.map((w) => w.end.id)), p.until])).toEqual([[['Ember', 'Ash', 'Kai'], T2]]); // one end, not two
    const [onAsh] = d.past(ash);
    expect(onAsh.who.map((w) => [nameOf(w.end.id), w.since])).toEqual([['Wren', T], ['Ember', T], ['Kai', T]]);
    expect(reviveDual(writer(), onAsh.dual!).map((o) => o.entity_id).sort()).toEqual([rowId(2), rowId(3)]);
  });

  it('a profile dates each alternate by their own rows, and keeps whoever was taken out', () => {
    const D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY;
    const d = bind([dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }), dualRow(2, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember], { since_at: D10, supersedes: rowId(2) })]);
    const dates = (id: string) => d.of(id).flatMap((x) => d.with(x, id).map((w) => [nameOf(w.end.id), w.since]));
    const ended = (id: string) => d.past(id).map((p) => [p.who.map((w) => [nameOf(w.end.id), w.since]), p.until, p.wentOn]);
    expect(dates(wren)).toEqual([['Ember', DEC1]]);
    expect(ended(wren)).toEqual([[[['Kai', D8]], D10, true]]);
    expect([dates(kai), ended(kai)]).toEqual([[], [[[['Wren', D8], ['Ember', D8]], D10, true]]]);
    // while Kai was there: Ember since the 1st, Kai since the 8th
    const mid = bind([dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }), dualRow(2, [wren, ember, kai], { since_at: D8, supersedes: rowId(1) })]);
    expect(mid.with(mid.of(wren)[0], wren).map((w) => w.since)).toEqual([DEC1, D8]);
    expect(mid.with(mid.of(kai)[0], kai).map((w) => w.since)).toEqual([D8, D8]);
  });

  it('consolidating combined rows keeps their continuous start date, and an earlier separate interval stays separate', () => {
    const { kit } = who;
    const D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY, D12 = DEC1 + 11 * DAY;
    const base: Op[] = [
      dualRow(10, [ash, kai], { since_at: DAY0, until_at: DAY0 + 2 * DAY }),
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, ash], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
    ];
    // ended combined rows directly, with an older separate interval for Ash and Kai
    const endedDirect = bind(base);
    expect(endedDirect.past(ash).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since])])).toEqual([
      [D10, [['Wren', D8], ['Ember', D8], ['Kai', D8]]],
      [DAY0 + 2 * DAY, [['Kai', DAY0]]],
    ]);
    // consolidated on Dec 10 with Kit: Ash and Kai still start on Dec 8, Kit on Dec 10
    const consolidated = bind([
      ...base,
      dualRow(4, [wren, ember, ash, kai, kit], { since_at: D10, supersedes: rowId(2) }),
    ]);
    expect(consolidated.with(consolidated.of(ash)[0], ash).map((w) => [nameOf(w.end.id), w.since])).toEqual([
      ['Wren', D8], ['Ember', D8], ['Kai', D8], ['Kit', D10],
    ]);
    // ended on Dec 12: keeps Dec 8 for Wren, Ember, Kai, Dec 10 for Kit, plus the older Dec-era interval
    const endedAll = bind([
      ...base,
      dualRow(4, [wren, ember, ash, kai, kit], { since_at: D10, until_at: D12, supersedes: rowId(2) }),
    ]);
    expect(endedAll.past(ash).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since])])).toEqual([
      [D12, [['Wren', D8], ['Ember', D8], ['Kai', D8], ['Kit', D10]]],
      [DAY0 + 2 * DAY, [['Kai', DAY0]]],
    ]);
  });

  it('when a later dual ends, an earlier removed-person entry becomes actionable again', () => {
    const D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY, D12 = DEC1 + 11 * DAY;
    const endedLater = bind([
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember], { since_at: D10, until_at: D12, supersedes: rowId(2) }),
    ]);
    expect(endedLater.past(kai).map((p) => [p.until, p.wentOn])).toEqual([[D10, false]]);
    expect(endedLater.past(wren).map((p) => [p.until, p.who.map((w) => nameOf(w.end.id)), p.wentOn])).toEqual([
      [D12, ['Ember'], false],
      [D10, ['Kai'], false],
    ]);
    // if a live successor continues from that ended one, it still wentOn
    const stillGoing = bind([
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember], { since_at: D10, until_at: D12 - DAY, supersedes: rowId(2) }),
      dualRow(4, [wren, ember, ash], { since_at: D12 - DAY, supersedes: rowId(3) }),
    ]);
    expect(stillGoing.past(kai).map((p) => [p.until, p.wentOn])).toEqual([[D10, true]]);
  });

  it('keeps joined pair history when combined rows end separately, without widening stored row sets', () => {
    const D2 = DEC1 + DAY, D4 = DEC1 + 3 * DAY, D5 = DEC1 + 4 * DAY, D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY, D12 = DEC1 + 11 * DAY;
    // three staggered rows: A/B Dec 1-5, A/C Dec 2-10, B/C Dec 4-8
    const staggered = bind([
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D5 }),
      dualRow(2, [wren, kai], { since_at: D2, until_at: D10 }),
      dualRow(3, [ember, kai], { since_at: D4, until_at: D8 }),
    ]);
    expect(staggered.past(wren).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D10, [['Kai', D2]], [rowId(2)]],
      [D8, [['Ember', DEC1]], null],
    ]);
    expect(staggered.past(ember).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D8, [['Wren', DEC1], ['Kai', D2]], [rowId(3)]],
    ]);
    expect(staggered.past(kai).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D10, [['Wren', D2]], [rowId(2)]],
      [D8, [['Ember', D2]], [rowId(3)]],
    ]);

    // combined A/B/C (ended Dec 10) and A/B/D (ended Dec 12): C/D Dec 8-10 is kept on both profiles,
    // while each entry's modifiable row set stays limited to its own ended row
    const forked = bind([
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, ash], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember, kai], { since_at: D8, until_at: D12, supersedes: rowId(1) }),
    ]);
    expect(forked.past(ash).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D10, [['Wren', D8], ['Ember', D8], ['Kai', D8]], [rowId(2)]],
    ]);
    expect(forked.past(kai).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D12, [['Wren', D8], ['Ember', D8]], [rowId(3)]],
      [D10, [['Ash', D8]], null],
    ]);
    expect(forked.past(wren).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D12, [['Ember', DEC1], ['Kai', D8]], [rowId(3)]],
      [D10, [['Ash', D8]], [rowId(2)]],
    ]);

    // Remove and Bring it back stay scoped to that entry's exact stored row set
    expect(removeDual(writer(), staggered.past(ember)[0].dual!).map((o) => [o.kind, o.entity_id])).toEqual([['relationship.delete', rowId(3)]]);
    expect(reviveDual(writer(), forked.past(ash)[0].dual!).map((o) => [o.kind, o.entity_id])).toEqual([['relationship.set', rowId(2)]]);

    // when the second combined branch is still live, the ended one still keeps the C/D interval
    const forkedLive = bind([
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, ash], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember, kai], { since_at: D8, supersedes: rowId(1) }),
    ]);
    expect(forkedLive.past(ash).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D10, [['Wren', D8], ['Ember', D8], ['Kai', D8]], [rowId(2)]],
    ]);
    expect(forkedLive.past(kai).map((p) => [p.until, p.who.map((w) => [nameOf(w.end.id), w.since]), p.dual?.rows.map((r) => r.id) ?? null])).toEqual([
      [D10, [['Ash', D8]], null],
    ]);
  });

  it('never fewer than two ends, and Select and search count everyone', () => {
    expect(() => writeDual(writer(), draft({ ends: [wren] }))).toThrow('Pick at least one alternate.');
    vi.useFakeTimers({ now: NOW });
    const p = projected([...typeOps(), dualRow(1, [wren, ember])]);
    expect([counts(p, ME).all, counts(p, ME, true).all]).toEqual([5, 6]);
    vi.useRealTimers();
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
const READS = /['"]relation['"]\s*\+\s*['"]ship['"]|\bidentityShown\(|\bhidden_(lists|fronts)\b|\brows\.relationship\b|\brelationship, pref\b|['"`]relationship['"`]|===? ['"`]dual['"`]/;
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
  for (const bad of ["'relation' + 'ship'", 'core.identityShown(x)', 'p.rows.relationship ?? {}', "p.rows['relationship']", 'shown.hidden_lists', "t.template === 'dual'"]) expect(READS.test(bad), bad).toBe(true);
});
