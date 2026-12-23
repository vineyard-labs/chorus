// What the Members screens count and say (UI21, F4.1 and F4.4): the chips' counts, the groups'
// lines, and who can join a group. Display only; the writes are ordinary group ops
// (`group.add_member` / `group.remove_member`, DATA_MODEL §5), so plain groups fill offline too.
// Mirrors Android's MemberDirectory.kt.
import { groups, members, membership, type GroupRow, type MemberRow } from './data';
import { dualsOf } from './duals';
import { shownBody } from './identity-device';
import { frontLayers } from './front-view';
import { orderedMembers } from './member-order';
import { audienceLabel, audienceOf, isPrivate } from './profile-audience';
import { memberSubsystems, subsystemParts } from './subsystems';
import type { Projection } from './sync/client';

type Rows = Record<string, { exists: boolean; fields: Record<string, unknown> }>;

/** This account's own members: not in Trash, and none another account made (a friend's card). */
export function eligible(p: Projection, accountId: string | null | undefined, archived: boolean): MemberRow[] {
  const rows = (p.rows.member ?? {}) as Rows;
  return orderedMembers(members(p).filter((m) => {
    if (m.deleted || m.archived !== archived) return false;
    const by = rows[m.id]?.fields.created_by_account_id;
    return !by || by === accountId;
  }));
}

/** Members in the front as switched (D-102): a fronting subsystem's parts aren't counted. */
export function frontingIds(p: Projection, accountId: string): Set<string> {
  return new Set(shownBody(p, accountId).entries.filter((e) => e.subject_type === 'member').map((e) => e.subject_id));
}

/** What each chip's list holds: a dual is one row, so it counts once (IDENTITY §5.4.1); `everyone`
 *  while searching or selecting, where the list holds every alternate. */
export function counts(p: Projection, accountId: string, everyone = false): { all: number; fronting: number; archived: number } {
  const active = eligible(p, accountId, false);
  const fronting = frontingIds(p, accountId);
  const rows = (list: MemberRow[]) => (everyone ? list : listed(p, accountId, list)).length;
  return { all: rows(active), fronting: rows(active.filter((m) => fronting.has(m.id))), archived: eligible(p, accountId, true).length };
}

/** The layer a member is fronting at, by its own name ("Steering"), innermost first; null when not in the front. */
export function layerName(p: Projection, accountId: string, memberId: string): string | null {
  const layers = frontLayers(p, accountId);
  let best: { rank: number; name: string } | null = null;
  for (const e of shownBody(p, accountId).entries) {
    if (e.subject_type !== 'member' || e.subject_id !== memberId) continue;
    const i = layers.findIndex((l) => l.id === e.level);
    const rank = i < 0 ? layers.length : i;
    if (!best || rank < best.rank) best = { rank, name: layers[i]?.name ?? e.level };
  }
  return best ? best.name.charAt(0).toUpperCase() + best.name.slice(1) : null;
}

/** A list of ours as it shows: one of each dual. Search and pickers keep everyone. */
export const listed = (p: Projection, accountId: string, list: MemberRow[]): MemberRow[] => dualsOf(p, accountId)?.list(list) ?? list;

/** A group's active members, in the members' own order (D-090). */
export function groupMembers(p: Projection, groupId: string): MemberRow[] {
  const ids = membership(p).get(groupId);
  return orderedMembers(members(p).filter((m) => !m.deleted && !m.archived && ids?.has(m.id)));
}

/** "Foxglove, Amarynthe, Nairon" or "Foxglove, Kai, Wren +2" (F4.1 group rows). */
export function names(list: MemberRow[], shown = 3): string {
  const head = list.slice(0, shown).map((m) => m.display_name ?? m.name).join(', ');
  return list.length > shown ? `${head} +${list.length - shown}` : head;
}

/** "3 members", and who can see the group once a write has chosen it (nothing reads it yet, so an unset one says nothing). */
export function groupLine(count: number, visibility: unknown, bucketNames: Map<string, string> = new Map()): string {
  const n = `${count} ${count === 1 ? 'member' : 'members'}`;
  if (visibility == null) return n;
  const a = audienceOf(visibility);
  return `${n} · ${isPrivate(a, new Set(bucketNames.keys())) ? 'only our system' : `${audienceLabel(a, bucketNames).toLowerCase()} can see it`}`;
}

/** Every live member who is subsystem [groupId], in the members' own order (D-521: any number of
 *  members may contain one subsystem group, e.g. a dual's halves sharing theirs). */
export function subsystemOwners(p: Projection, accountId: string, groupId: string): MemberRow[] {
  if (!groups(p).some((g) => g.id === groupId && g.kind === 'subsystem')) return [];
  const ids = new Set([...memberSubsystems(p, accountId)].filter(([, gid]) => gid === groupId).map(([memberId]) => memberId));
  return ids.size ? orderedMembers(members(p).filter((m) => ids.has(m.id) && !m.deleted && !m.archived)) : [];
}

/** "Foxglove", "Foxglove and San Tiago", "Ash, Foxglove and San Tiago": shown names, in order. */
export function nameList(list: MemberRow[]): string {
  const n = list.map((m) => m.display_name ?? m.name);
  return n.length < 2 ? (n[0] ?? '') : `${n.slice(0, -1).join(', ')} and ${n[n.length - 1]}`;
}

/** The live subsystem group [memberId] is, if any. */
export function subsystemOf(p: Projection, accountId: string, memberId: string): GroupRow | undefined {
  const gid = memberSubsystems(p, accountId).get(memberId);
  return gid ? groups(p).find((g) => g.id === gid && g.kind === 'subsystem') : undefined;
}

/** Active members directly inside [memberId], never themselves. */
export function partsOf(p: Projection, accountId: string, memberId: string): MemberRow[] {
  const inside = new Set(subsystemParts(p, accountId)(memberId));
  return inside.size ? orderedMembers(members(p).filter((m) => inside.has(m.id))) : [];
}

/** Whether putting [candidate] inside [memberId] would put them inside themselves. */
export function wouldLoop(p: Projection, accountId: string, memberId: string, candidate: string): boolean {
  if (candidate === memberId) return true;
  const seen = new Set<string>();
  const queue = [candidate];
  while (queue.length) {
    const next = queue.shift()!;
    if (seen.has(next)) continue;
    seen.add(next);
    for (const part of partsOf(p, accountId, next)) {
      if (part.id === memberId) return true;
      queue.push(part.id);
    }
  }
  return false;
}

/** Whether making [memberId] hold [groupId]'s members would put them inside themselves: someone in
 *  the group already holds them, at any depth. Being in the group themselves is fine (they never
 *  count as their own part). Bound once, asked for every group. */
export function linkLoops(p: Projection, accountId: string, memberId: string): (groupId: string) => boolean {
  const parts = subsystemParts(p, accountId);
  return (groupId) => {
    const reached = new Set(groupMembers(p, groupId).map((m) => m.id).filter((id) => id !== memberId));
    for (const id of reached) for (const part of parts(id)) reached.add(part); // a Set visits what is added while iterating
    return reached.has(memberId);
  };
}

export interface Candidate { member: MemberRow; inside: boolean; loops: boolean }

/** This account's active members who could be in [group], those already in it first. A subsystem's
 *  own members (every one that contains it, D-521) can't be inside it, nor can anyone any of them
 *  is already inside. */
export function candidates(p: Projection, accountId: string, group: GroupRow): Candidate[] {
  const inside = membership(p).get(group.id) ?? new Set<string>();
  const owners = subsystemOwners(p, accountId, group.id);
  const owner = new Set(owners.map((m) => m.id));
  return eligible(p, accountId, false)
    .filter((m) => !owner.has(m.id))
    .map((member) => ({ member, inside: inside.has(member.id), loops: !inside.has(member.id) && owners.some((o) => wouldLoop(p, accountId, o.id, member.id)) }))
    .sort((a, b) => Number(b.inside) - Number(a.inside));
}

/** The op that puts a member in a group or takes them out. */
export const membershipOp = (inside: boolean) => (inside ? 'group.remove_member' : 'group.add_member');

/** The groups [memberId] is in. */
export function groupsOf(p: Projection, memberId: string): GroupRow[] {
  const m = membership(p);
  return groups(p).filter((g) => m.get(g.id)?.has(memberId));
}
