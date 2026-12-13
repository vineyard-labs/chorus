// Duals (IDENTITY §5.4.1, slice D1b): who is an alternate of whom, and which of them a list or a
// front shows. The one module that asks core's `identityShown` and reads Dual rows (D-443;
// duals.test.ts scans the source). Core decides the groups and who rests; nothing here rebuilds them.
//
// Bound once per set of the rows it reads, like lineage.ts. An account with no Dual rows gets null,
// and no caller does any work. Display only: search, pickers, records and access never ask here.
import { createSubscriber } from 'svelte/reactivity';
import { core, type Shown } from './core';
import { lineageOf, remapRows, wakeAt } from './lineage';
import { sync, type Projection } from './sync/client';

type Fields = Record<string, unknown>;
type Rows = Record<string, { exists: boolean; fields: Fields }>;
interface Row { id: string; fields: Fields; ends: string[]; since: number | null; until: number | null; supersedes: string | null }

/** One alternate as the rows store them, and who that is now: an heir, two heirs, or nobody while
 *  they are archived. */
export interface End { id: string; now: string[] }
/** One dual: a group core gives, or a single row that rests because fewer than two are active. */
export interface Dual {
  /** Leading row first. A change to who is in it covers them all (§5.5). */
  rows: { id: string; ends: string[]; since: number | null }[];
  ends: End[];
  /** Active members, the usual one first. */
  members: string[];
  /** When it first started, through every change since; null when it always was, or nobody said. */
  since: number | null;
  until: number | null;
  /** Earlier rows this one replaced, so a mistake can be taken back whole. */
  past: string[];
  /** What the leading row says besides who and when: its replacement keeps it. */
  keeps: Fields;
}

/** The rows `identityShown` reads beside the remaps, and nothing more (no messages). */
const TABLES = ['member', 'member_group', 'relationship_type', 'relationship', 'pref'] as const;
/** §3.2's fields of a v2 row besides who is in it and when. */
const KEPT = ['certain', 'priority', 'note', 'to_label', 'visibility', 'see', 'act', 'side', 'shown', 'listed', 'posts', 'see_messages', 'inseparable', 'one_shown', 'present'];
const NONE: Shown = { groups: [], hidden_lists: [], hidden_fronts: {} };
const time = (v: unknown): number | null => (typeof v === 'number' ? v : null);
const ours = (f: Fields, me: string) => !f.account_id || f.account_id === me;

/** Our live Dual rows, whatever their dates; [] without asking core anything. */
function dualRows(p: Projection, me: string): Row[] {
  const rows = p.rows.relationship as Rows | undefined;
  if (!rows) return [];
  const types = new Set(Object.entries((p.rows.relationship_type ?? {}) as Rows)
    .filter(([, t]) => t.exists && t.fields.template === 'dual' && ours(t.fields, me)).map(([id]) => id));
  if (!types.size) return [];
  return Object.entries(rows).flatMap(([id, { exists, fields }]): Row[] => {
    if (!exists || fields.deleted_at != null || !types.has(fields.type_id as string) || !ours(fields, me) || !Array.isArray(fields.ends)) return [];
    return [{
      id, fields, since: time(fields.since_at), until: time(fields.until_at), supersedes: typeof fields.supersedes === 'string' ? fields.supersedes : null,
      ends: (fields.ends as { kind?: unknown; id?: unknown }[]).flatMap((e) => (e.kind === 'member' && typeof e.id === 'string' ? [e.id] : [])),
    }];
  });
}

export class Duals {
  /** Every dual in force, core's groups first. */
  readonly live: Dual[];
  /** Duals that ended and were not replaced by a changed one. */
  readonly ended: Dual[];
  /** The next moment an answer changes on its own: a dual starts or ends, or a remap does. */
  readonly until: number;
  private readonly byId: Map<string, Row>;
  private readonly resting: Set<string>;
  private readonly fronts: Map<string, Set<string>>;
  /** member → everyone in their group as core gives it. */
  private readonly group = new Map<string, string[]>();
  private readonly now: (id: string) => string[];

  constructor(p: Projection, rows: Row[], readonly me: string, readonly at: number) {
    this.byId = new Map(rows.map((r) => [r.id, r]));
    const current = rows.filter((r) => (r.since ?? -Infinity) <= at && at < (r.until ?? Infinity));
    const named = p.front_systems?.[me];
    const shown = !current.length ? NONE : core.identityShown({
      rows: { ...Object.fromEntries(TABLES.map((t) => [t, p.rows[t] ?? {}])), ...remapRows(p) },
      sets: { group_membership: p.sets.group_membership ?? {} },
      ...(named ? { front_systems: { [me]: { resolved: named.resolved } } } : { fronts: { [me]: { current: p.fronts[me]?.current ?? [] } } }),
    }, me, at);
    this.resting = new Set(shown.hidden_lists);
    this.fronts = new Map(Object.entries(shown.hidden_fronts).map(([front, ids]) => [front, new Set(ids)]));
    for (const g of shown.groups) for (const m of g.members) this.group.set(m, g.members);

    const lineage = lineageOf(p, me, at);
    const active = (id: string) => { const m = (p.rows.member as Rows | undefined)?.[id]; return !!m?.exists && m.fields.archived_at == null && m.fields.deleted_at == null; };
    this.now = (id) => (lineage?.current(id) ?? [id]).filter(active);
    const grouped = new Set(shown.groups.flatMap((g) => g.rows));
    this.live = [
      ...shown.groups.map((g) => this.dual(g.rows.map((id) => this.byId.get(id)!), g.members)),
      ...current.filter((r) => !grouped.has(r.id)).map((r) => this.dual([r])),
    ];
    const replaced = new Set(rows.flatMap((r) => this.before(r)));
    this.ended = rows.filter((r) => r.until !== null && r.until <= at && !replaced.has(r)).sort((a, b) => b.until! - a.until!).map((r) => this.dual([r]));
    const edges = rows.flatMap((r) => [r.since, r.until]).filter((t): t is number => t !== null && t > at);
    this.until = Math.min(Infinity, lineage?.until ?? Infinity, ...edges);
  }

  /** The rows `r` replaced: the one it names, and any that ended into it because the dual was
   *  several rows until then (§5.5 has room to name one). */
  private before(r: Row): Row[] {
    if (!r.supersedes) return [];
    return [...this.byId.values()].filter((b) => b !== r && (b.id === r.supersedes || (b.until !== null && b.until === r.since && b.ends.some((e) => r.ends.includes(e)))));
  }

  private dual(rows: Row[], members?: string[]): Dual {
    const ends: End[] = [];
    const seen = new Set<string>();
    for (const id of new Set(rows.flatMap((r) => r.ends))) {
      const now = this.now(id);
      // two stored ids that are one person now are one alternate
      if (now.length && now.every((m) => seen.has(m))) continue;
      for (const m of now) seen.add(m);
      ends.push({ id, now });
    }
    const all = new Set(rows);
    for (const r of all) for (const b of this.before(r)) all.add(b); // a Set visits what is added while iterating
    const starts = [...all].map((r) => r.since);
    const lead = rows[0];
    return {
      rows: rows.map(({ id, ends: e, since }) => ({ id, ends: e, since })), ends, members: members ?? ends.flatMap((e) => e.now),
      since: starts.includes(null) ? null : Math.min(...(starts as number[])), until: lead.until,
      past: [...all].slice(rows.length).map((b) => b.id),
      keeps: Object.fromEntries(KEPT.filter((k) => lead.fields[k] != null).map((k) => [k, lead.fields[k]])),
    };
  }

  /** The duals in force that name `id`, as they are now. */
  of(id: string): Dual[] { return this.live.filter((d) => names(d, id)); }
  endedOf(id: string): Dual[] { return this.ended.filter((d) => names(d, id)); }

  /** Alternates of each other where lists show one: two heirs of one alternate both show (D-532). */
  private alternates(a: string, b: string): boolean {
    return a !== b && !!this.group.get(a)?.includes(b) && (this.resting.has(a) || this.resting.has(b));
  }

  /** A list of ours with one of each dual: an alternate rests only where the one shown is there too,
   *  so nobody is missing from a list that holds just them. */
  list<T extends { id: string }>(rows: T[]): T[] {
    if (!this.resting.size) return rows;
    const here = new Set(rows.map((r) => r.id));
    return rows.filter((r) => !this.resting.has(r.id) || !this.group.get(r.id)?.some((o) => here.has(o) && !this.resting.has(o)));
  }
  /** Who "⇄" opens beside `id` in a list: the ones resting, or for someone who rests, who shows. */
  swaps(id: string): string[] {
    const rests = this.resting.has(id);
    return (this.group.get(id) ?? []).filter((o) => o !== id && this.resting.has(o) !== rests);
  }

  /** A front's entries with one of each dual (stored ids: a front can still name who they were). */
  front<T extends { subject_type: string; subject_id: string }>(front: string, entries: T[]): T[] {
    const rest = this.fronts.get(front);
    return rest ? entries.filter((e) => e.subject_type !== 'member' || !rest.has(e.subject_id)) : entries;
  }
  /** Who is also on this front, resting behind `stored`. */
  frontSwaps(front: string, stored: string): string[] {
    const rest = this.fronts.get(front);
    if (!rest || rest.has(stored)) return [];
    const group = this.now(stored).flatMap((m) => this.group.get(m) ?? []);
    return [...rest].filter((id) => this.now(id).some((m) => group.includes(m)));
  }
  /** Away on a front: not someone whose alternate is here, and one of each dual. */
  away<T extends { id: string }>(rows: T[], entries: { subject_type: string; subject_id: string }[]): T[] {
    const here = entries.filter((e) => e.subject_type === 'member').flatMap((e) => this.now(e.subject_id));
    return this.list(rows.filter((r) => !entries.some((e) => e.subject_id === r.id) && !here.some((h) => this.alternates(h, r.id))));
  }
}

const names = (d: Dual, id: string) => d.ends.some((e) => e.now.includes(id) || (!e.now.length && e.id === id));

let bound: { from: unknown[]; me: string; duals: Duals | null; at: number; until: number; wake: () => void } | null = null;

/** The account's duals over this projection, or null when it has none. Read in a `$derived`, it is
 *  read again when a dual starts or ends on its own. */
export function dualsOf(p: Projection | null | undefined, me: string = sync.accountId, now: number = Date.now()): Duals | null {
  if (!p?.rows.relationship || !p.rows.relationship_type) return null;
  // new objects when a row changes (sync/delta.ts)
  const from = [...TABLES.map((t) => p.rows[t]), ...Object.values(remapRows(p)), p.sets.group_membership, p.front_systems?.[me]?.resolved, p.fronts[me]?.current];
  if (!bound || bound.me !== me || !bound.from.every((t, i) => t === from[i]) || now < bound.at || now >= bound.until) {
    const rows = dualRows(p, me);
    const duals = rows.length ? new Duals(p, rows, me, now) : null;
    const until = duals?.until ?? Infinity;
    bound = { from, me, duals, at: now, until, wake: until === Infinity ? () => {} : createSubscriber(wakeAt(until)) };
  }
  bound.wake();
  return bound.duals;
}
