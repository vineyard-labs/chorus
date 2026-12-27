// The remap sheet's payloads and words, without the projection (IDENTITY §4.1, §4.11, slice I3b).
// Core answers what a remap does (`remapPreview`); this only builds what is written and the lines
// about it. `fixtures/remap_batch/` pins the batches for web and Android; the words are
// docs/REMAP_SHEET.md's, the same on both.

import type { RecordedRemap, RemapPlanEdit } from './remap-input';

export type Mode = 'dormant' | 'recreated' | 'replaced' | 'shared' | 'unknown' | 'ended';
export type Past = 'keep' | 'heirs' | 'both';
export type Scope = 'full' | 'partial' | 'local';

export interface Entry {
  id: string;
  from: string[];
  to: string[];
  mode: Mode | null;
  past: Past;
  counts: 'merged' | 'split';
  handles: 'keep' | 'pass';
  /** Which heir gets passed handles; the first when absent. Never in the payload. */
  pass_to?: string;
}

export interface Draft {
  scope: Scope;
  root: string | null;
  effective_at: number | null;
  until_at: number | null;
  entries: Entry[];
  new_members: { id: string; name: string }[];
  /** Who keeps the private chats of a member who ended open (§4.5). */
  maintainer?: string | null;
}

export interface Answers {
  /** The person's own archive ticks; a member without one keeps the preview's. */
  archive: Record<string, boolean>;
  /** Heirs to add to a group too (§4.4). */
  groups: { group: string; member: string }[];
  /** Members whose counted switches move to Trash. */
  trash: string[];
}

/** One recorded switch that names a member. `front` is null without named fronts. */
export interface SwitchRef { id: string; front: string | null; at: number }

export interface PastSwitches { entry: string; member: string; heirs: string[]; count: number; first: number; last: number }
export interface Archive { member: string; ticked: boolean; beyond_us: boolean }

export interface BatchInput {
  account_id: string;
  remap_id: string;
  op_ids: string[];
  /** When true (held review on or `ident3` granted), write a v2 plan batch (D-548). */
  plan_mode?: boolean;
  members: Record<string, { name: string; active: boolean }>;
  /** Local only: everyone inside the root. */
  inside?: string[];
  draft: Draft;
  answers: Answers;
  preview: { members: { entry: string; archive: Archive[]; create: string[] }[]; past_switches: PastSwitches[] };
  handles: Record<string, string[]>;
  switches: Record<string, SwitchRef[]>;
}

export interface BatchOp { id: string; kind: string; scope: string; entity_id: string; payload: Record<string, unknown> }

// ─── words ──────────────────────────────────────────────────────────────────────────────────────

export const MODES: { mode: Mode; label: string; line: string }[] = [
  { mode: 'dormant', label: 'Goes dormant', line: 'They rest. Their name and history stay theirs.' },
  { mode: 'recreated', label: 'Created again, keeping their history', line: 'A new version of them carries on with their history and chats.' },
  { mode: 'replaced', label: 'Replaced by someone new', line: 'Someone else takes over their place, history and chats.' },
  { mode: 'shared', label: 'Partly replaced (both carry on)', line: 'They stay, and someone else shares their place, history and chats.' },
  { mode: 'unknown', label: 'Unknown for now', line: "You're not sure yet. They keep their name, history and chats." },
  { mode: 'ended', label: 'Lineage ended', line: 'Nobody takes over. Their history stays as it was written.' },
];

export const HALF_DATE = 'Finish the date and time, or clear it.';
export const STALE = 'Something changed while you were looking. Nothing was recorded; check it over again.';
export const TOO_BIG = 'This remap is too big to record at once. Split it into smaller ones.';
const MAX_ENTRIES = 500;
const MAX_COMPANIONS = 5000;
const MAX_HANDLES = 5;
const MAX_EDITS = 250;
const MAX_TRASH = 5000;
const MAX_PAYLOAD_BYTES = 256 * 1024;
const UTF8 = new TextEncoder();

/** Whether the remap sheet writes a v2 plan batch (H4: survives cold offline starts). */
export const remapPlanMode = (heldOn: boolean, mayWriteIdent3: boolean): boolean => heldOn || mayWriteIdent3;

export const hasHeirs = (mode: Mode | null): boolean => mode === 'recreated' || mode === 'replaced' || mode === 'shared';

/** §4.1's default for what earlier records show. */
export const pastDefault = (mode: Mode): Past => (mode === 'shared' ? 'both' : hasHeirs(mode) ? 'heirs' : 'keep');

export const modeLabel = (mode: string | null): string => MODES.find((m) => m.mode === mode)?.label ?? '';

/** "Wren", "Wren and Kai", "Wren, Kai and Moss"; past five, three and how many more. */
export function names(list: string[]): string {
  if (list.length > 5) return `${list.slice(0, 3).join(', ')} and ${list.length - 3} more`;
  return list.length < 2 ? (list[0] ?? '') : `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}`;
}

/** "Wren → Ember · Replaced by someone new". */
export function changeLine(e: Pick<Entry, 'from' | 'to' | 'mode'>, name: (id: string) => string): string {
  const who = names(e.from.map(name));
  const heirs = names(e.to.map(name));
  const left = !heirs ? who : e.mode === 'shared' ? `${who} + ${heirs}` : `${who} → ${heirs}`;
  return e.mode ? `${left} · ${modeLabel(e.mode)}` : left;
}

/** Everyone a full remap must still name: active members on neither side of any change. */
export function stillToName(draft: Draft, members: BatchInput['members']): string[] {
  const named = new Set(draft.entries.flatMap((e) => [...e.from, ...e.to]));
  return Object.keys(members).filter((id) => members[id].active && !named.has(id));
}

/** "Count as one" off for one heir: a shared heir counts alike everywhere, so the choice reaches
 *  every change joined to it through an heir (core refuses a mix). */
export function withCounts(entries: Entry[], heir: string, counts: Entry['counts']): Entry[] {
  const heirs = new Set([heir]);
  const hit = new Set<string>();
  for (let grew = true; grew; ) {
    grew = false;
    for (const e of entries) {
      if (hit.has(e.id) || !(e.to.some((h) => heirs.has(h)) || e.from.includes(heir))) continue;
      hit.add(e.id);
      for (const h of e.to) heirs.add(h);
      grew = true;
    }
  }
  return entries.map((e) => (hit.has(e.id) ? { ...e, counts } : e));
}

// ─── what is written ────────────────────────────────────────────────────────────────────────────

/** The member's recorded switches the preview counted: from its first to its last (§4.11). `null`
 *  when they aren't as many as it said, so nothing it didn't mention ever moves. */
function counted(i: BatchInput, member: string): SwitchRef[] | null {
  const rows = i.preview.past_switches.filter((p) => p.member === member);
  const first = Math.min(...rows.map((r) => r.first));
  const last = Math.max(...rows.map((r) => r.last));
  const hit = (i.switches[member] ?? []).filter((s) => s.at >= first && s.at <= last);
  return hit.length === rows.reduce((n, r) => n + r.count, 0) ? hit : null;
}

/** Handles as they would be: removals, then what each heir has afterwards. */
function handleMoves(i: BatchInput): { off: string[]; on: Map<string, string[]> } {
  const off: string[] = [];
  const on = new Map<string, string[]>();
  for (const e of i.draft.entries) {
    if (e.handles !== 'pass' || !e.to.length) continue;
    const heir = e.pass_to && e.to.includes(e.pass_to) ? e.pass_to : e.to[0];
    for (const m of e.from) {
      const own = i.handles[m] ?? [];
      if (!own.length) continue;
      off.push(m);
      on.set(heir, [...(on.get(heir) ?? []), ...own]);
    }
  }
  for (const [heir, passed] of on) on.set(heir, [...(off.includes(heir) ? [] : (i.handles[heir] ?? [])), ...passed]);
  return { off, on };
}

type ProblemInput = Pick<BatchInput, 'members' | 'inside' | 'draft' | 'handles'>;

/** What is wrong with one change, or null. `others`: the other changes. */
export function entryProblem(i: Pick<ProblemInput, 'members' | 'inside' | 'draft'>, e: Entry, others: Entry[]): string | null {
  const fresh = new Map(i.draft.new_members.map((n) => [n.id, n.name.trim()]));
  const name = (id: string) => fresh.get(id) || i.members[id]?.name || 'Someone';
  if (!e.from.length) return 'Pick who changed.';
  if (!e.mode) return `Choose what happened to ${names(e.from.map(name))}.`;
  if (hasHeirs(e.mode) && !e.to.length) return 'Pick who takes over, or name a new member.';
  if (e.to.some((id) => fresh.get(id) === '')) return 'Give the new member a name.';
  const twice = e.from.find((id) => others.some((o) => o.from.includes(id)));
  if (twice) return `${name(twice)} is in two changes. Keep one.`;
  const self = e.from.find((id) => e.to.includes(id));
  if (self) return `${name(self)} can't take over from themselves. Choose “Partly replaced” instead.`;
  const outside = i.draft.scope === 'local' && e.from.find((id) => !(i.inside ?? []).includes(id));
  if (outside) return `${name(outside)} isn't inside ${name(i.draft.root ?? '')}.`;
  const gone = e.to.find((id) => !fresh.has(id) && !i.members[id]?.active);
  return gone ? `${name(gone)} is archived. Unarchive them first.` : null;
}

/** When it starts and ends. */
export function dateProblem(draft: Draft): string | null {
  if (draft.effective_at === null || !Number.isFinite(draft.effective_at)) return 'Choose a date and time.';
  if (draft.until_at !== null && !(draft.until_at > draft.effective_at)) return '“Ends on” must be after the start.';
  return null;
}

/** The first thing to put right before anything is written, or null. */
export function problem(i: ProblemInput): string | null {
  const { draft, members } = i;
  const name = (id: string) => draft.new_members.find((n) => n.id === id)?.name.trim() || members[id]?.name || 'Someone';
  if (draft.scope === 'local' && !draft.root) return 'Pick a subsystem.';
  if (!draft.entries.length) return 'Add a change first.';
  if (draft.entries.length > MAX_ENTRIES) return TOO_BIG;
  for (const [n, e] of draft.entries.entries()) {
    const why = entryProblem(i, e, draft.entries.slice(0, n));
    if (why) return why;
  }
  const left = draft.scope === 'full' ? stillToName(draft, members) : [];
  if (left.length) return `Still to name: ${names(left.map(name))}.`;
  const dates = dateProblem(draft);
  if (dates) return dates;
  for (const [heir, all] of handleMoves(i as BatchInput).on)
    if (all.length > MAX_HANDLES) return `${name(heir)} would have ${all.length} handles. A member can have up to ${MAX_HANDLES}.`;
  return null;
}

/** The payload's entries: exactly the fields of §3.2. */
export const payloadEntries = (entries: Entry[]): Record<string, unknown>[] =>
  entries.map((e) => ({ id: e.id, from: e.from, to: e.to, mode: e.mode, past: e.past, counts: e.counts, handles: e.handles }));

/** The payload's maintainer: only beside an ended entry, and no key at all when there is none (§4.5). */
export const maintainerOf = (d: Draft): Record<string, unknown> =>
  d.maintainer && d.entries.some((e) => e.mode === 'ended') ? { maintainer: d.maintainer } : {};

/** Whom the sheet offers as maintainer: active members the remap doesn't move, and nobody while no change is `ended`. */
export function maintainerChoices(d: Draft, members: BatchInput['members']): string[] {
  if (!d.entries.some((e) => e.mode === 'ended')) return [];
  const moved = new Set(d.entries.flatMap((e) => e.from));
  return Object.keys(members).filter((id) => members[id].active && !moved.has(id));
}

/** The draft without a maintainer who can't be offered any more. */
export function settleMaintainer(d: Draft, members: BatchInput['members']): Draft {
  const { maintainer, ...rest } = d;
  return maintainer && maintainerChoices(d, members).includes(maintainer) ? d : rest;
}

const PRIVATE = { mode: 'private' };

/** The one batch a confirmation writes (§4.11): companions, the remap that names them, then the
 *  retractions of switches moved to Trash. With `plan_mode` (D-548), only new members are companions
 *  and archives, handle moves, group additions and moves to Trash go into `plan`. Or the line that
 *  says why not, with nothing made. */
export function recordBatch(i: BatchInput): { ops: BatchOp[] } | { error: string } {
  const wrong = problem(i);
  if (wrong) return { error: wrong };
  const { draft, answers, preview } = i;
  const ops: BatchOp[] = [];
  const fresh = new Map(draft.new_members.map((n) => [n.id, n.name.trim()]));
  const add = (kind: string, entity_id: string | null, payload: Record<string, unknown>) => {
    const id = i.op_ids[ops.length];
    if (!id) throw new Error('not enough op ids');
    ops.push({ id, kind, scope: `account:${i.account_id}`, entity_id: entity_id ?? id, payload });
  };

  for (const id of new Set(preview.members.flatMap((m) => m.create)))
    add('member.create', id, { name: fresh.get(id), color: '#C0694E', visibility: PRIVATE });

  if (i.plan_mode) {
    const companion_ids = ops.map((o) => o.id);
    if (companion_ids.length > MAX_COMPANIONS) return { error: TOO_BIG };

    const edits: RemapPlanEdit[] = [];
    for (const a of preview.members.flatMap((m) => m.archive))
      if (answers.archive[a.member] ?? a.ticked) edits.push({ kind: 'member.archive', entity_id: a.member, payload: {} });
    for (const e of draft.entries) {
      if (e.handles !== 'pass' || !e.to.length) continue;
      const heir = e.pass_to && e.to.includes(e.pass_to) ? e.pass_to : e.to[0];
      for (const m of e.from)
        for (const handle of i.handles[m] ?? []) edits.push({ kind: 'handle.move', payload: { handle, from: m, to: heir } });
    }
    for (const g of answers.groups) edits.push({ kind: 'group.add_member', entity_id: g.group, payload: { member_id: g.member } });
    if (edits.length > MAX_EDITS) return { error: TOO_BIG };

    const moved = new Map<string, SwitchRef>();
    for (const member of answers.trash) {
      if (!preview.past_switches.some((p) => p.member === member)) continue;
      const list = counted(i, member);
      if (!list) return { error: STALE };
      for (const s of list) moved.set(s.id, s);
    }
    const trash = [...moved.values()]
      .sort((a, b) => a.at - b.at || (a.id < b.id ? -1 : 1))
      .map((s) => s.id);
    if (trash.length > MAX_TRASH) return { error: TOO_BIG };

    const payload: Record<string, unknown> = {
      effective_at: draft.effective_at,
      ...(draft.until_at === null ? {} : { until_at: draft.until_at }),
      scope: draft.scope,
      ...(draft.scope === 'local' ? { root: draft.root } : {}),
      entries: payloadEntries(draft.entries), ...maintainerOf(draft),
      visibility: PRIVATE,
      companion_ids,
      ...(edits.length || trash.length ? { plan: { edits, trash } } : {}),
    };
    if (UTF8.encode(JSON.stringify(payload)).length > MAX_PAYLOAD_BYTES) return { error: TOO_BIG };
    add('remap.create', i.remap_id, payload);
    return { ops };
  }

  for (const a of preview.members.flatMap((m) => m.archive)) if (answers.archive[a.member] ?? a.ticked) add('member.archive', a.member, {});
  const { off, on } = handleMoves(i);
  for (const id of off) add('member.set', id, { handles: [] });
  for (const [id, handles] of on) add('member.set', id, { handles });
  for (const g of answers.groups) add('group.add_member', g.group, { member_id: g.member });

  const companion_ids = ops.map((o) => o.id);
  if (companion_ids.length > MAX_COMPANIONS) return { error: TOO_BIG };
  add('remap.create', i.remap_id, {
    effective_at: draft.effective_at,
    ...(draft.until_at === null ? {} : { until_at: draft.until_at }),
    scope: draft.scope,
    ...(draft.scope === 'local' ? { root: draft.root } : {}),
    entries: payloadEntries(draft.entries), ...maintainerOf(draft),
    visibility: PRIVATE,
    companion_ids,
  });

  const moved = new Map<string, SwitchRef>();
  for (const member of answers.trash) {
    if (!preview.past_switches.some((p) => p.member === member)) continue;
    const list = counted(i, member);
    if (!list) return { error: STALE };
    for (const s of list) moved.set(s.id, s);
  }
  for (const s of [...moved.values()].sort((a, b) => a.at - b.at || (a.id < b.id ? -1 : 1))) {
    if (s.front) add('front.change', s.front, { action: 'retract', target_op_id: s.id });
    else add('front.retract', null, { target_op_id: s.id });
  }
  return { ops };
}

/** How many ops `recordBatch` may need ids for. */
export const opCount = (i: Omit<BatchInput, 'op_ids'>): number =>
  i.plan_mode
    ? Math.max(i.draft.new_members.length, new Set(i.preview.members.flatMap((m) => m.create)).size) + 1
    : i.draft.new_members.length + 4 * i.draft.entries.reduce((n, e) => n + e.from.length + e.to.length, 0) +
      i.answers.groups.length + 1 + i.answers.trash.reduce((n, m) => n + (i.switches[m]?.length ?? 0), 0);

/** How many switches a recorded batch moves to Trash (v1 retracts or v2 `plan.trash`). */
export function batchTrashCount(ops: BatchOp[]): number {
  const create = ops.find((o) => o.kind === 'remap.create');
  const plan = create?.payload.plan as { trash?: unknown[] } | undefined;
  if (plan && Array.isArray(plan.trash)) return plan.trash.length;
  return ops.filter((o) => o.kind === 'front.change' || o.kind === 'front.retract').length;
}

/** Toast line shown above the Remap list after recording (REMAP_SHEET §1; v3 §1). */
export const remapRecordedToast = (online: boolean, hasPlan: boolean): string =>
  online
    ? 'Remap recorded.'
    : hasPlan
      ? "Remap recorded on this device. Its archives, handles and moves to Trash happen when you're online."
      : "Remap recorded on this device. Your other devices get it when you're online.";

/** Whether a remap card shows the `Waiting to apply edits` pill (M8). */
export const remapWaitingEdits = (r: Pick<RecordedRemap, 'plan' | 'unpacked' | 'reversed'>): boolean =>
  !!r.plan && r.plan.edits.length + r.plan.trash.length > 0 && (r.unpacked?.length ?? 0) === 0 && !r.reversed;

/** What a remap did beside its changes: its companions, and the edits of its plan the server made. Not those it refused or
 *  left as they were changed since, and none before it got to them. */
function besides(r: Pick<RecordedRemap, 'companions' | 'plan' | 'unpacked'>): { kind: string; entity_id?: string | null }[] {
  const done = (r.unpacked ?? []).filter((u) => u.part === 'edits');
  const not = new Set(done.flatMap((u) => u.outcomes.flatMap((o) => o.indexes)));
  return [...r.companions, ...(done.length ? (r.plan?.edits ?? []).filter((_, i) => !not.has(i)) : [])];
}

/** The members this remap archived. */
export const remapAppliedArchives = (r: Pick<RecordedRemap, 'companions' | 'plan' | 'unpacked'>): string[] =>
  [...new Set(besides(r).filter((e) => e.kind === 'member.archive' && e.entity_id).map((e) => e.entity_id!))];

/** Whether it passed handles on or added members to groups. */
export const remapAppliedMoves = (r: Pick<RecordedRemap, 'companions' | 'plan' | 'unpacked'>): boolean =>
  besides(r).some((e) => ['member.set', 'handle.move', 'group.add_member'].includes(e.kind));

/** The one line for "the list may be short" (IDENTITY §8.5), wherever held changes are listed. */
export const CHECKING_HELD = 'Checking held changes. Some may not be listed yet.';

/** What stands where the remaps would be when there are none; null when the row over them says it. A device that can't
 *  know what waits never says that there is nothing. */
export function emptyRemaps(view: { on: boolean; waiting_remaps: number; checking: boolean } | null): string | null {
  if (view?.on && view.waiting_remaps > 0) return null;
  return view?.on && view.checking ? CHECKING_HELD : 'No remaps yet';
}

/** Whether a remap was recorded already: it is in the list, or it waits. Asked again before one is written, so that it
 *  isn't written twice. */
export const remapSaved = (id: string, remaps: { id: string }[], held: { ops: Record<string, { entity_id: string | null }> } | null): boolean =>
  remaps.some((r) => r.id === id) || Object.values(held?.ops ?? {}).some((op) => op.entity_id === id);

/** The row over the remap list, followed by "· Review"; null when none waits. */
export function waitingRemapsLine(view: { on: boolean; waiting_remaps: number } | null): string | null {
  if (!view?.on || view.waiting_remaps <= 0) return null;
  return view.waiting_remaps === 1
    ? '1 remap is waiting for you'
    : `${view.waiting_remaps} remaps are waiting for you`;
}

/** Reverse (§4.7): the reversal, then the members to bring back, as ordinary ops. Apply again is the
 *  same op with `reversed: false`. */
export function reverseBatch(i: { account_id: string; remap_id: string; op_ids: string[]; unarchive: string[] }, reversed: boolean): BatchOp[] {
  const scope = `account:${i.account_id}`;
  return [
    { id: i.op_ids[0], kind: 'remap.reverse', scope, entity_id: i.remap_id, payload: { reversed } },
    ...(reversed ? i.unarchive : []).map((id, n) => ({ id: i.op_ids[n + 1], kind: 'member.unarchive', scope, entity_id: id, payload: {} })),
  ];
}
