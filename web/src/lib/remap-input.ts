// What core's remap preview is asked with (IDENTITY §4.6, slice I3b): this device's copy of the
// account as `identity::Config`, its chats and its other references. Nothing is worked out here;
// the server builds the same `Config` from its tables (`access/identity.rs` `load_config`).
import { channels, memberListItems, memberLists, members, reactions, spaces } from './data';
import type { CurrentFrontSystem, FrontHistoryRow } from './core/fronts';
import { closedAt, pollOf } from './polls';
import { maintainerOf, payloadEntries, type Answers, type Archive, type Draft, type PastSwitches, type SwitchRef } from './remap';
import { readSetting } from './room-speakers';
import type { Projection } from './sync/client';

type Rows = Record<string, { exists: boolean; fields: Record<string, unknown> }>;
type Json = Record<string, unknown>;

/** Core `identity::remap::Preview`. */
export interface Preview {
  settled: boolean;
  rounds: { stage: number; rounds: number; settled: boolean; closed: string[][] }[];
  members: { entry: string; from: string[]; to: string[]; mode: string; past: string; past_default: string; archive: Archive[]; create: string[] }[];
  swapped: string[];
  gains: { heir: string; what: What; id: string; via: string; count?: number }[];
  losses: { member: string; what: What; id: string }[];
  dangling: { what: What; id: string; members: string[]; fate: 'no_longer_present' | 'maintainer' | 'inactive' }[];
  converging: { heir: string; from: string[]; polls: number; reactions: number; counts: 'merged' | 'split' }[];
  handles: { entry: string; member: string; handles: string[]; choice: 'keep' | 'pass' }[];
  conflicts: Conflict[];
  bounded: { until_at: number; kept: { member: string; heirs: string[]; switches: number }[]; expires: { member: string; during: string[]; after: string[] }[] } | null;
  fronting: string[];
  past_switches: PastSwitches[];
}
export type What = 'chat' | 'private_chat' | 'contains' | 'relation' | 'list' | 'group' | 'sticky' | 'notify_rule';
export type Conflict =
  | { kind: 'overlap'; remap: string; members: string[] }
  | { kind: 'missing'; members: string[] }
  | { kind: 'degenerate' | 'set_aside'; relation: string }
  | { kind: 'also_inside'; entry: string; member: string; container: string };

/** One edit inside a remap's v2 plan (D-548). */
export type RemapPlanEdit =
  | { kind: 'member.archive'; entity_id: string; payload: Record<string, unknown> }
  | { kind: 'handle.move'; payload: { handle: string; from: string; to: string } }
  | { kind: 'group.add_member'; entity_id: string; payload: { member_id: string } };

/** What the server unpacks when a v2 remap first applies (D-548). */
export interface RemapPlan {
  edits: RemapPlanEdit[];
  trash: string[];
}

export interface RemapUnpackedOutcome {
  result: string;
  why?: string;
  indexes: number[];
}

export interface RemapUnpackedPart {
  part: string;
  outcomes: RemapUnpackedOutcome[];
}

/** A recorded remap as the replica's `remaps()` reads it. */
export interface RecordedRemap {
  id: string;
  effective_at: number;
  until_at: number | null;
  scope: 'full' | 'partial' | 'local';
  root: string | null;
  entries: { id: string; from: string[]; to: string[]; mode: string; past: string; counts: string; handles: string }[];
  reversed: boolean;
  companions: { id: string; kind: string; entity_id: string | null }[];
  plan?: RemapPlan;
  unpacked?: RemapUnpackedPart[];
  /** Its create, a companion or a reversal is still on its way to the server. */
  pending?: true;
}

/** When each recorded remap starts, to date a held reversal of one. */
export const remapTimes = (source: { remaps: () => RecordedRemap[] }): Pick<RecordedRemap, 'id' | 'effective_at'>[] =>
  source.remaps().map(({ id, effective_at }) => ({ id, effective_at }));

/** Plan metadata only (id, plan, unpacked — never lineage entries) for Sync issues (D-443, REMAP_SHEET §10). */
export const remapPlans = (source: { remaps?: () => RecordedRemap[] }): Pick<RecordedRemap, 'id' | 'plan' | 'unpacked'>[] =>
  (source.remaps?.() ?? []).map(({ id, plan, unpacked }) => ({ id, plan, unpacked }));

/** Account-wide prefs under a prefix; a pending local change wins over the stamped row. */
function prefsUnder(p: Projection, accountId: string, prefix: string): Map<string, unknown> {
  const stamped = new Map<string, unknown>();
  const pending = new Map<string, unknown>();
  for (const [key, row] of Object.entries((p.rows.pref ?? {}) as Rows)) {
    const [account, device, ...rest] = key.split('|');
    const name = rest.join('|');
    if (device || (account && account !== accountId) || !name.startsWith(prefix) || !row.exists) continue;
    (account ? stamped : pending).set(name.slice(prefix.length), row.fields.value);
  }
  return new Map([...stamped, ...pending]);
}

/** The account's own member rows (a friend's member card is in the same table). */
export function ownMembers(p: Projection, accountId: string) {
  const rows = (p.rows.member ?? {}) as Rows;
  return members(p).filter((m) => {
    const by = rows[m.id]?.fields.created_by_account_id;
    return (!m.account_id || m.account_id === accountId) && (!by || by === accountId);
  });
}

type Switch = Pick<FrontHistoryRow, 'id' | 'occurred_at' | 'retracted'> & { kind: string; entries: { subject_type: string; subject_id: string }[] };

/** Every recorded switch that names a member: a whole switch or an added entry of theirs, not in
 *  Trash, on any front, deleted fronts too. The one list the preview counts and Trash moves. */
export function switchesByMember(fronts: { front: string | null; switches: Switch[] }[]): Record<string, SwitchRef[]> {
  const out: Record<string, SwitchRef[]> = {};
  for (const { front, switches } of fronts)
    for (const s of switches) {
      if (s.retracted || (s.kind !== 'switch' && s.kind !== 'add')) continue;
      for (const id of new Set(s.entries.filter((e) => e.subject_type === 'member').map((e) => e.subject_id)))
        (out[id] ??= []).push({ id: s.id, front, at: s.occurred_at });
    }
  return out;
}

/** The fronts to read switches from; an account without named fronts has one, as undo writes it. */
export function recordedFronts(
  p: Projection, accountId: string, history: (front: string) => { saved: { switches: Switch[] } } | null,
): { front: string | null; switches: Switch[] }[] {
  const named = p.front_systems?.[accountId];
  if (!named) return [{ front: null, switches: p.fronts[accountId]?.switches ?? [] }];
  return Object.keys(named.system.fronts).map((front) => ({ front, switches: history(front)?.saved.switches ?? [] }));
}

function presence(p: Projection, accountId: string): CurrentFrontSystem['system'] | Json {
  const named = p.front_systems?.[accountId];
  if (named) return named.system;
  const own = (p.fronts[accountId]?.current ?? []).map((e) => ({ subject_type: e.subject_type, subject_id: e.subject_id, layer_id: e.level, is_primary: e.is_primary }));
  return { layers: {}, fronts: { [accountId]: { id: accountId, name: 'Body', own, authorship_layers: null, notification_layers: null } } };
}

// Core filters account rows inside the shared device loader. Keep unrelated
// tables, including message bodies, out of the local preview input.
function identityRows(p: Projection) {
  const { member, member_group, relationship_type, relationship, pref } = p.rows;
  return { rows: { member, member_group, relationship_type, relationship, pref },
    sets: { group_membership: p.sets.group_membership } };
}

/** The members' chats: the only ones a list of members closes (D-097, D-098). */
function chats(p: Projection): Json {
  const kind = new Map(spaces(p).map((s) => [s.id, s.kind]));
  return Object.fromEntries(channels(p).filter((c) => c.kind === 'member_dm').map((c) => [c.id, {
    id: c.id, kind: c.kind, space: kind.get(c.space_id) ?? 'shared',
    listed: c.invalid_membership ? null : (c.member_ids ?? []), archived: c.archived, deleted: false,
  }]));
}

function tally(into: Record<string, number>, member: string) { into[member] = (into[member] ?? 0) + 1; }

/** Everything the preview reads that is not the answers, gathered once per open sheet and
 *  projection: nothing here changes while the person answers. */
export function previewBase(p: Projection, accountId: string, remaps: RecordedRemap[], switches: Record<string, SwitchRef[]>, now: number) {
  const own = ownMembers(p, accountId);
  const ours = new Set(own.map((m) => m.id));
  const polls: Record<string, number> = {};
  for (const [key, row] of Object.entries((p.rows.poll_vote ?? {}) as Rows)) {
    const [parent, member] = key.split('|');
    const poll = ours.has(member) && Array.isArray(row.fields.choices) && row.fields.choices.length ? pollOf(p, parent) : null;
    const closed = poll && closedAt(p, parent, poll);
    if (poll && (closed === null || (closed as number) > now)) tally(polls, member);
  }
  const reacted: Record<string, number> = {};
  for (const byEmoji of reactions(p).values()) for (const ids of byEmoji.values()) for (const id of ids) if (ours.has(id)) tally(reacted, id);
  const listed = memberListItems(p);
  const sticky: Record<string, string[]> = {};
  for (const [channel, value] of prefsUnder(p, accountId, 'autoproxy:')) {
    const s = readSetting(value);
    const ids = s.mode === 'member' && s.member ? [s.member] : s.mode === 'members' ? s.members : [];
    if (ids.length) sticky[`autoproxy:${channel}`] = ids;
  }
  const rules: Record<string, number> = {};
  for (const [member, value] of prefsUnder(p, accountId, 'notify_member:'))
    if (ours.has(member) && value && typeof value === 'object') rules[member] = Object.values(value).filter((v) => v != null).length;
  return {
    at: now,
    config: { account_id: accountId, lineage: { remaps } },
    projection: identityRows(p),
    presence: presence(p, accountId),
    chats: chats(p),
    inputs: {
      lists: Object.fromEntries(memberLists(p).map((l) => [l.id, [...(listed.get(l.id) ?? [])].sort()])),
      sticky,
      notify_rules: Object.fromEntries(Object.entries(rules).filter(([, n]) => n > 0)),
      handles: Object.fromEntries(own.filter((m) => m.handles?.length).map((m) => [m.id, m.handles!])),
      switches: Object.fromEntries(Object.entries(switches).map(([m, list]) => [m, list.map((s) => s.at)])),
      polls, reactions: reacted,
    },
  };
}
export type PreviewBase = ReturnType<typeof previewBase>;

/** One preview: the base with the draft and the two answers that change what is written. */
export function previewInput(base: PreviewBase, remapId: string, draft: Draft, answers: Pick<Answers, 'archive'>, archiveSwapped: boolean): Json {
  return {
    ...base,
    inputs: { ...base.inputs, archive: answers.archive, archive_swapped: archiveSwapped },
    remap: {
      id: remapId, effective_at: draft.effective_at, until_at: draft.until_at, scope: draft.scope,
      root: draft.scope === 'local' ? draft.root : null, entries: payloadEntries(draft.entries), ...maintainerOf(draft),
    },
  };
}
