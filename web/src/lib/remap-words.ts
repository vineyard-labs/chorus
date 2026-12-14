// How the ids of a remap read on this device, for the sheet and the list (slice I3b).
import { core } from './core';
import { chatShown } from './chat-visible';
import { privateSides } from './chat-manage';
import { channels, groups, memberLists, relationships, relationshipTypes, spaces, type MemberRow } from './data';
import { dualsOf } from './duals';
import { dateText } from './lineage';
import { names } from './remap';
import { ownMembers, type RecordedRemap } from './remap-input';
import type { Words } from './remap-preview';
import { subsystemParts } from './subsystems';
import type { Projection } from './sync/client';

export { dateText };
export const dateTimeText = (at: number): string => `${dateText(at)}, ${new Date(at).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })}`;
export const spanText = (from: number, until: number | null): string => dateTimeText(from) + (until === null ? '' : ` until ${dateTimeText(until)}`);

export const memberNames = (p: Projection, accountId: string): Map<string, string> =>
  new Map(ownMembers(p, accountId).map((m) => [m.id, m.display_name ?? m.name]));

/** Everyone inside a member, however deep (D-110), each with who else outside that tree holds them
 *  directly: "Also inside San Tiago" (D-521). */
export function insideOf(p: Projection, accountId: string, root: string): { id: string; also: string[] }[] {
  const parts = subsystemParts(p, accountId);
  const tree = new Set([root]);
  const queue = [root];
  while (queue.length) for (const id of parts(queue.shift()!)) if (!tree.has(id)) { tree.add(id); queue.push(id); }
  const others = ownMembers(p, accountId).filter((m) => !m.archived && !m.deleted && !tree.has(m.id) && parts(m.id).length).map((m) => m.id).sort();
  return [...tree].filter((id) => id !== root).map((id) => ({ id, also: others.filter((h) => parts(h).includes(id)) }));
}

/** Active members who hold a subsystem, with how many are inside, however deep. */
export function holders(p: Projection, accountId: string): { id: string; count: number }[] {
  const parts = subsystemParts(p, accountId);
  return ownMembers(p, accountId)
    .filter((m) => !m.archived && !m.deleted && parts(m.id).length)
    .map((m) => ({ id: m.id, count: insideOf(p, accountId, m.id).length }));
}

/** `cards`: the friends' members who are in DMs, as fetched; `title`: a DM's title by its space. */
export function wordsFor(
  p: Projection, accountId: string, fresh: Map<string, string>, remaps: RecordedRemap[],
  cards: Map<string, MemberRow>, title: (spaceId: string) => string | undefined,
): Words {
  const named = memberNames(p, accountId);
  const member = (id: string) => fresh.get(id) || named.get(id) || 'Someone';
  const bySpace = new Map(spaces(p).map((s) => [s.id, s]));
  const byId = new Map(channels(p).map((c) => [c.id, c]));
  const shown = chatShown(p, accountId);
  const listTitles = new Map(memberLists(p).map((l) => [l.id, l.name]));
  const groupNames = new Map(groups(p).map((g) => [g.id, g.name]));
  const types = new Map(relationshipTypes(p).map((t) => [t.id, t.name]));
  const links = new Map<string, NonNullable<ReturnType<Words['relation']>>>(relationships(p).filter((r) => r.to_kind !== 'group').map((r) => [r.id, { type: types.get(r.type_id) ?? 'Relationship', ends: [r.from_member_id, r.to_id ?? ''] }]));
  for (const r of dualsOf(p, accountId)?.live.flatMap((d) => d.rows) ?? []) links.set(r.id, { type: 'Dual', ends: r.ends, dual: true });
  const rows = new Map([...named.keys()].map((m) => [core.containsRowId(accountId, m), m]));
  const times = new Map(remaps.map((r) => [r.id, { from: r.effective_at, until: r.until_at }]));
  const chat = (id: string): string => {
    const c = byId.get(id);
    if (!c) return 'A chat';
    const space = bySpace.get(c.space_id);
    const sides = privateSides(c, space, (m) => named.has(m));
    const listed = sides?.mine ?? c.member_ids ?? [];
    if (!shown(c)) return listed.length ? `A chat with ${names(listed.map(member))}` : 'A chat';
    const theirs = sides?.theirs.map((m) => cards.get(m)?.display_name ?? cards.get(m)?.name).filter(Boolean).join(' & ');
    return theirs || (space?.kind === 'dm' ? (title(space.id) ?? c.name) : c.name);
  };
  return {
    member, chat, list: (id) => listTitles.get(id) ?? 'A list', group: (id) => groupNames.get(id) ?? 'A group',
    relation: (id) => links.get(id) ?? null, holder: (id) => rows.get(id) ?? null,
    sticky: (key) => { const id = key.slice('autoproxy:'.length); const c = byId.get(id); return c?.kind === 'member_dm' ? chat(id) : (c?.name ?? 'A chat'); },
    date: dateText, remap: (id) => times.get(id) ?? null,
  };
}
