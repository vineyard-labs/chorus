// What making, changing and ending a dual writes (IDENTITY §5.4.1, §5.5; slice D1b). Pure: ids and
// the time come in, ops come out, written by the sheet as one batch. Android builds the same ops.
import { membership } from './data';
import type { Dual } from './duals';
import { andNames, dateText } from './lineage';
import { linkLoops, subsystemOf } from './member-directory';
import type { Projection } from './sync/client';

export interface DualOp { id: string; kind: string; scope: string; entity_id: string | null; payload: Record<string, unknown> }
export interface Template { id: string; patches: Record<string, unknown>[] }
export const MAX_ENDS = 32;
export const PICK_ONE = 'Pick at least one alternate.';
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

export function writeDual(w: Writer, d: Draft): DualOp[] {
  const ops: DualOp[] = [];
  const change = changeOf(d);
  const rows = d.from.flatMap((x) => x.rows);
  if (change === 'new' || change === 'replace') {
    if (!w.hasType) for (const patch of w.template.patches) ops.push(op(w, 'reltype.set', w.template.id, patch));
    for (const r of rows) ops.push(op(w, 'relationship.set', r.id, { until_at: d.at }));
    const since = change === 'new' ? d.since : d.at;
    const until = d.from[0]?.until ?? null;
    ops.push(op(w, 'relationship.set', w.newId(), {
      visibility: { mode: 'private' }, ...d.from[0]?.keeps, form: 'v2', type_id: w.template.id, ends: peers(d.ends),
      ...(since === null ? {} : { since_at: since }), ...(until !== null && until > d.at ? { until_at: until } : {}), ...(rows.length ? { supersedes: rows[0].id } : {}),
    }));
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
/** The dual was a mistake: it goes with the earlier rows it replaced, as Trash would (tombstones). */
export const removeDual = (w: Writer, d: Dual): DualOp[] => [...d.rows.map((r) => r.id), ...d.past].map((id) => op(w, 'relationship.delete', id, {}));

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
/** IDENTITY §13.1's fixed sentence. */
export const laterText = (who: string[]): string => `${andNames(who)} share chats, speak in each other's chats, and count as each other for @front, reads and alerts.`;
/** Said before saving a change that ends something. */
export const replaceText = (who: string[], at: number | null): string =>
  `${at === null ? `The dual as it was ends now, and one with ${andNames(who)} starts.` : `The dual as it was ends on ${dateText(at)}, and one with ${andNames(who)} starts then.`} The old one stays in their records.`;
