// "Place this change" (IDENTITY §8.5): from who was picked to the ops that take the change's place in the history. It
// starts from the change as corrected, never from the op's own payload; whom to ask about is core's `heirs`. Android's
// `HeldPlace` agrees (`fixtures/identity/held/place_trash.json`).
import type { HeldChange, HeldItem } from './sync/client';

/** An op as `createBatch` and `createUnit` take it; an answer to a held change is about no entity. */
export interface HeldWrite { id: string; kind: string; scope: string; entity_id: string | null; payload: Record<string, unknown> }

/** Someone a change that waits names, who has more than one to read as then, or nobody. */
export interface HeldAsked { member: string; ids: string[]; ended: boolean }
/** Who it was, and on which layer. */
export interface HeldPick { member: string; layer: string }
export type HeldPicks = Record<string, HeldPick[]>;
/** An entry that stays as it is. */
export interface HeldKept { type: string; id: string; layer: string }

/** What placing a change goes by: its `item`, the `others` of the same change (one a restore made), its `front` (null: an
 *  old switch, without one), the time and the `change` as they count, and whom to `ask` about. */
export interface HeldPlacing { item: string; others: string[]; front: string | null; at: number; change: HeldChange; ask: HeldAsked[] }

type Entry = Record<string, unknown> & { subject_type?: string; subject_id?: string; layer_id?: string; is_primary?: boolean };

// chorus_core::sync::MAX_UNIT, checked against the source in held-place-trash.test.ts.
export const MAX_UNIT = 64;
export class PlacementTooLarge extends Error {
  constructor(message = 'This change is too large to place in one go.') { super(message); }
}

export const WHO = 'Pick who this was.';
export const NO_ONE_TO_PICK = 'There is no one to pick. It goes into your history as it reads here.';
export const SOMEONE_ELSE = 'Someone else';
export const STAYS = 'Stays as it is';
export const PRIMARY = 'Primary';

type Names = { name: (id: string) => string; subject: (type: string, id: string) => string; layer: (id: string) => string };
export const asks = (a: Pick<HeldAsked, 'member'>, words: Pick<Names, 'name'>): string => `Who was ${words.name(a.member)}?`;
export const leaves = (a: Pick<HeldAsked, 'member'>, words: Pick<Names, 'name'>): string => `Leave ${words.name(a.member)} out`;
export const layerOf = (id: string, words: Pick<Names, 'name'>): string => `Layer of ${words.name(id)}`;
/** An entry that stays, and whether it will be the primary one. */
export const stays = (k: HeldKept, first: { type: string; id: string } | null, words: Names): string =>
  `${words.subject(k.type, k.id)} (${words.layer(k.layer)})${first && first.type === k.type && first.id === k.id ? ` · ${PRIMARY}` : ''}`;

/** The parts of a change that name somebody; one that adds, moves or removes somebody names them itself. */
export function named(change: HeldChange | undefined): Entry[] {
  if (change?.action === 'switch') return (change.entries as Entry[] | undefined) ?? [];
  if (change?.action === 'add') return change.entry ? [change.entry as Entry] : [];
  return change?.action === 'remove' || change?.action === 'update' ? [change as Entry] : [];
}

/** Those of `heirs` in the order the change names them. */
export function asked(change: HeldChange | undefined, heirs: NonNullable<HeldItem['heirs']>): HeldAsked[] {
  const members = named(change).filter((e) => e.subject_type === 'member').map((e) => e.subject_id!);
  return [...new Set(members)].filter((id) => heirs[id]).map((id) => ({ member: id, ids: heirs[id].ids, ended: heirs[id].ended }));
}

const askedFor = (p: HeldPlacing, e: Entry): HeldAsked | undefined => p.ask.find((a) => e.subject_type === 'member' && e.subject_id === a.member);

export const kept = (p: HeldPlacing): HeldKept[] => named(p.change).filter((e) => !askedFor(p, e))
  .map((e) => ({ type: e.subject_type ?? '', id: e.subject_id ?? '', layer: e.layer_id ?? '' }));

/** A layer is picked only where the change puts somebody on one; a move has its own, a removal none. */
export const layered = (p: HeldPlacing): boolean => p.change.action === 'switch' || p.change.action === 'add';

const pick = (p: HeldPlacing, member: string, id: string): HeldPick =>
  ({ member: id, layer: named(p.change).find((e) => e.subject_type === 'member' && e.subject_id === member)?.layer_id || 'front' });

/** Who is picked when it opens: everyone they are now; nobody for a lineage that ended. */
export const start = (p: HeldPlacing): HeldPicks => Object.fromEntries(p.ask.map((a) => [a.member, a.ids.map((id) => pick(p, a.member, id))]));

/** `rows`: those the sheet lists for `member`, from the top. Who is picked stays in that order, however they were ticked:
 *  the first may become primary. */
export function toggle(p: HeldPlacing, picks: HeldPicks, member: string, id: string, rows: string[]): HeldPicks {
  const now = picks[member] ?? [];
  const next = now.some((k) => k.member === id) ? now.filter((k) => k.member !== id) : [...now, pick(p, member, id)];
  const at = (k: HeldPick) => { const i = rows.indexOf(k.member); return i < 0 ? rows.length : i; };
  return { ...picks, [member]: next.sort((a, b) => at(a) - at(b)) };
}

export const onLayer = (picks: HeldPicks, member: string, id: string, layer: string): HeldPicks =>
  ({ ...picks, [member]: (picks[member] ?? []).map((k) => (k.member === id ? { ...k, layer } : k)) });

/** Why it can't be written yet: only somebody whose lineage ended can be left out. */
export const problem = (p: HeldPlacing, picks: HeldPicks): string | null => (p.ask.some((a) => !a.ended && !picks[a.member]?.length) ? WHO : null);

/** Who will be primary, as it will be written; null when nobody is. */
export function primary(p: HeldPlacing, picks: HeldPicks): { type: string; id: string } | null {
  const e = replacements(p, picks).flatMap(named).find((x) => x.is_primary);
  return e ? { type: e.subject_type ?? '', id: e.subject_id ?? '' } : null;
}

/** They go as one unit (D-547): were a replacement refused and the answer taken, the change would be nowhere.
 *  `configured`: the account has a front system; a replacement needs one, so else Body's comes first (§8.2). */
export function placeOps(p: HeldPlacing, picks: HeldPicks, account: string, configured: boolean, next: () => string): HeldWrite[] {
  if (problem(p, picks)) throw new Error(WHO);
  const op = (kind: string, entity_id: string | null, payload: Record<string, unknown>): HeldWrite => ({ id: next(), kind, scope: `account:${account}`, entity_id, payload });
  const changes = replacements(p, picks);
  const needsBody = !configured && changes.length > 0;
  const size = Number(needsBody) + changes.length + 1 + p.others.length;
  if (size > MAX_UNIT) throw new PlacementTooLarge();
  const define = needsBody ? [op('front.define', account, { name: 'Body' })] : [];
  const placed = changes.map((c) => op('front.change', p.front ?? account, c));
  return [
    ...define, ...placed,
    op('front.review_resolve', null, { review_id: p.item, resolution: 'replaced', by: placed.map((o) => o.id) }),
    // never in `replaces`: a restore's own question is only whether it counts
    ...p.others.map((item) => op('front.review_resolve', null, { review_id: item, resolution: 'apply' })),
  ];
}

function replacements(p: HeldPlacing, picks: HeldPicks): HeldChange[] {
  const own = Object.fromEntries(Object.entries(p.change).filter(([k, v]) => k !== 'based_on' && k !== 'notify' && v !== null && v !== undefined)) as HeldChange;
  const written = (fields: Record<string, unknown>): HeldChange => ({ ...own, ...fields, effective_at: p.at, history_only: true, replaces: [p.item] });
  if (own.action === 'switch') {
    const entries = placedEntries(p, picks);
    return !entries.length && p.ask.length ? [] : [written({ entries })];
  }
  const who = named(own).map((e) => askedFor(p, e)).find((a) => a);
  if (!who) return [written({})];
  const members = [...new Map((picks[who.member] ?? []).map((k) => [k.member, k])).values()];
  return members.map((k, i) => {
    // the first alone: each addition as primary takes it from the one before
    if (own.action === 'add') return written({ entry: { ...(own.entry as Entry), subject_id: k.member, layer_id: k.layer, ...(i ? { is_primary: false } : {}) } });
    const one = written({ subject_id: k.member });
    if (i) delete one.is_primary;
    return one;
  });
}

/** The switch with whoever was picked in the place of the one asked about: everybody once, and one primary at most. */
function placedEntries(p: HeldPlacing, picks: HeldPicks): Entry[] {
  const there = new Set(kept(p).filter((k) => k.type === 'member').map((k) => k.id));
  const was = named(p.change).find((e) => e.is_primary);
  const whom = was && askedFor(p, was);
  const first = whom ? picks[whom.member]?.[0]?.member : was?.subject_id;
  return named(p.change).flatMap((e): Entry[] => {
    const who = askedFor(p, e);
    if (!who) return [{ ...e }];
    return (picks[who.member] ?? []).filter((k) => !there.has(k.member) && there.add(k.member)).map((k) => ({ ...e, subject_id: k.member, layer_id: k.layer }));
  }).map((e) => ({ ...e, is_primary: !!was && e.subject_id === first && e.subject_type === was.subject_type }));
}
