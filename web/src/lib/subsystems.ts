import { deviceIdentity } from './identity-device';
import { useResolver } from './duals';
// Members who are subsystems (D-092): an account pref `member_subsystem:<member id>` = subsystem
// group id links a member to the group whose members are inside them. Display only: while a
// subsystem member (or a subsystem group fronting as a unit) is in a front, everyone inside reads
// as fronting with it. Mirrors android/.../data/Subsystems.kt; reads and authorship keep the front
// exactly as switched.
import { groups, members, membership } from './data';
import type { Lineage } from './lineage';
import type { Projection } from './sync/client';

const KEY = 'member_subsystem:';

/** member id → subsystem group id; a pending local change wins over the stamped row. */
export function memberSubsystems(p: Projection, accountId: string): Map<string, string> {
  const pending = new Map<string, unknown>();
  const stamped = new Map<string, unknown>();
  for (const [key, row] of Object.entries(p.rows.pref ?? {})) {
    const [account, device, name] = key.split('|');
    if (device !== '' || !name?.startsWith(KEY) || (account && account !== accountId) || !row.exists) continue;
    (account ? stamped : pending).set(name.slice(KEY.length), row.fields.value);
  }
  const out = new Map<string, string>();
  for (const [member, value] of new Map([...stamped, ...pending])) if (typeof value === 'string' && value) out.set(member, value);
  return out;
}

/** The pref that links one member now: its group, and the op that says so (unsent before sent). */
export function subsystemPref(p: Projection, accountId: string, memberId: string): { group: string; op: string } | null {
  for (const account of ['', accountId]) {
    const row = p.rows.pref?.[`${account}||${KEY}${memberId}`];
    if (!row?.exists) continue;
    const { value, op_id } = row.fields;
    return typeof value === 'string' && value && typeof op_id === 'string' ? { group: value, op: op_id } : null;
  }
  return null;
}

/** The one answer to "who is directly inside this member" (D-092, D-443), bound once per projection:
 * the active members of the live subsystem group the member is linked to, never the member
 * themselves. Every caller (fronts, chats, profiles, the Members screens) asks here. */
export function subsystemParts(p: Projection, accountId: string, lineage: Lineage | null = null): (memberId: string) => string[] {
  const links = memberSubsystems(p, accountId);
  const subsystems = new Set(groups(p).filter((g) => g.kind === 'subsystem').map((g) => g.id));
  const active = new Set(members(p).filter((m) => !m.deleted && !m.archived).map((m) => m.id));
  const inGroup = membership(p);
  if (!lineage) {
    return (memberId) => {
      const g = links.get(memberId);
      if (!g || !subsystems.has(g)) return [];
      return [...(inGroup.get(g) ?? [])].filter((id) => id !== memberId && active.has(id));
    };
  }
  const byContainer = new Map<string, Set<string>>();
  for (const [container, g] of links) {
    if (!subsystems.has(g)) continue;
    const rawParts = [...(inGroup.get(g) ?? [])].filter((id) => id !== container);
    const liveParts = lineage.currentIds(rawParts).filter((id) => active.has(id));
    for (const c of lineage.current(container)) {
      if (!active.has(c)) continue;
      let bag = byContainer.get(c);
      if (!bag) byContainer.set(c, (bag = new Set()));
      for (const part of liveParts) if (part !== c) bag.add(part);
    }
  }
  return (memberId) => [...(byContainer.get(memberId) ?? [])];
}

export interface Entry { subject_type: string; subject_id: string; level: string; is_primary: boolean }

/** [entries] plus everyone inside a fronting subsystem, recursively, at its layer and never primary;
 * an explicit entry wins. `via` names the subsystem that brought each added member in. */
export function expandFront<T extends Entry>(p: Projection, accountId: string, entries: T[], lineage: Lineage | null = null): { entries: Entry[]; via: Map<string, string> } {
  const links = memberSubsystems(p, accountId);
  const parts = subsystemParts(p, accountId, lineage);
  const subsystems = new Map(groups(p).filter((g) => g.kind === 'subsystem').map((g) => [g.id, g]));
  const inGroup = membership(p);
  const people = new Map(members(p).filter((m) => !m.deleted && !m.archived).map((m) => [m.id, m]));
  // D-521: any number of members may contain one subsystem group; a group fronting as a unit
  // leaves every live one of them out.
  const holdersOf = new Map<string, Set<string>>();
  for (const [m, g] of links) {
    if (!people.has(m) || !subsystems.has(g)) continue;
    if (!holdersOf.has(g)) holdersOf.set(g, new Set());
    holdersOf.get(g)!.add(m);
  }
  const groupMembers = (groupId: string): string[] => {
    const ids = new Set<string>();
    const seen = new Set<string>();
    const queue = [groupId];
    while (queue.length) {
      const id = queue.shift()!;
      if (seen.has(id)) continue;
      seen.add(id);
      for (const m of inGroup.get(id) ?? []) ids.add(m);
      for (const g of subsystems.values()) if (g.parent_id === id) queue.push(g.id);
    }
    return [...ids].filter((id) => people.has(id) && !holdersOf.get(groupId)?.has(id));
  };
  const out: Entry[] = [...entries];
  const present = new Set(entries.filter((e) => e.subject_type === 'member').map((e) => e.subject_id));
  const via = new Map<string, string>();
  const queue: Entry[] = [...entries];
  const seenGroups = new Set<string>();
  while (queue.length) {
    const e = queue.shift()!;
    let name: string | undefined;
    let inside: string[] = [];
    if (e.subject_type === 'member') {
      const m = people.get(e.subject_id);
      if (m) {
        name = m.display_name ?? m.name;
        inside = parts(e.subject_id);
      }
    } else if (e.subject_type === 'group' && subsystems.has(e.subject_id) && !seenGroups.has(e.subject_id)) {
      seenGroups.add(e.subject_id);
      name = subsystems.get(e.subject_id)!.name;
      inside = groupMembers(e.subject_id);
    }
    for (const id of inside) {
      if (present.has(id)) continue;
      present.add(id);
      const added = { subject_type: 'member', subject_id: id, level: e.level, is_primary: false };
      out.push(added);
      via.set(id, name ?? 'a subsystem');
      queue.push(added);
    }
  }
  return { entries: out, via };
}

/** Active members directly inside [memberId] (one level down, never themselves; D-092, D-441). */
export function directParts(p: Projection, accountId: string, memberId: string): Set<string> {
  return new Set(subsystemParts(p, accountId)(memberId));
}

/** Author ids whose posts appear on [memberId]'s Posts and Replies tabs (D-441): [memberId] plus
 * active direct members when [memberId] is a subsystem (one level down only). */
export function profilePostAuthors(p: Projection, accountId: string, memberId: string): Set<string> {
  if (useResolver(p, accountId)) return new Set(deviceIdentity(p, accountId).query({ member: memberId }).profilePosts ?? []);
  return new Set([memberId, ...directParts(p, accountId, memberId)]);
}

/** D-110 chat membership, bound once per projection. Follow member links downward only;
 * ordinary nested groups do not include people unless their member is explicitly inside. */
export function chatMembers(p: Projection, accountId: string, lineage: Lineage | null = null): (ids: string[]) => string[] {
  const parts = subsystemParts(p, accountId, lineage);
  return ids => {
    const out = new Set(lineage ? lineage.currentIds(ids) : ids);
    for (const id of out) for (const part of parts(id)) out.add(part);
    return [...out];
  };
}
