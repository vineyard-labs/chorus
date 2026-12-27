// Our relationships as read from one of their ends: who is on the other side, in which words, and
// whether changing them needs `ident4`. Core answers all of it (D-443, `relationship_view`); this
// gathers what it reads: the rows, their types, who each member is now (IDENTITY §4.4), and names.
import { core, type RelationshipView } from './core';
import { groups, members, storedRelationship } from './data';
import { lineageOf } from './lineage';
import type { Projection } from './sync/client';

type Fields = Record<string, unknown>;
const pick = (f: Fields, keys: string[]): Fields => Object.fromEntries(keys.filter((k) => f[k] != null).map((k) => [k, f[k]]));
const ROW = ['type_id', 'form', 'ends', 'from_member_id', 'to_kind', 'to_id', 'to_label'];

/** The row a subsystem's own link is stored in (IDENTITY §3.6): the subsystem sheet has it, no list shows it. */
export function isSubsystemLink(p: Projection, account: string, id: string): boolean {
  const { type_id, ends } = storedRelationship(p, id)?.fields ?? {};
  return type_id === core.relationTemplates(account).contains.id && Array.isArray(ends)
    && ends.some((e) => e.kind === 'member' && id === core.containsRowId(account, e.id));
}

/** `self` is the screen's own member or group; without it every row in `ids` is described.
 *  `names` adds people who are not in our own projection. */
export function relationshipRows(p: Projection, account: string, ids: string[], self?: { kind: string; id: string }, names: Record<string, string> = {}): Map<string, RelationshipView> {
  const rows: Record<string, Fields> = {};
  const types: Record<string, Fields> = {};
  const current: Record<string, string[]> = {};
  const lineage = lineageOf(p, account);
  for (const id of ids) {
    const f = storedRelationship(p, id)?.fields;
    if (!f) continue;
    rows[id] = pick(f, ROW);
    const type = f.type_id as string;
    types[type] ??= p.rows.relationship_type?.[type]?.fields ?? {};
    const ends = Array.isArray(f.ends) ? (f.ends as { kind: string; id: string }[]) : [];
    if (lineage) for (const m of [...ends.filter((e) => e.kind === 'member').map((e) => e.id), f.from_member_id, f.to_kind === 'member' ? f.to_id : null])
      if (typeof m === 'string') current[m] = lineage.current(m);
  }
  if (!Object.keys(rows).length) return new Map();
  const known = {
    ...names, ...Object.fromEntries(members(p).map((m) => [m.id, m.display_name ?? m.name])),
    ...Object.fromEntries(groups(p).map((g) => [g.id, g.name])),
  };
  return new Map(core.relationshipRows({ account, self, types, rows, current, names: known }).map((r) => [r.id, r]));
}
