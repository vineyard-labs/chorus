// What a chip counts, who it says reacted and what a tap on it does (D-564, IDENTITY §4.9;
// Android's ReactionCounts.kt). Members who count as one after a remap are one count, on our own
// devices only. Core decides who belongs together; this only asks it, for every chip at once.
import { andNames, type Lineage } from './lineage';
import type { MemberChange } from './many-members';
import type { Projection } from './sync/client';

/** One count: the members it was recorded with, and who they count as (nobody: as recorded). */
export interface Counted { ids: string[]; heirs: string[] }
/** The counts of one emoji on one message or post. `who`: everyone recorded under it, other
 *  accounts' reactors too; each of those is a count of their own. */
export type CountReactions = (target: string, emoji: string, who: readonly string[]) => Counted[];

/** No remap in the way: everyone counts. */
export const EACH: CountReactions = (_target, _emoji, who) => who.map((id) => ({ ids: [id], heirs: [] }));

const bound = new WeakMap<Lineage, { set: unknown; times: unknown; count: CountReactions }>();

/** The same function while no reaction and no remap changes, so nothing is worked out again. */
export function countReactions(p: Projection, l: Lineage | null | undefined): CountReactions {
  const set = p.sets.reaction;
  if (!l || !set) return EACH;
  const times = (p.rows.reaction_at ?? {}) as Record<string, { fields: { at?: number } }>;
  const last = bound.get(l);
  if (last && last.set === set && last.times === times) return last.count;
  const chips = new Map<string, [string, number][]>();
  for (const key in set) {
    const at = times[key]?.fields.at;
    if (!set[key] || at === undefined) continue;
    const r = JSON.parse(key.slice(key.indexOf('|') + 1)) as { target_id: string; emoji: string; member_id: string };
    const chip = `${r.target_id}|${r.emoji}`;
    const votes = chips.get(chip);
    if (votes) votes.push([r.member_id, at]); else chips.set(chip, [[r.member_id, at]]);
  }
  // nobody a change starts from: everyone there reads as recorded
  for (const [chip, votes] of chips) if (!votes.some(([id]) => l.moved(id))) chips.delete(chip);
  const groups = l.counts([...chips.values()]);
  const byChip = new Map([...chips].map(([chip, votes], i) => {
    const of = new Map<string, Counted>();
    for (const g of groups[i]) {
      const one = { ids: g.votes.map((v) => votes[v][0]), heirs: g.heirs };
      for (const id of one.ids) of.set(id, one);
    }
    return [chip, of];
  }));
  const count: CountReactions = (target, emoji, who) => {
    const of = byChip.get(`${target}|${emoji}`);
    if (!of) return EACH(target, emoji, who);
    const seen = new Set<Counted>();
    return who.flatMap((id) => {
      const one = of.get(id);
      if (!one) return [{ ids: [id], heirs: [] }];
      if (seen.has(one)) return [];
      seen.add(one);
      return [{ ids: who.filter((x) => one.ids.includes(x)), heirs: one.heirs }];
    });
  };
  bound.set(l, { set, times, count });
  return count;
}

/** "Wren", or "Ember (from Wren and Kai)" for a count that is somebody else's now. */
export function countedName(c: Counted, name: (id: string) => string): string {
  const recorded = andNames(c.ids.map(name));
  return !c.heirs.length || c.heirs.join() === c.ids.join() ? recorded : `${andNames(c.heirs.map(name))} (from ${recorded})`;
}

/** The count `speaker` is part of: they reacted, or a reaction of theirs would count with it. */
export function countOf(l: Lineage | null | undefined, counts: readonly Counted[], speaker: string | null | undefined): Counted | undefined {
  if (!speaker) return undefined;
  const now = l?.record(speaker, l.at).ids ?? [];
  return counts.find((c) => c.ids.includes(speaker)) ?? counts.find((c) => c.heirs.some((h) => now.includes(h)));
}

/** A tap by `speaker`: their count goes, with everyone's reaction in it, or theirs is added. */
export function tapChange(l: Lineage | null | undefined, counts: readonly Counted[], speaker: string): MemberChange {
  const mine = countOf(l, counts, speaker);
  return mine ? { add: [], remove: mine.ids } : { add: [speaker], remove: [] };
}
