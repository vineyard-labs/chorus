// Duals (IDENTITY §5.4.1, slice D1b): who is an alternate of whom, and which of them a list or a
// front shows. The module that binds core display groups to Dual rows (D-443;
// duals.test.ts scans the source). Core decides the groups and who rests; nothing here rebuilds them.
//
// Bound once per set of the rows it reads, like lineage.ts. Custom types may suppress entries even without a Dual group.
// Display only: search, pickers, records and access never ask here.
import { createSubscriber } from 'svelte/reactivity';
import { deviceIdentity } from './identity-device';
import { andNames, lineageOf, remapRows, wakeAt } from './lineage';
import { sync, type Projection } from './sync/client';

type Fields = Record<string, unknown>;
type Rows = Record<string, { exists: boolean; fields: Fields }>;
interface Row { id: string; fields: Fields; ends: string[]; since: number | null; until: number | null; supersedes: string | null }

/** A row as it stands: what a write is checked against (`stands`). */
export interface Held { id: string; ends: string[]; since: number | null; until: number | null }
/** One alternate as the rows store them, and who that is now: an heir, two heirs, or nobody while
 *  they are archived. Every stored end is here, so an edit loses none. */
export interface End {
  id: string; now: string[];
  /** Reads as someone another end already is, so this one rests. */
  twin?: boolean;
}
/** One dual: a group core gives, a single row that rests because fewer than two are active, or the
 *  connected rows that ended at one moment. */
export interface Dual {
  /** Its rows, leading first: every change is made to all of them. */
  rows: Held[];
  /** Everyone in it, in end order. */
  ends: End[];
  /** The active ones, the usually shown first. */
  members: string[];
  until: number | null;
  /** What the leading row says besides who and when: its replacement keeps it. */
  keeps: Fields;
}
/** An alternate of one member, and since when they have been (null: as far as we know, always). */
export interface With { end: End; since: number | null }
/** Alternates of one member until `until`. */
export interface Past { who: With[]; until: number; /** the rows of `id` that ended then, if any; null when only another member's row ended that interval */ dual: Dual | null; /** a dual of theirs is still going on from that moment, so there is nothing to bring back */ wentOn: boolean }

/** An alternate by name: who they are now, or who was recorded while the end rests. */
export const endName = (e: End, name: (id: string) => string): string => andNames((e.twin || !e.now.length ? [e.id] : e.now).map(name));
/** The line under that name, or null. */
export const endNote = (e: End, name: (id: string) => string, archived: (id: string) => boolean): string | null =>
  e.twin ? `Reads as ${andNames(e.now.map(name))}` : !e.now.length ? (archived(e.id) ? 'Archived' : null) : e.now.includes(e.id) ? null : `recorded as ${name(e.id)}`;

/** The rows `identityResolve` reads beside the remaps, and nothing more (no messages). */
export const TABLES = ['member', 'member_group', 'relationship_type', 'relationship', 'pref'] as const;
export function identityRows(p: Projection) {
  return { ...Object.fromEntries(TABLES.map((t) => [t, p.rows[t] ?? {}])), ...remapRows(p) };
}

export const FRONTING_LAYERS = 'identity.fronting_layers';
export function frontingLayers(p: Projection, account: string): string[] | null {
  const prefs = p.rows.pref;
  const row = prefs?.[`||${FRONTING_LAYERS}`] ?? prefs?.[`${account}||${FRONTING_LAYERS}`];
  return row?.exists && Array.isArray(row.fields.value) ? row.fields.value : null;
}

/** Stored settings keep acting even when a fallback release has its writers off. */
export function useResolver(p: Projection, account: string): boolean {
  return !!(p.rows.relationship && p.rows.relationship_type) || !!frontingLayers(p, account)
    || !!lineageOf(p, account)?.hasMaintainer;
}

/** §3.2's fields of a v2 row besides who is in it and when. */
const KEPT = ['certain', 'priority', 'condition', 'note', 'to_label', 'visibility', 'see', 'act', 'side', 'shown', 'listed', 'posts', 'see_messages', 'inseparable', 'one_shown', 'present'];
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
  /** Every set of rows that ended at one moment and hold one another's members, latest first. */
  readonly ended: Dual[];
  /** The next moment an answer changes on its own: a dual starts or ends, or a remap does. */
  readonly until: number;
  private readonly rows: Row[];
  private readonly resting: Set<string>;
  private readonly fronts: Map<string, Set<string>>;
  /** member → everyone in their group as core gives it. */
  private readonly group = new Map<string, string[]>();
  private readonly now: (id: string) => string[];
  /** Who an id reads as, active or not. */
  private readonly reads: (id: string) => string[];

  constructor(p: Projection, rows: Row[], readonly me: string, readonly at: number) {
    const byId = new Map(rows.map((r) => [r.id, r]));
    this.rows = rows;
    const current = rows.filter((r) => (r.since ?? -Infinity) <= at && at < (r.until ?? Infinity));
    const shown = deviceIdentity(p, me).counted(at);
    this.resting = new Set(shown.hiddenLists);
    this.fronts = new Map(Object.entries(shown.hiddenFronts).map(([front, ids]) => [front, new Set(ids)]));
    for (const g of shown.dualGroups) for (const m of g.members) this.group.set(m, g.members);

    const lineage = lineageOf(p, me, at);
    const active = (id: string) => { const m = (p.rows.member as Rows | undefined)?.[id]; return !!m?.exists && m.fields.archived_at == null && m.fields.deleted_at == null; };
    this.reads = (id) => lineage?.current(id) ?? [id];
    this.now = (id) => this.reads(id).filter(active);
    const grouped = new Set(shown.dualGroups.flatMap((g) => g.rows));
    this.live = [
      ...shown.dualGroups.filter(g => g.rows.every(id => byId.has(id)))
        .map((g) => this.dual(g.rows.map((id) => byId.get(id)!), g.members)),
      ...current.filter((r) => !grouped.has(r.id)).map((r) => this.dual([r])),
    ];
    const byUntil = new Map<number, Row[]>();
    for (const r of rows) if (r.until !== null && r.until <= at) (byUntil.get(r.until) ?? byUntil.set(r.until, []).get(r.until)!).push(r);
    this.ended = [...byUntil].sort(([a], [b]) => b - a).flatMap(([, atUntil]) => this.cluster(atUntil).map((s) => this.dual(s)));
    const edges = rows.flatMap((r) => [r.since, r.until]).filter((t): t is number => t !== null && t > at);
    this.until = Math.min(shown.nextExpiryMs ?? Infinity, lineage?.until ?? Infinity, ...edges);
  }

  private cluster(rows: Row[]): Row[][] {
    const groups: Row[][] = [];
    for (const r of rows) {
      const mine = groups.filter((g) => g.some((x) => this.share(x, r)));
      groups.splice(0, groups.length, ...groups.filter((g) => !mine.includes(g)), [...mine.flat(), r]);
    }
    return groups;
  }

  private share(a: Held, b: Held): boolean {
    const there = new Set(b.ends.flatMap(this.reads));
    return a.ends.some((id) => this.reads(id).some((m) => there.has(m)));
  }

  private dual(rows: Row[], members?: string[]): Dual {
    const ends = twins([...new Set(rows.flatMap((r) => r.ends))].map((id) => ({ id, now: this.now(id) })));
    const [lead] = rows;
    return {
      rows: rows.map(({ id, ends: e, since, until }) => ({ id, ends: e, since, until })), ends, members: members ?? [...new Set(ends.flatMap((e) => e.now))], until: lead.until,
      // an explicit null is a choice (D-537: "defer"), never the same as absent ("follows the type")
      keeps: Object.fromEntries(KEPT.filter((k) => lead.fields[k] !== undefined).map((k) => [k, lead.fields[k]])),
    };
  }

  /** The duals in force that name `id`, as they are now. */
  of(id: string): Dual[] { return this.live.filter((d) => selfIn(d, id)); }

  /** Who the others in `d` are to `id`, and since when each has been their alternate. */
  with(d: Dual, id: string): With[] {
    const spans = this.spans(id);
    return others(d, id).map((end) => ({
      end,
      since: spans.get(this.who(end.id, id))?.find((x) => x.until > this.at)?.since ?? null,
    }));
  }
  /** Those who were alternates of `id` and stopped, latest first. */
  past(id: string): Past[] {
    const byUntil = new Map<number, { seq: number; w: With }[]>();
    for (const list of this.spans(id).values()) {
      for (const s of list) {
        if (s.until > this.at) continue;
        (byUntil.get(s.until) ?? byUntil.set(s.until, []).get(s.until)!).push({ seq: s.seq, w: { end: s.end, since: s.since } });
      }
    }
    return [...byUntil]
      .sort(([a], [b]) => b - a)
      .map(([until, items]): Past => {
        const who = items.sort((a, b) => a.seq - b.seq).map((x) => x.w);
        const dual = this.ended.find((d) => d.until === until && selfIn(d, id)) ?? null;
        return { who, until, dual, wentOn: dual ? this.continues(dual) : false };
      });
  }
  /** True while a successor starting where `dual` ended (or continuing from one) is still in force. */
  private continues(dual: Dual): boolean {
    const seen = new Set(dual.rows.map((r) => r.id));
    const queue: { until: number; rows: Held[] }[] = [{ until: dual.until!, rows: dual.rows }];
    while (queue.length) {
      const { until, rows } = queue.shift()!;
      for (const r of this.rows) {
        if (seen.has(r.id) || r.since !== until || !rows.some((x) => this.share(x, r))) continue;
        if ((r.until ?? Infinity) > this.at) return true;
        seen.add(r.id);
        if (r.until !== null) queue.push({ until: r.until, rows: [r] });
      }
    }
    return false;
  }
  /** One key for a person across rows; an end that reads as `id` themselves goes by who was recorded. */
  private who(stored: string, id: string): string {
    const reads = this.reads(stored);
    return reads.includes(id) ? stored : [...reads].sort().join();
  }
  /** When `id` and each other person were alternates (in one row or combined rows), with touching intervals joined. */
  private spans(id: string): Map<string, { end: End; since: number | null; until: number; seq: number }[]> {
    const out = new Map<string, { end: End; since: number | null; until: number; seq: number }[]>();
    let seq = 0;
    const start = (r: Row) => r.since ?? -Infinity;
    const end = (r: Row) => r.until ?? Infinity;
    const active = this.rows.filter((r) => start(r) <= this.at && start(r) < end(r));
    const pts = [...new Set(active.flatMap((r) => [start(r), end(r)]))].sort((a, b) => a - b);
    for (let i = 0; i < pts.length - 1; i++) {
      const t0 = pts[i], t1 = pts[i + 1];
      for (const g of this.cluster(active.filter((r) => start(r) <= t0 && t1 <= end(r)))) {
        const raw = [...new Set(g.flatMap((r) => r.ends))];
        const selfId = raw.includes(id) ? id : raw.find((e) => this.reads(e).includes(id));
        if (!selfId) continue;
        const gEnds = twins(raw.map((e) => ({ id: e, now: this.now(e) })));
        const self = gEnds.find((e) => e.id === selfId);
        for (const e of gEnds) {
          if (e === self || (e.twin && !e.now.includes(id))) continue;
          const key = this.who(e.id, id);
          const list = out.get(key) ?? out.set(key, []).get(key)!;
          const last = list.at(-1);
          if (last && t0 <= last.until) {
            last.until = Math.max(last.until, t1);
            if (!e.twin && e.now.includes(e.id)) last.end = e;
          } else {
            list.push({ end: e, since: t0 === -Infinity ? null : t0, until: t1, seq: ++seq });
          }
        }
      }
    }
    return out;
  }

  /** The ended duals `d` took the place of: they ended when it started and hold one of its members. */
  before(d: Dual): Dual[] {
    return this.ended.filter((b) => d.rows.some((r) => r.since === b.until && b.rows.some((x) => x.id !== r.id && this.share(x, r))));
  }
  /** The dual on screen is still exactly what the rows say. */
  stands(d: Dual): boolean { return [...this.live, ...this.ended].some((x) => sameRows(x, d)); }
  /** A dual in force, other than `gone`, that `d` would overlap if it went on until `until`: one of
   *  the members they share, and the others there. */
  inTheWay(d: Dual, until: number | null, gone: Dual | null = null): { member: string; others: string[] } | null {
    const mine = new Set([...d.rows, ...(gone?.rows ?? [])].map((r) => r.id));
    const r = this.rows.find((x) => !mine.has(x.id) && (x.until ?? Infinity) > this.at && (x.since ?? -Infinity) < (until ?? Infinity) && d.rows.some((y) => this.share(x, y)));
    if (!r) return null;
    const here = new Set(d.rows.flatMap((x) => x.ends).flatMap(this.reads));
    const people = [...new Set(r.ends.flatMap(this.reads))];
    const member = people.find((m) => here.has(m))!;
    return { member, others: people.filter((m) => m !== member) };
  }

  /** Alternates of each other where lists show one: two heirs of one alternate both show (D-532). */
  private alternates(a: string, b: string): boolean {
    return a !== b && !!this.group.get(a)?.includes(b) && (this.resting.has(a) || this.resting.has(b));
  }

  /** A list of ours with one of each dual: an alternate rests only where the one shown is there too,
   *  so nobody is missing from a list that holds just them. */
  list<T extends { id: string }>(rows: T[]): T[] {
    if (!this.resting.size) return rows;
    const here = new Set(rows.map((r) => r.id));
    return rows.filter((r) => {
      if (!this.resting.has(r.id)) return true;
      const group = this.group.get(r.id);
      // Only a Dual has an alternate picker. Other types use core's list suppression directly.
      return !!group && !group.some((o) => here.has(o) && !this.resting.has(o));
    });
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

/** Marks the ends that read as someone an earlier end already is (`twin`): the one who still goes by
 *  their own id stands for both. New objects; every end stays. */
export function twins(ends: End[]): End[] {
  const out = ends.map(({ id, now }) => ({ id, now }) as End);
  const seen = new Set<string>();
  for (const own of [true, false]) for (const e of out) {
    if (!e.now.length || e.now.includes(e.id) !== own) continue;
    if (e.now.every((m) => seen.has(m))) e.twin = true;
    for (const m of e.now) seen.add(m);
  }
  return out;
}
/** The same rows, as they stand (ids, ends, start, end). */
export const sameRows = (a: Dual, b: Dual): boolean => {
  const text = (x: Dual) => JSON.stringify([...x.rows].sort((p, q) => (p.id < q.id ? -1 : 1)).map(({ id, ends, since, until }) => [id, ends, since, until]));
  return text(a) === text(b);
};

/** The end `id` is, if they are in it: their own, or the one they stand for. */
const selfIn = (d: Dual, id: string): End | undefined =>
  d.ends.find((e) => e.id === id && (!e.now.length || e.now.includes(id))) ?? d.ends.find((e) => e.now.includes(id));
/** Everyone else in it, each person once; an end that only reads as `id` is named as recorded. */
export const others = (d: Dual, id: string): End[] => { const self = selfIn(d, id); return d.ends.filter((e) => e !== self && (!e.twin || e.now.includes(id))); };

let bound: { from: unknown[]; me: string; duals: Duals | null; at: number; until: number; wake: () => void } | null = null;

/** The account's duals over this projection, or null when it has none. Read in a `$derived`, it is
 *  read again when a dual starts or ends on its own. */
export function dualsOf(p: Projection | null | undefined, me: string = sync.accountId, now: number = Date.now()): Duals | null {
  if (!p || !useResolver(p, me)) return null;
  // new objects when a row changes (sync/delta.ts)
  const from = [...TABLES.map((t) => p.rows[t]), ...Object.values(remapRows(p)), p.rows.system, p.sets.group_membership, p.front_systems?.[me]?.resolved, p.fronts[me]?.current];
  if (!bound || bound.me !== me || !bound.from.every((t, i) => t === from[i]) || now < bound.at || now >= bound.until) {
    const rows = dualRows(p, me);
    const answer = deviceIdentity(p, me).counted(now);
    const duals = rows.length || answer.hiddenLists.length || Object.keys(answer.hiddenFronts).length
      ? new Duals(p, rows, me, now) : null;
    const until = duals?.until ?? answer.nextExpiryMs ?? Infinity;
    bound = { from, me, duals, at: now, until, wake: until === Infinity ? () => {} : createSubscriber(wakeAt(until)) };
  }
  bound.wake();
  return bound.duals;
}
