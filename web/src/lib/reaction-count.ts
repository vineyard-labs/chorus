// The one list of what is shown under a message or post (D-564, IDENTITY §4.9; Android's
// ReactionCounts.kt): what a chip counts, who it says reacted and what a tap on it does are all read
// from it. Members who count as one after a remap are one count, on our own devices only.
//
// Whose a reaction is, is decided first, by the reacting member's account: only our own go to core,
// for every chip at once, and core says who counts together and whose tap takes a count away. Another
// account's is always a count of its own.
import { ownMemberIds } from './data';
import { andNames, type Lineage } from './lineage';
import type { MemberChange } from './many-members';
import { sync, type Projection } from './sync/client';

/** One count: the members it was recorded with, who they count as (nobody: as recorded) and whose tap
 *  takes it away. `name`: what the server calls somebody who isn't ours. */
export interface Counted { ids: string[]; heirs: string[]; taps: string[]; name?: string }
/** One emoji on one message or post, with at least one count. */
export interface Chip { emoji: string; counts: Counted[] }
/** What the server lists for a post: other accounts' reactions too, and possibly older than ours here. */
export type Served = readonly { emoji: string; member_id?: string | null; member_name?: string | null }[];
/** The chips of a message or post, the same whatever arrived first: emoji by the emoji, counts by the first
 *  recorded member's id, names in a count by theirs, somebody nameless last. What was decided here about a member
 *  (reacted, or taken back) wins over what the server lists; what only the server has is a count of its own. */
export type Chips = (target: string, served?: Served | null) => Chip[];

interface Here { counts: Counted[]; decided: Set<string> }
const SOMEONE = 'someone:';
const NONE: Record<string, boolean> = {};
const EMPTY = {};
const made = new WeakMap<object, { from: unknown[]; chips: Chips }>();

/** The same function while no reaction, member or remap changes, so nothing is worked out again. */
export function reactionChips(p: Projection, l: Lineage | null | undefined, account: string = sync.accountId): Chips {
  const set = p.sets.reaction ?? NONE;
  const times = (p.rows.reaction_at ?? EMPTY) as Record<string, { fields: { at?: number } }>;
  const from = [times, p.rows.member, l ?? null, account];
  const last = made.get(set);
  if (last && last.from.every((x, i) => x === from[i])) return last.chips;
  const chips = build(set, times, ownMemberIds(p, account), l ?? null);
  made.set(set, { from, chips });
  return chips;
}

const byText = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
const nameless = (c: Counted) => c.ids[0].startsWith(SOMEONE);
const inOrder = (a: Counted, b: Counted) => Number(nameless(a)) - Number(nameless(b)) || (nameless(a) ? 0 : byText(a.ids[0], b.ids[0]));

const alone = (id: string, ours: boolean): Counted => ({ ids: [id], heirs: [], taps: ours ? [id] : [] });

function build(set: Record<string, boolean>, times: Record<string, { fields: { at?: number } }>, own: Set<string>, l: Lineage | null): Chips {
  const targets = new Map<string, Map<string, Here>>();
  const votes = new Map<Here, [string, number][]>();
  for (const key in set) {
    const r = JSON.parse(key.slice(key.indexOf('|') + 1)) as { target_id: string; emoji: string; member_id: string };
    let emojis = targets.get(r.target_id);
    if (!emojis) targets.set(r.target_id, (emojis = new Map()));
    let here = emojis.get(r.emoji);
    if (!here) emojis.set(r.emoji, (here = { counts: [], decided: new Set() }));
    here.decided.add(r.member_id);
    if (!set[key]) continue;
    here.counts.push(alone(r.member_id, own.has(r.member_id)));
    const at = times[key]?.fields.at;
    if (!l || at === undefined || !own.has(r.member_id)) continue;
    const mine = votes.get(here);
    if (mine) mine.push([r.member_id, at]); else votes.set(here, [[r.member_id, at]]);
  }
  for (const emojis of targets.values()) for (const here of emojis.values()) if (here.counts.length > 1) here.counts.sort(inOrder);
  for (const mine of votes.values()) if (mine.length > 1) mine.sort((a, b) => byText(a[0], b[0]));
  if (l && votes.size) {
    const groups = l.counts([...votes.values()]);
    [...votes].forEach(([here, mine], i) => {
      const of = new Map<string, Counted>();
      for (const g of groups[i]) {
        const one = { ids: g.votes.map((v) => mine[v][0]), heirs: g.heirs, taps: g.taps };
        for (const id of one.ids) of.set(id, one);
      }
      // each at the place of its first member
      here.counts = [...new Set(here.counts.map((c) => of.get(c.ids[0]) ?? c))];
    });
  }
  const shown = new Map([...targets].map(([target, emojis]) =>
    [target, [...emojis].sort((a, b) => byText(a[0], b[0])).flatMap(([emoji, here]) => (here.counts.length ? [{ emoji, counts: here.counts }] : []))]));
  return (target, served) => {
    const ours = shown.get(target) ?? [];
    if (!served?.length) return ours;
    const out = new Map(ours.map((c) => [c.emoji, [...c.counts]]));
    const seen = new Set<string>();
    served.forEach((r, i) => {
      // one this reader may not see comes without its member (D-154): it still counts, as "Someone"
      const id = r.member_id || `${SOMEONE}${target}:${i}`;
      if (targets.get(target)?.get(r.emoji)?.decided.has(id) || seen.has(`${r.emoji}|${id}`)) return;
      seen.add(`${r.emoji}|${id}`);
      const one: Counted = { ...alone(id, own.has(id)), ...(own.has(id) ? {} : { name: r.member_name ?? undefined }) };
      const counts = out.get(r.emoji);
      if (counts) counts.push(one); else out.set(r.emoji, [one]);
    });
    return [...out].map(([emoji, counts]) => ({ emoji, counts: counts.sort(inOrder) })).sort((a, b) => byText(a.emoji, b.emoji));
  };
}

const NO_COUNTS: Counted[] = [];
export const countsOf = (chips: readonly Chip[], emoji: string): Counted[] => chips.find((c) => c.emoji === emoji)?.counts ?? NO_COUNTS;
/** Everyone recorded under it. */
export const recordedIn = (counts: readonly Counted[]): string[] => counts.flatMap((c) => c.ids);

/** "Wren", or "Ember (from Wren and Kai)" for a count that is somebody else's now. */
export function countedName(c: Counted, name: (id: string) => string): string {
  if (c.name) return c.name;
  const recorded = andNames(c.ids.map(name));
  return !c.heirs.length || c.heirs.join() === c.ids.join() ? recorded : `${andNames(c.heirs.map(name))} (from ${recorded})`;
}

/** The count a tap by `speaker` takes away; none: it adds theirs. */
export function countOf(counts: readonly Counted[], speaker: string | null | undefined): Counted | undefined {
  if (!speaker) return undefined;
  return counts.find((c) => c.ids.includes(speaker)) ?? counts.find((c) => c.taps.includes(speaker));
}

/** A tap by `speaker`: their count goes, with everyone's reaction in it, or theirs is added. */
export function tapChange(counts: readonly Counted[], speaker: string): MemberChange {
  const mine = countOf(counts, speaker);
  return mine ? { add: [], remove: mine.ids } : { add: [speaker], remove: [] };
}

/** What is left to do of `change` once `counts` moved on, for an answer given later. */
export function stillOpen(change: MemberChange, counts: readonly Counted[]): MemberChange {
  const now = new Set(recordedIn(counts));
  return { add: change.add.filter((id) => !now.has(id)), remove: change.remove.filter((id) => now.has(id)) };
}
