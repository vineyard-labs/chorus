import { expect, it } from 'vitest';
import { candidates, counts, groupLine, layerName, linkLoops, membershipOp, nameList, names, subsystemOwners, wouldLoop } from './member-directory';
import type { Projection } from './sync/client';

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const p = {
  rows: {
    member: { a: row({ name: 'Ann' }), b: row({ name: 'Bo' }), c: row({ name: 'Cy', archived_at: 5 }), d: row({ name: 'Di' }) },
    member_group: { g: row({ name: 'Day', kind: 'group' }), s: row({ name: 'Bo inside', kind: 'subsystem' }) },
    pref: { '||member_subsystem:b': row({ value: 's' }) },
  },
  sets: { group_membership: { 'g|{"member_id":"a"}': true, 's|{"member_id":"d"}': true } },
  fronts: { acc: { current: [{ subject_type: 'member', subject_id: 'a', level: 'cocon', is_primary: false }] } },
  opaque: 0,
} as unknown as Projection;

it('counts active, fronting and archived members', () => {
  expect(counts(p, 'acc')).toEqual({ all: 3, fronting: 1, archived: 1 });
});
it('names the layer a member fronts at', () => {
  expect(layerName(p, 'acc', 'a')).toBe('Co-conscious');
  expect(layerName(p, 'acc', 'd')).toBeNull();
});
it('lists names and group lines', () => {
  expect(names([{ name: 'A' }, { name: 'B' }, { name: 'C' }, { name: 'D' }] as never)).toBe('A, B, C +1');
  expect(groupLine(1, undefined)).toBe('1 member');
  expect(groupLine(3, { mode: 'private' })).toBe('3 members · only our system');
  expect(groupLine(3, { mode: 'friends' })).toBe('3 members · friends can see it');
});
it('keeps a subsystem from being put inside itself', () => {
  expect(wouldLoop(p, 'acc', 'b', 'b')).toBe(true);
  const list = candidates(p, 'acc', { id: 's', name: 'Bo inside', kind: 'subsystem', deleted: false });
  expect(list.map((c) => c.member.id)).toEqual(['d', 'a']);
  expect(list[0].inside).toBe(true);
  expect(membershipOp(true)).toBe('group.remove_member');
});

// D-521: Foxglove and San Tiago (a dual's halves) share subsystem group `s` with Ivy inside; Ash
// is a subsystem with Juniper inside; Rue is inside Juniper's own subsystem `j`.
const shared = {
  rows: {
    member: {
      fox: row({ name: 'Foxglove' }), san: row({ name: 'San Tiago' }), ivy: row({ name: 'Ivy' }), ash: row({ name: 'Ash' }),
      jun: row({ name: 'Juniper' }), rue: row({ name: 'Rue' }), old: row({ name: 'Old', archived_at: 1 }),
    },
    member_group: { s: row({ name: 'Shared', kind: 'subsystem' }), a: row({ name: 'Ash', kind: 'subsystem' }), j: row({ name: 'Juniper', kind: 'subsystem' }), plain: row({ name: 'Plain', kind: 'group' }) },
    pref: {
      '||member_subsystem:san': row({ value: 's' }), '||member_subsystem:fox': row({ value: 's' }), '||member_subsystem:old': row({ value: 's' }),
      '||member_subsystem:ash': row({ value: 'a' }), '||member_subsystem:jun': row({ value: 'j' }),
    },
  },
  sets: { group_membership: { 's|{"member_id":"ivy"}': true, 'a|{"member_id":"jun"}': true, 'j|{"member_id":"rue"}': true } },
  fronts: {},
  opaque: 0,
} as unknown as Projection;

it('names every live member who contains a subsystem group, in the members\' order (D-521)', () => {
  expect(subsystemOwners(shared, 'acc', 's').map((m) => m.id)).toEqual(['fox', 'san']);
  expect(subsystemOwners(shared, 'acc', 'a').map((m) => m.id)).toEqual(['ash']);
  expect(subsystemOwners(shared, 'acc', 'plain')).toEqual([]);
  expect(nameList(subsystemOwners(shared, 'acc', 's'))).toBe('Foxglove and San Tiago');
  expect(nameList([{ name: 'Foxglove' }] as never)).toBe('Foxglove');
  expect(nameList([{ name: 'Ash' }, { name: 'Foxglove' }, { name: 'San Tiago', display_name: 'Santi' }] as never)).toBe('Ash, Foxglove and Santi');
  expect(nameList([])).toBe('');
});

it('keeps every holder of a shared group out of it, and refuses a loop through any of them (D-521)', () => {
  const list = candidates(shared, 'acc', { id: 's', name: 'Shared', kind: 'subsystem', deleted: false });
  const ids = list.map((c) => c.member.id);
  expect(ids).not.toContain('fox');
  expect(ids).not.toContain('san');
  expect(ids[0]).toBe('ivy');
  // Ash is free; Juniper and Rue are free too: none of them holds Foxglove or San Tiago.
  expect(list.filter((c) => c.loops)).toEqual([]);
  // Now San Tiago is inside Rue (who is inside Juniper, inside Ash): putting Ash, Juniper or Rue
  // inside the shared group would put San Tiago inside themselves.
  const looped = { ...shared, sets: { group_membership: { ...shared.sets.group_membership, 'j|{"member_id":"san"}': true } } } as unknown as Projection;
  const again = candidates(looped, 'acc', { id: 's', name: 'Shared', kind: 'subsystem', deleted: false });
  expect(again.filter((c) => c.loops).map((c) => c.member.id).sort()).toEqual(['ash', 'jun']);
  expect(wouldLoop(looped, 'acc', 'san', 'jun')).toBe(true);
  expect(wouldLoop(looped, 'acc', 'fox', 'jun')).toBe(false);
});

it('refuses linking a group when someone in it already holds the member, at any depth', () => {
  // Juniper is in Ash's group and Rue in Juniper's: Rue can hold neither, but can share Ivy's.
  const rue = linkLoops(shared, 'acc', 'rue');
  expect(['s', 'a', 'j'].filter(rue)).toEqual(['a']); // j holds Rue themselves, who is never their own part
  expect(linkLoops(shared, 'acc', 'san')('a')).toBe(false);
  const deeper = { ...shared, sets: { group_membership: { ...shared.sets.group_membership, 's|{"member_id":"ash"}': true } } } as unknown as Projection;
  expect(linkLoops(deeper, 'acc', 'rue')('s')).toBe(true);
});
