// What a relationship's "More" writes, against the real core: each batch is made by a replica, which
// refuses a payload the server would, and read back from its projection (IDENTITY §5.5, D-537).
import { readFileSync } from 'node:fs';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { previewRelation } from './identity-device';
import { emptyDraft } from './journal-draft';
import { postPayload } from './journal-composer.svelte';
import {
  changesOf, choiceOf, conditionProblem, draftOf, options, proposed, readCondition, recordChange, sameRow, updateInPlace, valueOf, writeCondition,
  type Draft, type Fields, type RelationOp, type StoredRow,
} from './relation-edit';
import { previewWords } from './relation-words';
import { accountOps, DAY, DEC1, ME, NOW, who, type Op } from './testing/lineage-fixture';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const uuid = (n: number) => `0192f8c2-0000-7000-a000-${n.toString(16).padStart(12, '0')}`;
const TYPE = uuid(1), ROW = uuid(2);
const { wren, ember, kai } = who;
const pair: Fields = { from_member_id: wren, to_kind: 'member', to_id: ember, to_label: null, type_id: TYPE, note: 'old friends', visibility: { mode: 'private' } };
const V2 = ['ends', 'since_at', 'until_at', 'certain', 'condition', 'directional', 'see', 'act', 'present', 'see_messages', 'form', 'time_rules'];

/** An account with a "Guide" type that sees, and one relationship of it. */
function account(row: object = {}, type: object = { see: 'forward' }, more: Op[] = []) {
  const replica = new WebReplica('fixture', 1);
  const ops = JSON.parse(accountOps([], [
    [DEC1 - DAY, 'reltype.set', TYPE, { name: 'Guide', inverse_name: 'Guided', is_symmetric: false }], [DEC1 - DAY + 1, 'reltype.set', TYPE, type],
    [DEC1, 'relationship.set', ROW, pair], ...(Object.keys(row).length ? [[DEC1 + 1, 'relationship.set', ROW, row] as Op] : []), ...more,
  ])) as { payload: Fields; v: number }[];
  for (const o of ops) if (Object.keys(o.payload).some((k) => V2.includes(k))) o.v = JSON.stringify(o.payload).includes('"inherit"') ? 3 : 2;
  replica.absorb(JSON.stringify(ops), '[]');
  let n = 100;
  const p = () => JSON.parse(replica.projection()) as Projection;
  const stored = (id = ROW): StoredRow => ({ id, fields: p().rows.relationship[id].fields });
  const write = (ops: RelationOp[]) => replica.createBatch(JSON.stringify(ops), JSON.stringify({ now: NOW, tz_offset_min: 0 }));
  return { p, stored, write, w: { account: ME, newId: () => uuid(n++) } };
}
const edit = (row: StoredRow, patch: Partial<Draft>): Fields => { const d = draftOf(row, ME); return changesOf(row, { ...d, ...patch }, ME); };

it('reads and writes the conditions the sheet can show, and keeps the others whole', () => {
  const here = { present: { who: { member: wren } } };
  const hours = { time: { from: '22:00', to: '06:00', days: [5, 6], zone: 'system' } };
  const group = { present: { who: { group: 'g' }, front: 'f', layers: ['front', 'cocon'] } };
  for (const c of [null, here, hours, group, { all: [here, hours] }, { time: { from: '09:00', to: '17:00', zone: 'system' } }])
    expect(writeCondition(readCondition(c, ME), ME)).toEqual(c);
  for (const c of [true, { not: here }, { any: [here] }, { all: [here, { not: here }] }, { present: { who: 'anyone' } }, { all: [] },
    { present: { who: { member: wren }, layers: [] } }, { time: { from: '09:00', to: '17:00', zone: 'system', days: [] } }]) {
    expect(readCondition(c, ME)).toEqual({ clauses: [], other: c });
    expect(writeCondition(readCondition(c, ME), ME)).toEqual(c);
  }
  expect(conditionProblem({ clauses: [{ kind: 'here', who: '', front: ME, layers: [] }] })).toBe('Choose who has to be here.');
  expect(conditionProblem({ clauses: [{ kind: 'hours', from: '', to: '09:00', days: [1] }] })).toBe('Choose both times.');
  expect(conditionProblem({ clauses: [{ kind: 'hours', from: '08:00', to: '09:00', days: [] }] })).toBe('Choose at least one day.');
});

it('names every state of an override, and an untouched one is never written', () => {
  const states: [unknown, string][] = [[undefined, 'inherit'], ['inherit', 'inherit'], [null, 'defer'], ['off', 'off'], [false, 'off'], ['forward', 'forward'], ['back', 'back'], ['both', 'both'], [true, 'both'],
    [{ forward: false, back: false }, 'off'], [{ forward: true, back: null }, 'forward'], [{ forward: true }, 'mixed'], [{ forward: true, back: false }, 'mixed'], [{ scopes: ['lists'] }, 'own']];
  for (const [value, choice] of states) expect(choiceOf(value), JSON.stringify(value)).toBe(choice);
  expect(options('Guide', 'direction', { from: 'Wren', to: 'Ember' }, 'inherit').map((o) => o.label))
    .toEqual(['Follows "Guide"', 'Clear (defer to lower priority)', 'Off', 'Wren → Ember', 'Ember → Wren', 'Both ways']);
  expect(options('Dual', 'direction', null, 'inherit').map((o) => o.label)).toEqual(['Follows "Dual"', 'Clear (defer to lower priority)', 'Off', 'Both ways']);
  expect([valueOf('off', 'together'), valueOf('both', 'together'), valueOf('defer', 'together')]).toEqual([false, true, null]);

  const { stored } = account({ see: { forward: true, back: false }, act: null, present: { mentions: 'both' } });
  expect(edit(stored(), {})).toEqual({});
  const row = stored();
  expect(edit(row, { overrides: { ...draftOf(row, ME).overrides, see: 'inherit' } })).toEqual({ see: 'inherit' });
  expect(edit(row, { overrides: { ...draftOf(row, ME).overrides, act: 'off' } })).toEqual({ act: 'off' });
  // a purpose map replaces the stored one whole, so it names each purpose; none of its own is no override
  expect(edit(row, { overrides: { ...draftOf(row, ME).overrides, present: { mentions: 'both', reading: null } } }))
    .toEqual({ present: { access: 'inherit', mentions: 'both', reading: null, chat_alerts: 'inherit', authorship: 'inherit' } });
  expect(edit(row, { overrides: { ...draftOf(row, ME).overrides, present: { mentions: 'inherit' } } })).toEqual({ present: 'inherit' });
});

it('updates in place: the four states stay apart after a round trip through core', () => {
  const a = account({ see: 'off', act: 'both' });
  const before = a.stored();
  a.write(updateInPlace(a.w, before, edit(before, { certain: false, overrides: { see: 'inherit', act: null, see_messages: 'off', listed: 'back' } })));
  const after = a.stored();
  expect(Object.keys(a.p().rows.relationship)).toEqual([ROW]);
  expect([choiceOf(after.fields.see), choiceOf(after.fields.act), choiceOf(after.fields.see_messages), choiceOf(after.fields.listed), choiceOf(after.fields.posts)])
    .toEqual(['inherit', 'defer', 'off', 'back', 'inherit']);
  expect([after.fields.certain, after.fields.note]).toEqual([false, 'old friends']);
  expect(sameRow(before, after)).toBe(false);
  expect(sameRow(after, a.stored())).toBe(true);
});

it('records a change from now: the old row ends, the new one keeps the rest and its v1 form', () => {
  const a = account({ act: null, see: 'off', until_at: NOW + DAY });
  const before = a.stored();
  const condition = { present: { who: { member: kai } } };
  const ops = recordChange(a.w, before, { ...edit(before, { condition: readCondition(condition, ME) }), see: 'inherit' }, NOW, { text: ' Wren and Ember changed. ', authors: [wren], audience: { mode: 'private' } });
  a.write(ops);
  const rows = a.p().rows.relationship;
  const [id] = Object.keys(rows).filter((k) => k !== ROW);
  expect(rows[ROW].fields.until_at).toBe(NOW);
  expect(rows[ROW].fields.condition ?? null).toBeNull();
  expect(rows[id].fields).toMatchObject({ from_member_id: wren, to_id: ember, type_id: TYPE, note: 'old friends', since_at: NOW, until_at: NOW + DAY, supersedes: ROW, condition, act: null });
  expect('see' in rows[id].fields).toBe(false); // a fresh row follows its type by saying nothing
  // the note is what the Journal's own composer would send
  const note = ops.at(-1)!;
  const { text, ...rest } = postPayload({ ...emptyDraft() }, [wren], null, { text: '', entities: [] }, [], null);
  expect(text).toBe('');
  expect([note.kind, note.payload]).toEqual(['post.create', { ...rest, text: 'Wren and Ember changed.' }]);
});

it('a recorded change keeps every explicit clear (null) on the successor, as Android and the dual do (R2e2b parity)', () => {
  // stored clears, one changed to "follows the type" and one set to a clear in the sheet
  const a = account({ see: null, act: null, inseparable: null, one_shown: null, posts: 'off' });
  const before = a.stored();
  const ops = recordChange(a.w, before, { act: 'inherit', listed: null }, NOW, null);
  a.write(ops);
  const rows = a.p().rows.relationship;
  const [id] = Object.keys(rows).filter((k) => k !== ROW);
  const fields = rows[id].fields;
  for (const k of ['see', 'inseparable', 'one_shown', 'listed']) expect([k, k in fields, fields[k]]).toEqual([k, true, null]);
  expect(fields.posts).toBe('off');
  expect('act' in fields).toBe(false); // "follows the type" on a fresh row says nothing
});

it('a v2-only row stays one marked patch', () => {
  const { w } = account();
  const ends = [{ role: 'from', kind: 'member', id: wren }, { role: 'to', kind: 'group', id: uuid(9) }];
  const ops = recordChange(w, { id: ROW, fields: { form: 'v2', type_id: TYPE, ends, visibility: { mode: 'private' } } }, { certain: false }, NOW, null);
  expect(ops.map((o) => o.payload)).toEqual([{ until_at: NOW }, { form: 'v2', type_id: TYPE, ends, visibility: { mode: 'private' }, certain: false, since_at: NOW, supersedes: ROW }]);
});

it('previews the row as core reads it once saved, warnings included', () => {
  const a = account({}, { see: 'forward' });
  const words = previewWords(a.p(), ME);
  const row = a.stored();
  const ask = (changes: Fields, fresh = false) => previewRelation(a.p(), ME, proposed(row, changes, fresh), words, null, NOW);
  expect(ask({}).sentences).toEqual(["Wren sees Ember's private chats while Wren is here."]);
  expect(ask({})).toMatchObject({ gains: [], losses: [], incomplete_warning: null });
  expect(ask({ see: 'off' }).sentences[0]).toMatch(/^Name only\./);
  expect(ask({ see: 'off' }).losses).toHaveLength(1);
  expect(ask({ act: 'forward' }).gains).toHaveLength(1);
  expect(ask({ certain: false }).uncertain_warning).toBe("Marked uncertain, but it still changes who sees and speaks: Wren sees Ember's private chats while Wren is here. Turn off its effects below if you only want a label.");
  // hours can't be checked exactly (D-545): the warning comes from core, with its words
  expect(ask({ condition: { time: { from: '09:00', to: '17:00', zone: 'system' } } }).incomplete_warning).toMatch(/weren't fully checked \(1 relationship\)/);
  a.write(updateInPlace(a.w, row, { act: 'forward' }));
  expect(previewRelation(a.p(), ME, a.stored(), words, null, NOW)).toMatchObject({ gains: [], losses: [], sentences: ask({ act: 'forward' }).sentences });
});

it('a change from now can lose an end an exclusive type already gave to another row', () => {
  const OTHER = uuid(3);
  const a = account({}, { see: 'forward', exclusive: 'from' }, [[DEC1 + 10, 'relationship.set', OTHER, { ...pair, to_id: kai }]]);
  const words = previewWords(a.p(), ME);
  const ask = (fresh: boolean) => previewRelation(a.p(), ME, proposed(a.stored(), { act: 'forward' }, fresh), words, null, NOW);
  expect(ask(false).gains).toHaveLength(1); // the older row keeps Wren
  expect(ask(true).losses.join()).toContain('Ember'); // the fresh one comes after the other
});
