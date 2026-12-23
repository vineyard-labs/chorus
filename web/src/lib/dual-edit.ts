// What making, changing and ending a dual writes (IDENTITY §5.4.1, §5.5; slice D1b). Pure: ids and
// the time come in, ops come out, written by the sheet as one batch. Android builds the same ops.
import { core } from './core';
import { membership, storedRelationship } from './data';
import { sameRows, type Dual, type Duals } from './duals';
import type { ProposedRow } from './identity-device';
import { andNames, dateText } from './lineage';
import { linkLoops, subsystemOf } from './member-directory';
import type { Projection } from './sync/client';

export interface DualOp { id: string; kind: string; scope: string; entity_id: string | null; payload: Record<string, unknown> }
export interface Template { id: string; patches: Record<string, unknown>[] }
export const MAX_ENDS = 32;
export const PICK_ONE = 'Pick at least one alternate.';
export const CHANGED = 'This dual changed on another device. Open it again.';
export const TOO_MANY = `A dual can have up to ${MAX_ENDS} alternates.`;

export interface Draft {
  /** The duals this one is made from: none for a new one, several when someone picked already had one. */
  from: Dual[];
  /** Stored ids, the one usually shown first. */
  ends: string[];
  /** A new dual's start, when one was given. */
  since: number | null;
  /** When a change to an existing one takes effect; now when none was given. */
  at: number;
  /** Members to link to a subsystem group the others already have (D-521). */
  share: { group: string; members: string[] } | null;
}
interface Writer { account: string; template: Template; hasType: boolean; newId: () => string }
/** Who writes for `account` over this projection. */
export const writerOf = (p: Projection, account: string, newId: () => string): Writer => {
  const template = core.dualTemplate(account);
  return { account, template, hasType: !!p.rows.relationship_type?.[template.id]?.exists, newId };
};

const op = (w: Writer, kind: string, entity_id: string | null, payload: Record<string, unknown>): DualOp =>
  ({ id: w.newId(), kind, scope: `account:${w.account}`, entity_id, payload });
const same = (a: string[], b: string[]) => a.length === b.length && a.every((x) => b.includes(x));
const peers = (ids: string[]) => ids.map((id) => ({ role: 'peer', kind: 'member', id }));

/** 'none': nothing about the dual itself changes; 'order': only who is usually shown, an edit in
 *  place; 'replace': who is in it changes, so the old rows end and a fresh one starts (§5.5). */
export function changeOf(d: Pick<Draft, 'from' | 'ends'>): 'new' | 'none' | 'order' | 'replace' {
  if (!d.from.length) return 'new';
  const [dual, ...more] = d.from;
  if (more.length || !same(d.ends, dual.ends.map((e) => e.id))) return 'replace';
  if (d.ends[0] === dual.ends[0].id || dual.members[0] === dual.ends.find((e) => e.id === d.ends[0])?.now[0]) return 'none';
  // the leading row decides: reordering it is enough when it names them
  return dual.rows[0].ends.includes(d.ends[0]) ? 'order' : 'replace';
}

/** The fresh row a new dual or a replacement starts (§5.5), without its form marker: what Save writes
 *  and what "What this dual does" reads, so the two can never differ. */
function successor(d: Pick<Draft, 'from' | 'ends' | 'since' | 'at'>, type: string, change: 'new' | 'replace'): Record<string, unknown> {
  const rows = d.from.flatMap((x) => x.rows);
  const since = change === 'new' ? d.since : d.at;
  const until = d.from[0]?.until ?? null;
  return {
    visibility: { mode: 'private' }, ...d.from[0]?.keeps, type_id: type, ends: peers(d.ends),
    ...(since === null ? {} : { since_at: since }), ...(until !== null && until > d.at ? { until_at: until } : {}), ...(rows.length ? { supersedes: rows[0].id } : {}),
  };
}

/** The dual as Save would leave it, for core's sentences: the row Save writes (a fresh one, or the
 *  leading row reordered in place); `type` is the template, for an account that has no dual yet. */
export function proposedDual(p: Projection, account: string, d: Pick<Draft, 'from' | 'ends' | 'since' | 'at'>): { row: ProposedRow; type: ProposedRow } {
  const { id, patches } = core.dualTemplate(account);
  const type = { id, fields: Object.assign({}, ...patches) };
  const change = changeOf(d);
  if (change === 'new' || change === 'replace') return { row: { id: 'new', fields: successor(d, id, change) }, type };
  const lead = d.from[0].rows[0].id;
  return { row: { id: lead, fields: { ...storedRelationship(p, lead)?.fields, ends: peers(d.ends) } }, type };
}

export function writeDual(w: Writer, d: Draft): DualOp[] {
  if (d.ends.length < 2 || d.ends.length > MAX_ENDS || new Set(d.ends).size < d.ends.length) throw new Error(d.ends.length > MAX_ENDS ? TOO_MANY : PICK_ONE);
  const ops: DualOp[] = [];
  const change = changeOf(d);
  const rows = d.from.flatMap((x) => x.rows);
  if (change === 'new' || change === 'replace') {
    if (!w.hasType) for (const patch of w.template.patches) ops.push(op(w, 'reltype.set', w.template.id, patch));
    for (const r of rows) ops.push(op(w, 'relationship.set', r.id, { until_at: d.at }));
    ops.push(op(w, 'relationship.set', w.newId(), { ...successor(d, w.template.id, change), form: 'v2' }));
  } else if (change === 'order') {
    const { id, ends } = rows[0];
    ops.push(op(w, 'relationship.set', id, { ends: peers([d.ends[0], ...ends.filter((e) => e !== d.ends[0])]) }));
  }
  for (const m of d.share?.members ?? []) ops.push(op(w, 'pref.set', null, { device: '', key: `member_subsystem:${m}`, value: d.share!.group }));
  return ops;
}

/** They stopped being a dual at `at`: every row of it ends then, and stays as the record. */
export const endDual = (w: Writer, d: Dual, at: number): DualOp[] => d.rows.map((r) => op(w, 'relationship.set', r.id, { until_at: at }));
/** An end that was a mistake. */
export const reviveDual = (w: Writer, d: Dual): DualOp[] => d.rows.map((r) => op(w, 'relationship.set', r.id, { until_at: null }));
/** The dual was a mistake: its own rows go, as Trash would (tombstones), and no other. The ones it
 *  took the place of come back where asked (`back`), until it ended itself. */
export const removeDual = (w: Writer, d: Dual, back: Dual[] = []): DualOp[] => [
  ...d.rows.map((r) => op(w, 'relationship.delete', r.id, {})),
  ...back.flatMap((b) => b.rows.map((r) => op(w, 'relationship.set', r.id, { until_at: d.until }))),
];

/** Why these duals can't be written to, asked of the latest rows right before any write: one of
 *  them is not as it was on screen, or one of `members` is now in a dual that is not one of them. */
export const changedSince = (latest: Duals | null, on: Dual[], members: string[] = []): string | null =>
  on.every((d) => latest?.stands(d)) && members.every((m) => (latest?.of(m) ?? []).every((d) => on.some((o) => sameRows(o, d)))) ? null : CHANGED;
/** Why these ended ones can't come back, or null: a dual in force holds one of their members. */
export function blockedBy(latest: Duals | null, back: Dual[], until: number | null, gone: Dual | null, name: (id: string) => string): string | null {
  for (const d of back) {
    const way = latest?.inTheWay(d, until, gone);
    if (way) return `${name(way.member)} already has a dual with ${andNames(way.others.map(name))}. End that one first.`;
  }
  return null;
}

/** Why `at` can't be when these duals change or end, or null. */
export function dateProblem(at: number, from: Dual[], now: number): string | null {
  if (at > now) return "Choose a date that isn't in the future.";
  const start = Math.max(-Infinity, ...from.flatMap((d) => d.rows.map((r) => r.since ?? -Infinity)));
  return at <= start ? `This dual started on ${dateText(start)}. Choose a later date.` : null;
}

export type Offer = { kind: 'share'; group: string; owner: string; members: string[]; blocked: string[] } | { kind: 'several' } | null;
/** One subsystem for all of them (D-521), when somebody just added has none and the others agree on one. */
export function subsystemOffer(p: Projection, account: string, members: string[], added: string[]): Offer {
  if (!added.length) return null;
  const groups = new Map(members.map((m) => [m, subsystemOf(p, account, m)?.id]));
  const distinct = [...new Set([...groups.values()].filter((g): g is string => !!g))];
  if (!distinct.length) return null;
  if (distinct.length > 1) return { kind: 'several' };
  const [group] = distinct;
  const isNew = members.some((m) => added.includes(m) && groups.get(m)); // they brought the subsystem: everyone else may share it
  const without = members.filter((m) => !groups.get(m) && (isNew || added.includes(m)));
  if (!without.length) return null;
  const inside = membership(p).get(group) ?? new Set<string>();
  const ok: string[] = [];
  const blocked: string[] = [];
  for (const m of without) {
    // two people inside it can't both hold it: each would be inside the other
    const twice = inside.has(m) && [...members.filter((x) => groups.get(x)), ...ok].some((x) => inside.has(x));
    (twice || linkLoops(p, account, m)(group) ? blocked : ok).push(m);
  }
  return { kind: 'share', group, owner: members.find((m) => groups.get(m))!, members: ok, blocked };
}

/** All of them contain one and the same subsystem. */
export const shareOne = (p: Projection, account: string, members: string[]): boolean => {
  const groups = members.map((m) => subsystemOf(p, account, m)?.id);
  return groups.length > 1 && !!groups[0] && groups.every((g) => g === groups[0]);
};

/** "San Tiago shares Foxglove's subsystem". */
export const sharesText = (who: string[], owner: string): string => `${andNames(who)} ${who.length === 1 ? 'shares' : 'share'} ${owner}'s subsystem`;
/** Said before saving a change that ends something. */
export const replaceText = (who: string[], at: number | null): string =>
  `${at === null ? `The dual as it was ends now, and one with ${andNames(who)} starts.` : `The dual as it was ends on ${dateText(at)}, and one with ${andNames(who)} starts then.`} The old one stays in their records.`;
