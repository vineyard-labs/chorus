// Whose a record is, and who a member is now (IDENTITY §4.2, slice I3d). The one module that asks
// core's lineage reader about stored records (D-443; lineage.test.ts scans the source): author
// lines, switch history, Insights, the member list and the profile all read it.
//
// Bound once per set of remap rows. An account with no remaps gets null, and no caller does any
// work. Only our own records are read: a friend's never is (§4.8).
import { createSubscriber } from 'svelte/reactivity';
import { core, type Heirs, type LineageReading, type ReadMark, type VoteGroup } from './core';
import type { RecordedRemap } from './remap-input';
import { memberMarks } from './data';
import { sync, type Projection } from './sync/client';

type Rows = Record<string, { exists: boolean; fields: Record<string, unknown> }>;

/** One-to-one remap in effect (not reversed, started, no end date, recreated/replaced, past=heirs). */
export function oneToOneRemap(r: RecordedRemap, now = Date.now()): { from: string; to: string } | null {
  if (r.reversed || r.until_at !== null || r.effective_at > now || r.entries.length !== 1) return null;
  const e = r.entries[0];
  if (e.mode !== 'recreated' && e.mode !== 'replaced') return null;
  if (e.past !== 'heirs') return null;
  if (e.from.length !== 1 || e.to.length !== 1 || e.from[0] === e.to[0]) return null;
  return { from: e.from[0], to: e.to[0] };
}

/** Archive confirmation needs only whether this member is in an active one-to-one remap. */
export function inShareableRemap(source: { remaps: () => RecordedRemap[] }, memberId: string, now: number): boolean {
  return source.remaps().some((r) => {
    const pair = oneToOneRemap(r, now);
    return pair !== null && (pair.from === memberId || pair.to === memberId);
  });
}

/** One change of a remap that is not reversed. */
export interface Change {
  remap: string; entry: string; mode: string; from: string[]; to: string[]; effective_at: number; until_at: number | null;
}

/** An author line that differs from what was recorded. */
export interface Byline {
  ids: string[];
  /** What goes before each name. */
  seps: string[];
  /** The recorded members who read as someone else. */
  recorded: string[];
  /** Written with the old id after the remap (§4.10, §4.11). */
  late: boolean;
}
export interface Written { account_id?: string | null; authors: string[]; occurred_at: number }
/** One recorded id; unchanged when their lineage ended, and the record stays as it was. */
interface Read { ids: string[]; changed: boolean; late: boolean }
interface Stretch { subject_type: string; subject_id: string; start_at: number; end_at: number | null }

export const dateText = (at: number): string => new Date(at).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });

/** What goes before name `i` of `n`: "Wren", "Wren and Ember", "Ember, Ash and Kit". */
export const between = (i: number, n: number): string => (i === 0 ? '' : i === n - 1 ? ' and ' : ', ');
export const andNames = (names: string[]): string => names.map((n, i) => between(i, names.length) + n).join('');

const text = (v: unknown): string => (typeof v === 'string' ? v : '');
const number = (v: unknown): number | null => (typeof v === 'number' ? v : null);

export class Lineage {
  /** The next moment an answer changes on its own: a remap dated later starts, or one ends. */
  readonly until: number;
  readonly hasMaintainer: boolean;
  private readonly rows: { remaps: unknown[]; entries: unknown[]; members: unknown[] };
  private rowsJsonCache: string | undefined;
  private readonly byEntry = new Map<string, Change>();
  /** Everyone a change starts from: any other id reads as itself, with no call. */
  private readonly named = new Set<string>();
  /** The times an answer can change at; between two of them it is the same for every record. */
  private readonly edges: number[];
  private readonly records = new Map<number, Map<string, Heirs>>();
  private now: Map<string, Heirs> | undefined;
  private readonly lines = new Map<string, Byline | null>();
  private readonly counted = new Map<string, VoteGroup[]>();

  constructor(p: Projection, readonly me: string, readonly at: number) {
    const table = (name: string) => Object.entries((p.rows[name] ?? {}) as Rows).filter(([, r]) => r.exists);
    // as core's `from_projection` reads them: our account's, with a create
    const remaps = table('remap').filter(([, r]) => r.fields.account_id === me).map(([id, { fields: f }]) => ({
      id, effective_at: number(f.effective_at) ?? 0, until_at: number(f.until_at), scope: text(f.scope),
      root_id: f.root_id ?? null, maintainer_id: f.maintainer_id ?? null, visibility: null, companion_ids: [],
      reversed_at: number(f.reversed_at), hlc: text(f.hlc),
    }));
    const live = new Map(remaps.filter((r) => r.reversed_at === null).map((r) => [r.id, r]));
    this.hasMaintainer = [...live.values()].some(r => !!r.maintainer_id);
    const entries = table('remap_entry').map(([, r]) => r.fields).filter((f) => live.has(text(f.remap_id)));
    const sides = table('remap_member').map(([, r]) => r.fields).filter((f) => live.has(text(f.remap_id)));
    this.rows = { remaps: [...live.values()], entries, members: sides };
    for (const f of entries) {
      const r = live.get(text(f.remap_id))!;
      this.byEntry.set(`${r.id}|${text(f.entry_id)}`, {
        remap: r.id, entry: text(f.entry_id), mode: text(f.mode), from: [], to: [], effective_at: r.effective_at, until_at: r.until_at,
      });
    }
    for (const f of [...sides].sort((a, b) => Number(a.position) - Number(b.position))) {
      const e = this.byEntry.get(`${text(f.remap_id)}|${text(f.entry_id)}`);
      if (!e) continue;
      e[f.side === 'to' ? 'to' : 'from'].push(text(f.member_id));
      if (f.side === 'from') this.named.add(text(f.member_id));
    }
    this.edges = [...new Set([...live.values()].flatMap((r) => (r.until_at === null ? [r.effective_at] : [r.effective_at, r.until_at])))].sort((a, b) => a - b);
    this.until = this.edges.find((t) => t > at) ?? Infinity;
  }

  get empty(): boolean { return !this.named.size; }
  /** Serialized projected remap tables for core entry points that read lineage alongside another rule. */
  get rawRowsJson(): string { return (this.rowsJsonCache ??= JSON.stringify(this.rows)); }

  private ask(ids: Iterable<string>, writtenAt: number, reading: LineageReading): Map<string, Heirs> {
    const items = [...ids].map((id) => ({ id, written_at: writtenAt }));
    return new Map(core.lineageResolveMany(this.rows, items, this.at, reading).map((h, i) => [items[i].id, h]));
  }

  /** How many edges are at or before `t`. */
  private epoch(t: number): number {
    let k = this.edges.length;
    while (k && this.edges[k - 1] > t) k--;
    return k;
  }

  /** §4.2 `Record`: who a record of `id` written at `writtenAt` belongs to. One call to core per
   *  stretch between two edges, for everyone at once, so a screen of records costs one call or two. */
  record(id: string, writtenAt: number): Read {
    if (!this.named.has(id)) return { ids: [id], changed: false, late: false };
    const epoch = this.epoch(writtenAt);
    let known = this.records.get(epoch);
    if (!known) this.records.set(epoch, (known = this.ask(this.named, epoch ? this.edges[epoch - 1] : this.edges[0] - 1, 'record')));
    const h = known.get(id)!;
    if (h.recorded_as === null || h.ended) return { ids: [id], changed: false, late: false };
    // after `shared` they write as themselves (D-530): only these two leave the old id behind
    const late = h.why.some(({ lineage: s }) => {
      const e = this.byEntry.get(`${s.remap}|${s.entry}`);
      return s.from === id && !!e && (e.mode === 'recreated' || e.mode === 'replaced') && writtenAt >= e.effective_at;
    });
    return { ids: h.ids, changed: true, late };
  }

  /** Whether a change starts from `id`: anyone else reads as themselves. */
  moved(id: string): boolean { return this.named.has(id); }

  /** §4.9: which votes of each chip count as one (only reaction-count.ts asks). One call to core for
   *  all it has not answered yet; the same members at the same stretch of time have one answer. */
  counts(chips: [string, number][][]): VoteGroup[][] {
    const keys = chips.map((chip) => chip.map(([id, at]) => `${id}@${this.epoch(at)}`).join());
    const open = new Map(keys.flatMap((key, i) => (this.counted.has(key) ? [] : [[key, chips[i]] as const])));
    if (open.size) {
      const answers = core.countGroups(this.rows, [...open.values()], this.at);
      [...open.keys()].forEach((key, i) => this.counted.set(key, answers[i]));
    }
    return keys.map((key) => this.counted.get(key)!);
  }

  /** The author line of one of our records, or null when it reads as recorded (or isn't ours). The
   *  same line is the same object, so two records can be compared with `===`. */
  byline(row: Written): Byline | null {
    if ((row.account_id && row.account_id !== this.me) || !row.authors.some((a) => this.named.has(a))) return null;
    const key = `${this.epoch(row.occurred_at)}|${row.authors.join('|')}`;
    let line = this.lines.get(key);
    if (line === undefined) this.lines.set(key, (line = this.build(row.authors, row.occurred_at)));
    return line;
  }

  private build(authors: string[], at: number): Byline | null {
    const reads = authors.map((a) => this.record(a, at));
    const changed = reads.flatMap((r, i) => (r.changed ? [{ id: authors[i], late: r.late }] : []));
    if (!changed.length) return null;
    const seen = new Set<string>();
    const groups = reads.map((r) => r.ids.filter((id) => !seen.has(id) && seen.add(id))).filter((g) => g.length);
    return {
      ids: groups.flat(), seps: groups.flatMap((g, k) => g.map((_, i) => (i ? between(i, g.length) : k ? ' & ' : ''))),
      recorded: changed.map((c) => c.id), late: changed.every((c) => c.late),
    };
  }

  /** Front time by whom it belongs to: each stretch is cut where a remap starts or ends, and each
   *  part counts for everyone it reads as, never twice for one person at one time. `single`: a part
   *  that reads as several stays with the recorded member, so nobody counts as fronting beside
   *  their own lineage. */
  spans<T extends Stretch>(stretches: readonly T[], single = false): T[] {
    const out: T[] = [];
    const moved = new Set<string>();
    const key = (s: T) => {
      const at = s as T & { front_id?: string; layer_id?: string; level?: string };
      return `${at.front_id ?? ''}|${at.layer_id ?? at.level ?? ''}|${s.subject_id}`;
    };
    for (const s of stretches) {
      if (s.subject_type !== 'member' || !this.named.has(s.subject_id)) { out.push(s); continue; }
      const end = s.end_at ?? this.at;
      const cuts: { start: number; read: Read }[] = [];
      for (const start of [s.start_at, ...this.edges.filter((t) => t > s.start_at && t < end)]) {
        const read = this.record(s.subject_id, start);
        // another member's remap is no cut in this one's time
        if (cuts.at(-1)?.read.ids.join() !== read.ids.join()) cuts.push({ start, read });
      }
      cuts.forEach(({ start, read }, i) => {
        const ids = single && read.ids.length > 1 ? [s.subject_id] : read.ids;
        for (const id of ids) {
          const part = { ...s, subject_id: id, start_at: start, end_at: cuts[i + 1]?.start ?? s.end_at };
          if (read.changed) moved.add(key(part));
          out.push(part);
        }
      });
    }
    if (!moved.size) return out;
    // someone's own time and time that came to them can overlap: the later one starts where the other ends
    const latest = new Map<string, number>();
    return out.sort((a, b) => a.start_at - b.start_at).flatMap((s) => {
      if (s.subject_type !== 'member' || !moved.has(key(s))) return [s];
      const start = Math.max(s.start_at, latest.get(key(s)) ?? -Infinity);
      const end = s.end_at ?? Infinity;
      if (start >= end) return [];
      latest.set(key(s), end);
      return [start === s.start_at ? s : { ...s, start_at: start }];
    });
  }

  /** Read marks (§4.4): an heir has read as far as the furthest of their own and their lineage's. */
  marks(marks: ReadMark[]): ReadMark[] {
    const best = new Map<string, ReadMark>();
    for (const m of marks) for (const member of this.record(m.member, m.at).ids) {
      const cur = best.get(member);
      if (!cur || m.at > cur.at || (m.at === cur.at && m.id > cur.id)) best.set(member, { ...m, member });
    }
    return [...best.values()];
  }

  /** §4.2 `Current`: who `id` is now; nobody when their lineage ended. */
  current(id: string): string[] { return this.named.has(id) ? this.today(id).ids : [id]; }

  /** §4.2 `Current` over a list, preserving first-seen order without duplicates. */
  currentIds(ids: Iterable<string>): string[] {
    const out = new Set<string>();
    for (const id of ids) for (const heir of this.current(id)) out.add(heir);
    return [...out];
  }

  /** Remap id that ended `id`'s lineage when no current heir remains (`closed_for_us` notice link). */
  endedBy(id: string): string | null {
    if (!this.named.has(id)) return null;
    const h = this.today(id);
    return h.ids.length ? null : (h.why.at(-1)?.lineage.remap ?? null);
  }

  /** §4.5: who the maintainer this remap names reads as now; nobody without one, or once they ended. */
  maintainersOf(remapId: string): string[] {
    const id = (this.rows.remaps as { id: string; maintainer_id: string | null }[]).find((r) => r.id === remapId)?.maintainer_id;
    return id ? this.current(id) : [];
  }

  private today(id: string): Heirs { return (this.now ??= this.ask(this.named, this.at, 'current')).get(id)!; }

  /** The change that last moved `id` on, when it is in force. */
  private last(id: string): Change | undefined {
    if (!this.named.has(id)) return undefined;
    const s = this.today(id).why.findLast(({ lineage }) => lineage.from === id)?.lineage;
    return s && this.byEntry.get(`${s.remap}|${s.entry}`);
  }

  /** The quiet line beside a member who is resting, in an unknown state or ended, unless someone
   *  else's lineage has come to them since. */
  marker(id: string): string | null {
    const e = this.last(id);
    const words = e && { dormant: 'dormant since', unknown: 'unknown since', ended: 'lineage ended' }[e.mode];
    if (!words) return null;
    for (const other of this.named) if (other !== id && this.current(other).includes(id) && this.last(other)!.effective_at > e.effective_at) return null;
    return `${words} ${dateText(e.effective_at)}`;
  }

  /** The changes that have started and name `id`, oldest first, for the profile. */
  touching(id: string): Change[] {
    return [...this.byEntry.values()].filter((e) => e.effective_at <= this.at && (e.from.includes(id) || e.to.includes(id)))
      .sort((a, b) => a.effective_at - b.effective_at);
  }
}

/** §4.5 closure sentence: `"<name> is no longer present"` or `"<A> and <B> are no longer present"`. */
export const closedLine = (memberIds: readonly string[], name: (id: string) => string): string =>
  `${andNames(memberIds.map(name))} ${memberIds.length === 1 ? 'is' : 'are'} no longer present`;

/** §4.5, for Chat info: "Kept open by Moss after Kai's remap." `by` is who the maintainer reads as now. */
export const keptOpenLine = (by: readonly string[], ended: readonly string[], name: (id: string) => string): string =>
  `Kept open by ${andNames(by.map(name))} after ${andNames(ended.map(name))}'s remap.`;

export const COMPOSER_CLOSED = "You can't write here any more.";

export interface ClosedAnnouncementState {
  channelId?: string;
  closedKey: string | null;
}

export function nextClosedAnnouncement(
  prev: ClosedAnnouncementState,
  channelId: string | undefined,
  closedKey: string | null,
  text: string,
): { state: ClosedAnnouncementState; announce: string } {
  if (channelId !== prev.channelId) {
    return { state: { channelId, closedKey }, announce: '' };
  }
  if (!closedKey) {
    return { state: { channelId, closedKey: null }, announce: '' };
  }
  if (closedKey !== prev.closedKey) {
    return { state: { channelId, closedKey }, announce: text };
  }
  return { state: prev, announce: '' };
}

/** §4.5: when all of our kept members in a private chat ended with no live heirs, return them and
 * the ending remap id so Chat / Chat info can show `"<name> is no longer present"`. It knows nothing of a
 * maintainer: only chat-visible.ts `privateChatState` asks it, and answers everyone else. */
export function closedFor(
  l: Lineage | null | undefined,
  mine: readonly string[],
): { memberIds: string[]; remapId: string | null } | null {
  if (!l || !mine.length) return null;
  const uniq = [...new Set(mine)];
  if (uniq.some((id) => l.current(id).length > 0)) return null;
  const remapId = uniq.map((id) => l.endedBy(id)).find((id): id is string => !!id) ?? null;
  return { memberIds: uniq, remapId };
}

/** Expand member entries in a front/presence pool through `Current` lineage, OR-ing `is_primary`. */
export function resolveMemberPool<T extends { member_id: string; is_primary?: boolean }>(
  l: Lineage | null | undefined,
  entries: readonly T[],
): T[] {
  if (!l) return [...entries];
  const byId = new Map<string, T>();
  for (const e of entries) {
    for (const id of l.current(e.member_id)) {
      const prev = byId.get(id);
      if (prev) prev.is_primary = Boolean(prev.is_primary || e.is_primary);
      else byId.set(id, { ...e, member_id: id });
    }
  }
  return [...byId.values()];
}

/** Calls `update` once at `until`: a timer holds 24 days at most, and may fire a moment early. */
export const wakeAt = (until: number) => (update: () => void) => {
  const wait = () => setTimeout(() => { if (Date.now() >= until) update(); else timer = wait(); }, Math.min(Math.max(until - Date.now(), 0), 2 ** 31 - 1));
  let timer = wait();
  return () => clearTimeout(timer);
};
let bound: { tables: unknown[]; me: string; lineage: Lineage | null; wake: () => void } | null = null;

/** The remap rows as they stand, for a caller that hands them to core with others (`identityShown`):
 *  no other module names them (access_choke_point.rs). New objects when a row changes. */
export const remapRows = (p: Projection) => ({ remap: p.rows.remap ?? EMPTY, remap_entry: p.rows.remap_entry ?? EMPTY, remap_member: p.rows.remap_member ?? EMPTY });
const EMPTY = {};

/** The account's lineage over this projection, or null when no remap is in the way. Read in a
 *  `$derived`, it is read again when a remap dated later starts or one ends. */
export function lineageOf(p: Projection, me: string = sync.accountId, now: number = Date.now()): Lineage | null {
  if (!p.rows.remap) return null;
  const tables = [p.rows.remap, p.rows.remap_entry, p.rows.remap_member]; // new objects when a row changes (sync/delta.ts)
  const stands = bound && bound.me === me && bound.tables.every((t, i) => t === tables[i])
    && (!bound.lineage || (now >= bound.lineage.at && now < bound.lineage.until));
  if (!stands) {
    const l = new Lineage(p, me, now);
    bound = {
      tables, me, lineage: l.empty ? null : l,
      wake: l.until === Infinity ? () => {} : createSubscriber(wakeAt(l.until)),
    };
  }
  bound!.wake();
  return bound!.lineage;
}

/** Who wrote a record, in one line of text. */
export function authorText(l: Lineage | null | undefined, row: Written, name: (id: string) => string): string {
  const by = l?.byline(row);
  return by ? by.ids.map((id, i) => by.seps[i] + name(id)).join('') : row.authors.map(name).join(' & ');
}
/** Who to draw for a record: its face and colour are the first one's. With no remap, the row's own list. */
export const authorIds = (l: Lineage | null | undefined, row: Written): string[] => l?.byline(row)?.ids ?? row.authors;

/** Who to write to about one of our records: whoever it reads as that we still `have`, someone
 *  current first. Null when nobody is left, or that is `self`, or someone who is `self` now: nobody
 *  has a chat with themselves. */
export function privateWith(l: Lineage | null | undefined, row: Written, self: string | null | undefined, have: (id: string) => boolean): string | null {
  const ids = authorIds(l, row).filter(have);
  const here = (id: string) => !l || l.current(id).includes(id);
  const to = ids.find(here) ?? ids[0];
  return !to || !self || to === self || (!here(to) && l!.current(to).includes(self)) ? null : to;
}

/** One subject of a switch at `at`: the same line as an author's, or null when it reads as recorded. */
export const subjectLine = (l: Lineage | null | undefined, type: string, id: string, at: number): Byline | null =>
  (l && type === 'member' ? l.byline({ authors: [id], occurred_at: at }) : null);

/** Our records with the authors they read as, for rules that compare authors (ticks, sides). */
export const asRead = <R extends Written>(l: Lineage | null | undefined, rows: R[]): R[] =>
  (l ? rows.map((r) => { const by = l.byline(r); return by ? { ...r, authors: by.ids } : r; }) : rows);

export const LATE = ' before the remap reached this device';
/** The note under an author line (IDENTITY §13.1's fixed words); RecordedAs.svelte links the names. */
export const recordedAs = (by: Byline, name: (id: string) => string): string => `recorded as ${andNames(by.recorded.map(name))}${by.late ? LATE : ''}`;

/** A mention's tooltip: who the member it names reads as. */
export function mentionReads(l: Lineage | null | undefined, id: string, writtenAt: number, name: (id: string) => string): string | undefined {
  const read = l?.record(id, writtenAt);
  return read?.changed ? `Reads as ${andNames(read.ids.map(name))}` : undefined;
}

/** Our members' read marks in a chat, through lineage. */
export const readMarks = (p: Projection, channelId: string, me: string): ReadMark[] => {
  const marks = memberMarks(p, channelId, me);
  return lineageOf(p, me)?.marks(marks) ?? marks;
}
