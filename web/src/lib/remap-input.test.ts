// What the preview is asked with (IDENTITY §4.6), from a projection shaped like the replica's.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, expect, it } from 'vitest';
import { core, loadCore } from './core';
import type { Draft } from './remap';
import { previewBase, previewInput, recordedFronts, switchesByMember, type Preview } from './remap-input';
import { holders, insideOf, wordsFor } from './remap-words';
import type { Projection } from './sync/client';

beforeAll(async () => { await loadCore(readFileSync(fileURLToPath(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url)))); });

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const member = (name: string, more: Record<string, unknown> = {}) => row({ name, color: '#C0694E', ...more });
const inGroup = (g: string, m: string) => `${g}|${JSON.stringify({ member_id: m })}`;
const entry = (id: string) => ({ subject_type: 'member' as const, subject_id: id, level: 'front' as const, is_primary: false });
const saved = (id: string, at: number, kind: string, ids: string[], retracted = false) =>
  ({ id, kind, occurred_at: at, entries: ids.map(entry), resulting_front: [], note: null, retracted, amended: false, device_id: 'd' });

const projection = {
  rows: {
    member: {
      wren: member('Wren', { visibility: { mode: 'private' }, handles: ['wren'] }), ember: member('Ember'), kai: member('Kai'), moss: member('Moss'),
      fox: member('Foxglove'), tia: member('San Tiago'), theirs: member('Sam', { created_by_account_id: 'other' }), old: member('Old Oak', { archived_at: 5 }),
    },
    member_group: { 'g-fox': row({ name: 'Garden', kind: 'subsystem' }) },
    pref: {
      'me||member_subsystem:fox': row({ value: 'g-fox' }), '||member_subsystem:tia': row({ value: 'g-fox' }), 'me||autoproxy:c-in': row({ value: { mode: 'member', member: 'wren' } }),
      'me||notify_member:wren': row({ value: { mentions: 'always', dms: 'never' } }), 'other||member_subsystem:kai': row({ value: 'g-fox' }), 'me|phone|member_subsystem:kai': row({ value: 'g-fox' }),
    },
    space: { in: row({ kind: 'internal', name: 'Home' }), dm: row({ kind: 'dm', name: '' }) },
    channel: {
      'c-in': row({ space_id: 'in', kind: 'member_dm', name: 'Night crew', member_ids: ['wren', 'moss'] }),
      'c-dm': row({ space_id: 'dm', kind: 'member_dm', name: 'private', member_ids: ['wren', 'theirs'] }),
      'c-text': row({ space_id: 'in', kind: 'text', name: 'general' }),
    },
    relationship_type: { t: row({ name: 'Friend', is_symmetric: 1 }) },
    relationship: { r: row({ from_member_id: 'wren', to_kind: 'member', to_id: 'moss', type_id: 't' }), x: row({ from_member_id: 'wren', to_kind: 'external', to_label: 'Ash', type_id: 't' }) },
    member_list: { l: row({ name: 'Favourites' }) },
    message: { m: row({ poll: { options: [{ id: 'a', text: 'A' }, { id: 'b', text: 'B' }], multiple: false } }) },
    poll_vote: { 'm|wren': row({ choices: ['a'] }), 'm|kai': row({ choices: [] }) },
  },
  sets: {
    group_membership: { [inGroup('g-fox', 'kai')]: true, [inGroup('g-fox', 'moss')]: false },
    member_list_item: { [inGroup('l', 'wren')]: true },
    reaction: { [`m|${JSON.stringify({ target_id: 'm', emoji: '🙂', member_id: 'wren' })}`]: true },
  },
  fronts: { me: { current: [entry('wren')], intervals: [], switches: [saved('s1', 50, 'switch', ['wren']), saved('s2', 150, 'switch', ['wren', 'kai']), saved('s3', 160, 'add', ['wren']), saved('s4', 170, 'remove', ['wren']), saved('s5', 180, 'switch', ['wren'], true)] } },
  opaque: 0,
} as unknown as Projection;

const switches = switchesByMember(recordedFronts(projection, 'me', () => null));

it('finds the switches that name a member, and the ones Trash would move', () => {
  expect(switches).toEqual({
    wren: [{ id: 's1', front: null, at: 50 }, { id: 's2', front: null, at: 150 }, { id: 's3', front: null, at: 160 }],
    kai: [{ id: 's2', front: null, at: 150 }],
  });
  const named = { ...projection, front_systems: { me: { system: { layers: {}, fronts: { body: {}, side: {} } } } } } as unknown as Projection;
  const read = recordedFronts(named, 'me', (front) => ({ saved: { switches: front === 'side' ? [saved('s9', 9, 'switch', ['kai'])] : [] } }) as never);
  expect(switchesByMember(read)).toEqual({ kai: [{ id: 's9', front: 'side', at: 9 }] });
});

it('knows who is inside, and who else holds them', () => {
  expect(insideOf(projection, 'me', 'fox')).toEqual([{ id: 'kai', also: ['tia'] }]);
  expect(holders(projection, 'me')).toEqual([{ id: 'fox', count: 1 }, { id: 'tia', count: 1 }]);
});

it('asks core with this device’s copy, and reads the answer in its names', () => {
  const base = previewBase(projection, 'me', [], switches, 300);
  const draft: Draft = { scope: 'partial', root: null, effective_at: 100, until_at: null, new_members: [],
    entries: [{ id: 'e', from: ['wren'], to: ['ember'], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }] };
  const p = core.remapPreview(previewInput(base, 'rm', draft, { archive: {} }, false)) as unknown as Preview;
  expect(p.settled).toBe(true);
  expect(p.members[0].archive).toEqual([{ member: 'wren', ticked: true, beyond_us: false }]);
  expect(p.gains.map((g) => [g.what, g.id])).toEqual([['chat', 'c-in'], ['private_chat', 'c-dm'], ['relation', 'r'], ['list', 'l'], ['sticky', 'autoproxy:c-in'], ['notify_rule', 'wren']]);
  expect(p.past_switches).toEqual([{ entry: 'e', member: 'wren', heirs: ['ember'], count: 2, first: 150, last: 160 }]);
  expect(p.handles).toEqual([{ entry: 'e', member: 'wren', handles: ['wren'], choice: 'keep' }]);
  expect(p.converging[0]).toMatchObject({ heir: 'ember', polls: 1, reactions: 1 });
  expect(p.fronting).toEqual(['wren']);
  // the person's own tick goes back in
  const kept = core.remapPreview(previewInput(base, 'rm', draft, { archive: { wren: false } }, false)) as unknown as Preview;
  expect(kept.members[0].archive[0].ticked).toBe(false);
  const w = wordsFor(projection, 'me', new Map(), [], new Map([['theirs', { id: 'theirs', name: 'Sam' } as never]]), () => undefined);
  expect([w.chat('c-in'), w.chat('c-dm'), w.relation('r')]).toEqual(['Night crew', 'Sam', { type: 'Friend', ends: ['wren', 'moss'] }]);
});

it('names a shared subsystem by its holders', () => {
  const draft: Draft = { scope: 'local', root: 'fox', effective_at: 100, until_at: null, new_members: [],
    entries: [{ id: 'e', from: ['kai'], to: ['ember'], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }] };
  const p = core.remapPreview(previewInput(previewBase(projection, 'me', [], {}, 300), 'rm', draft, { archive: {} }, false)) as unknown as Preview;
  expect(p.conflicts).toEqual([{ kind: 'also_inside', entry: 'e', member: 'kai', container: 'tia' }]);
  const w = wordsFor(projection, 'me', new Map(), [], new Map(), () => undefined);
  expect(p.losses.filter((l) => l.what === 'contains').map((l) => w.holder(l.id)).sort()).toEqual(['fox', 'tia']);
});

it('hides a hidden chat’s title behind who is in it', () => {
  const away = { ...projection, fronts: { me: { current: [entry('ember')], intervals: [], switches: [] } } } as unknown as Projection;
  const w = wordsFor(away, 'me', new Map(), [], new Map(), () => undefined);
  expect([w.chat('c-in'), w.chat('c-dm')]).toEqual(['A chat with Wren and Moss', 'A chat with Wren']);
});

it('asks core about the maintainer only beside an ended entry', () => {
  const base = previewBase(projection, 'me', [], switches, 300);
  const draft = (mode: 'ended' | 'dormant', maintainer?: string | null): Draft => ({ scope: 'partial', root: null, effective_at: 100, until_at: null, new_members: [], maintainer,
    entries: [{ id: 'e', from: ['wren'], to: [], mode, past: 'keep', counts: 'merged', handles: 'keep' }] });
  const ask = (d: Draft) => previewInput(base, 'rm', d, { archive: {} }, false);
  const fates = (d: Draft) => (core.remapPreview(ask(d)) as unknown as Preview).dangling.filter((x) => x.id === 'c-dm').map((x) => x.fate);
  expect(fates(draft('ended', 'ember'))).toEqual(['maintainer']);
  expect(fates(draft('ended'))).toEqual(['no_longer_present']);
  for (const d of [draft('ended'), draft('ended', null), draft('dormant', 'ember')]) expect(ask(d).remap).not.toHaveProperty('maintainer');
});
