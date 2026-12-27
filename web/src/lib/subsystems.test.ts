import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { Lineage } from './lineage';
import { partsOf } from './member-directory';
import { chatMembers, directParts, expandFront, memberSubsystems, profilePostAuthors, subsystemParts, subsystemPref } from './subsystems';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
// garden (a member) is subsystem g with kai and wren inside; wren is subsystem w with moss inside;
// the Stars group fronts as a unit with fox in it and kai in its nested Inner
const p = {
  opaque: 0, fronts: {},
  rows: {
    member: Object.fromEntries(['garden', 'kai', 'wren', 'moss', 'fox'].map((id) => [id, row({ name: id[0].toUpperCase() + id.slice(1) })])
      .concat([['old', row({ name: 'Old', archived_at: 1 })]])),
    member_group: {
      g: row({ name: 'Garden', kind: 'subsystem' }), w: row({ name: 'Wren', kind: 'subsystem', parent_id: 'g' }),
      s: row({ name: 'Stars', kind: 'subsystem' }), s2: row({ name: 'Inner', kind: 'subsystem', parent_id: 's' }),
    },
    pref: {
      'acct||member_subsystem:garden': row({ value: 'g' }),
      'acct||member_subsystem:wren': row({ value: 'w' }),
      'acct||member_subsystem:fox': row({ value: 's' }),
      '||member_subsystem:fox': row({ value: null }),
      'acct|phone|member_subsystem:kai': row({ value: 's2' }),
    },
  },
  sets: { group_membership: Object.fromEntries([['g', 'kai'], ['g', 'wren'], ['g', 'old'], ['w', 'moss'], ['s', 'fox'], ['s2', 'kai']]
    .map(([g, m]) => [`${g}|${JSON.stringify({ member_id: m })}`, true])) },
} as unknown as Projection;
const e = (type: string, id: string, level: string, primary = false) => ({ subject_type: type, subject_id: id, level, is_primary: primary });

it('reads member subsystem links, a pending clear winning and device prefs ignored', () => {
  expect([...memberSubsystems(p, 'acct')]).toEqual([['garden', 'g'], ['wren', 'w']]);
});

it('a fronting subsystem member brings everyone inside, recursively, at its layer', () => {
  const out = expandFront(p, 'acct', [e('member', 'garden', 'front', true), e('member', 'kai', 'cocon')]);
  expect(out.entries).toEqual([e('member', 'garden', 'front', true), e('member', 'kai', 'cocon'), e('member', 'wren', 'front'), e('member', 'moss', 'front')]);
  expect([...out.via]).toEqual([['wren', 'Garden'], ['moss', 'Wren']]);
});

it('a subsystem group fronting as a unit brings its nested members; nothing else changes', () => {
  expect(expandFront(p, 'acct', [e('group', 's', 'front', true)]).entries.slice(1).map((x) => x.subject_id).sort()).toEqual(['fox', 'kai']);
  expect(expandFront(p, 'acct', [e('member', 'fox', 'front', true)]).entries).toHaveLength(1);
});

it('directParts and profilePostAuthors include only one level down (D-441)', () => {
  // garden -> kai, wren (wren is a nested subsystem with moss inside; old is archived)
  expect([...directParts(p, 'acct', 'garden')].sort()).toEqual(['kai', 'wren']);
  expect([...profilePostAuthors(p, 'acct', 'garden')].sort()).toEqual(['garden', 'kai', 'wren']);
  // wren's own profile includes moss (one level down), not garden
  expect([...directParts(p, 'acct', 'wren')]).toEqual(['moss']);
  expect([...profilePostAuthors(p, 'acct', 'wren')].sort()).toEqual(['moss', 'wren']);
  // non-subsystem member (fox's link was cleared by pending null) includes only itself
  expect([...directParts(p, 'acct', 'fox')]).toEqual([]);
  expect([...profilePostAuthors(p, 'acct', 'fox')]).toEqual(['fox']);
});

it('the pref that links a member now is the unsent one while there is one, with its op', () => {
  const sent = { 'acct||member_subsystem:a': row({ value: 'g', op_id: 'sent' }) };
  const of = (pref: object) => subsystemPref({ rows: { pref } } as unknown as Projection, 'acct', 'a');
  expect(of(sent)).toEqual({ group: 'g', op: 'sent' });
  expect(of({ ...sent, '||member_subsystem:a': row({ value: 'h', op_id: 'unsent' }) })).toEqual({ group: 'h', op: 'unsent' });
  expect(of({ ...sent, '||member_subsystem:a': row({ value: null, op_id: 'unsent' }) })).toBeNull();
  expect(of({ 'other||member_subsystem:a': row({ value: 'g', op_id: 'sent' }), 'acct|phone|member_subsystem:a': row({ value: 'g', op_id: 'sent' }) })).toBeNull();
});

// D-443: "who is directly inside this member" has one answer, subsystemParts; every caller agrees
it('every caller of "who is directly inside" gives the same one-level answer (D-443)', () => {
  const parts = subsystemParts(p, 'acct');
  const inChat = chatMembers(p, 'acct');
  for (const id of ['garden', 'kai', 'wren', 'moss', 'fox', 'old']) {
    const want = [...parts(id)].sort();
    expect([...directParts(p, 'acct', id)].sort(), `directParts ${id}`).toEqual(want);
    expect(partsOf(p, 'acct', id).map((m) => m.id).sort(), `partsOf ${id}`).toEqual(want);
    // a fronting member's first wave, before recursion, is exactly its direct parts
    const front = expandFront(p, 'acct', [e('member', id, 'front', true)]);
    const firstWave = front.entries.slice(1).filter((x) => [...front.via].some(([m, by]) => m === x.subject_id && by === (id[0].toUpperCase() + id.slice(1))));
    if (id !== 'old') expect(firstWave.map((x) => x.subject_id).sort(), `expandFront ${id}`).toEqual(want);
    // a chat holding only this member also holds its parts (and, recursively, theirs)
    for (const part of want) expect(inChat([id]), `chatMembers ${id}`).toContain(part);
  }
});

// D-443: reading the member→subsystem link is where "who is inside" starts; only these may read it
const LINK_READERS: Record<string, string> = {
  'subsystems.ts': 'the choke point (subsystemParts)',
  'subsystem-switches.ts': 'the switches (subsystemPref): the group they are for and the op that says so (§5.6)',
  'member-directory.ts': 'subsystemOf / subsystemOwners: which group a member is; partsOf delegates',
  'remap-input.ts': "hands the links to core's remap preview, which answers who is inside itself",
  'dual-edit.ts': 'offers and writes one subsystem for a dual (D-521), asking subsystemOf',
  'ui/SubsystemSheet.svelte': 'the link editor (D-092)',
  'ui/MemberEditor.svelte': "shows the linked group's name",
};
it('only the listed modules read member_subsystem links (D-443)', () => {
  const root = fileURLToPath(new URL('./', import.meta.url));
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (statSync(path).isDirectory()) { if (name !== 'core' && name !== 'node_modules') walk(path); }
      else if (/\.(ts|svelte)$/.test(name) && !name.endsWith('.test.ts')) files.push(path);
    }
  };
  walk(root);
  const readers = files.filter((f) => /\bmemberSubsystems\(|\bsubsystemPref\(|\bsubsystemOf\(|member_subsystem:/.test(readFileSync(f, 'utf8')))
    .map((f) => f.slice(root.length).replaceAll('\\', '/'));
  expect(readers.filter((f) => !(f in LINK_READERS))).toEqual([]);
  // partsOf must not answer it again
  expect(readFileSync(join(root, 'member-directory.ts'), 'utf8')).toMatch(/export function partsOf[^}]*subsystemParts\(/);
});

// D-521: Foxglove and San Tiago both contain subsystem group `d`, with Ivy inside.
const dualWith = (inside: string[]) => ({
  opaque: 0, fronts: {},
  rows: {
    member: Object.fromEntries([['fox', 'Foxglove'], ['san', 'San Tiago'], ['ivy', 'Ivy']].map(([id, name]) => [id, row({ name })])),
    member_group: { d: row({ name: 'Shared', kind: 'subsystem' }) },
    pref: { 'acct||member_subsystem:fox': row({ value: 'd' }), 'acct||member_subsystem:san': row({ value: 'd' }) },
  },
  sets: { group_membership: Object.fromEntries(inside.map((m) => [`d|${JSON.stringify({ member_id: m })}`, true])) },
}) as unknown as Projection;

it('a group several members contain fronts as a unit without any of them (D-521)', () => {
  // Even when both halves are also listed in the group, the unit brings only Ivy.
  expect(expandFront(dualWith(['ivy', 'fox', 'san']), 'acct', [e('group', 'd', 'front', true)]).entries.slice(1).map((x) => x.subject_id)).toEqual(['ivy']);
});

it('every container of a shared group brings its parts, never the other container (D-521)', () => {
  const dual = dualWith(['ivy']);
  const parts = subsystemParts(dual, 'acct');
  expect(parts('fox')).toEqual(['ivy']);
  expect(parts('san')).toEqual(['ivy']);
  expect(expandFront(dual, 'acct', [e('member', 'san', 'front', true)]).entries.map((x) => x.subject_id)).toEqual(['san', 'ivy']);
  expect(chatMembers(dual, 'acct')(['fox'])).toEqual(['fox', 'ivy']);
  expect(chatMembers(dual, 'acct')(['ivy'])).toEqual(['ivy']);
});

it('chatMembers resolves Current lineage through containers and subsystem parts', () => {
  const subProj = {
    opaque: 0, fronts: {},
    sets: { group_membership: { 'g1|{"member_id":"moss"}': true, 'g2|{"member_id":"moss"}': true } },
    rows: {
      member: Object.fromEntries(['garden', 'grove', 'moss', 'fern', 'gone'].map((id) => [id, row({ id, account_id: 'acct', deleted_at: null, archived_at: null })])),
      member_group: { g1: row({ id: 'g1', account_id: 'acct', kind: 'subsystem' }), g2: row({ id: 'g2', account_id: 'acct', kind: 'subsystem' }) },
      pref: {
        'acct||member_subsystem:garden': row({ account_id: 'acct', key: 'member_subsystem:garden', value: 'g1' }),
        'acct||member_subsystem:gone': row({ account_id: 'acct', key: 'member_subsystem:gone', value: 'g2' }),
      },
      remap: { r1: row({ id: 'r1', account_id: 'acct', effective_at: 100, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000001-0000-00000001' }) },
      remap_entry: {
        'r1|e1': row({ remap_id: 'r1', entry_id: 'e1', position: 0, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e2': row({ remap_id: 'r1', entry_id: 'e2', position: 1, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e3': row({ remap_id: 'r1', entry_id: 'e3', position: 2, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' }),
      },
      remap_member: {
        'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: 'garden', position: 0 }),
        'r1|e1|t0': row({ remap_id: 'r1', entry_id: 'e1', side: 'to', member_id: 'grove', position: 0 }),
        'r1|e2|f0': row({ remap_id: 'r1', entry_id: 'e2', side: 'from', member_id: 'moss', position: 0 }),
        'r1|e2|t0': row({ remap_id: 'r1', entry_id: 'e2', side: 'to', member_id: 'fern', position: 0 }),
        'r1|e3|f0': row({ remap_id: 'r1', entry_id: 'e3', side: 'from', member_id: 'gone', position: 0 }),
      },
    },
  } as unknown as Projection;
  const lineage = new Lineage(subProj, 'acct', 150);
  const inChat = chatMembers(subProj, 'acct', lineage);
  expect(inChat(['garden'])).toEqual(['grove', 'fern']);
  expect(inChat(['moss'])).toEqual(['fern']);
  expect(inChat(['gone'])).toEqual([]);

  // Astra M2: archived ancestor inside a subsystem keeps its active heir (and reversal restores/hides archived)
  const archivedProj = {
    ...subProj,
    rows: {
      ...subProj.rows,
      member: {
        ...subProj.rows.member,
        moss: row({ id: 'moss', account_id: 'acct', deleted_at: null, archived_at: 50 }),
      },
    },
  } as unknown as Projection;
  expect(chatMembers(archivedProj, 'acct', new Lineage(archivedProj, 'acct', 150))(['garden'])).toEqual(['grove', 'fern']);
  expect(chatMembers(archivedProj, 'acct', new Lineage(archivedProj, 'acct', 50))(['garden'])).toEqual(['garden']);
});

it('subsystem_posts_one_level_own_device_only', () => {
  const local: Projection = { ...p, rows: { ...p.rows, pref: { ...p.rows.pref,
    'acct||identity.fronting_layers': row({ value: ['front'] }) } } };
  expect([...profilePostAuthors(local, 'acct', 'garden')].sort()).toEqual(['garden', 'kai', 'wren']);
  expect([...profilePostAuthors(local, 'other', 'garden')]).toEqual(['garden']);
});
