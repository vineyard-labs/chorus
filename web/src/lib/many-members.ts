// One action as several of our members at once (D-142; Android's ManyMembers): hold a heart, a
// reaction or a poll option and choose who does it. Each member's part is still its own op, as if
// each had tapped it, so nothing new is stored or revealed.
import { members, type MemberRow } from './data';
import { bodyAuthor } from './front-view';
import { lineageOf } from './lineage';
import { canWriteAs } from './posts';
import type { Projection } from './sync/client';
import type { Poll } from './polls';

export interface MemberChange { add: string[]; remove: string[] }

/** What the person changed in the sheet, and nothing else: whoever they left alone stays as they are
 *  when it is saved, also if that changed on another device while the sheet was open. */
export type Touched = ReadonlyMap<string, boolean>;
/** `ids` are to have it if they are in `on`. As it is already: no change of theirs (any more). */
export function touch(touched: Touched, had: ReadonlySet<string>, ids: readonly string[], on: ReadonlySet<string>): Touched {
  const next = new Map(touched);
  for (const id of ids) if (on.has(id) === had.has(id)) next.delete(id); else next.set(id, on.has(id));
  return next;
}
/** How `id` shows in the sheet. */
export const ticked = (touched: Touched, had: ReadonlySet<string>, id: string): boolean => touched.get(id) ?? had.has(id);

/** Who to add and who to take back, in `order`, over who has it now. */
export function memberChange(order: readonly string[], had: ReadonlySet<string>, touched: Touched): MemberChange {
  return { add: order.filter((id) => ticked(touched, had, id) && !had.has(id)), remove: order.filter((id) => had.has(id) && !ticked(touched, had, id)) };
}

/** The votes to write when `chosen` (of `order`) should pick `option`: each member whose choice
 * changes, with their whole next choice. Single choice moves a vote there; multiple choice adds it
 * beside the others; leaving someone out takes only `option` back. */
export function votesFor(poll: Poll, choicesOf: (member: string) => string[], order: string[], option: string,
  chosen: Set<string>): [string, string[]][] {
  const out: [string, string[]][] = [];
  for (const id of order) {
    const now = choicesOf(id);
    if (chosen.has(id) && !now.includes(option)) out.push([id, poll.multiple ? [...now, option] : [option]]);
    else if (!chosen.has(id) && now.includes(option)) out.push([id, now.filter((c) => c !== option)]);
  }
  return out;
}

/** Our members who may act (not archived, deleted or another account's). */
export function actors(p: Projection, account: string): MemberRow[] {
  return members(p).filter((m) => canWriteAs(p, m.id, account));
}

/** Who a tap on a post acts as (Android's PostReactions.speaker): whoever fronts, as who they are now; nobody
 *  fronts: the first of ours by the name shown. Never somebody who is another member now. */
export function postSpeaker(p: Projection, account: string): string | null {
  const lineage = lineageOf(p, account);
  const active = actors(p, account);
  const now = lineage && new Set(lineage.currentIds(active.map((m) => m.id)));
  const live = now ? active.filter((m) => now.has(m.id)) : active;
  const front = bodyAuthor(p, account);
  const heir = front && (lineage ? lineage.current(front)[0] : front);
  if (heir && live.some((m) => m.id === heir)) return heir;
  const key = (m: MemberRow) => (m.display_name ?? m.name).toLowerCase();
  const before = (a: MemberRow, b: MemberRow) => (key(a) === key(b) ? a.id < b.id : key(a) < key(b));
  return live.length ? live.reduce((a, b) => (before(b, a) ? b : a)).id : null;
}

/** Who fronts now, for the sheet's Fronting pick. */
export { countedFronting as frontingIds } from './identity-device';

/** A member as the round face draws them. */
export const faceOf = (m: MemberRow) => ({ type: 'member' as const, id: m.id, name: m.display_name ?? m.name, color: m.color,
  glyph: m.sigils[0] ?? m.name[0] ?? '?', blob: m.avatar_blob ?? undefined });
export const isDark = () => typeof document === 'undefined' || document.documentElement.dataset.theme !== 'light';
