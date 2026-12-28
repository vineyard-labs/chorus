// The seven switches of a subsystem (IDENTITY §5.6): how each reads, and what turning one writes. The
// contract, shared with Android, is fixtures/subsystem_switches/README.md. Core says whether they can be
// turned at all (`subsystemLink`); only this module asks it (D-443).
import { core, type SubsystemLink } from './core';
import { storedRelationship } from './data';
import { identityRows } from './duals';
import { relationshipRows } from './relationship-rows';
import { subsystemPref } from './subsystems';
import type { Projection } from './sync/client';

type Fields = Record<string, unknown>;
type Way = 'forward' | 'back';
type Purpose = 'access' | 'authorship' | 'chat_alerts' | 'mentions' | 'reading';
/** One direction of an effect; with a purpose, of that purpose alone. */
type Part = { effect: string; purpose?: Purpose; way: Way };
export type SwitchId = 'side' | 'chat' | 'posts' | 'see' | 'act' | 'shown' | 'present';

const PRESENT: Purpose[] = ['access', 'authorship', 'chat_alerts', 'mentions', 'reading'];
const DIRECTED = ['see', 'act', 'side', 'shown', 'posts', 'see_messages', 'listed'];
const WAYS: Way[] = ['forward', 'back'];

/** In the order of the sheet; `{member}` stands for the subsystem member's name. */
export const SWITCHES: { id: SwitchId; label: string; parts: Part[] }[] = [
  { id: 'side', label: 'Messages by anyone inside sit on our side', parts: [{ effect: 'side', way: 'back' }] },
  { id: 'chat', label: "A chat with {member} is everyone's inside (they see and speak there)", parts: [{ effect: 'see', way: 'back' }, { effect: 'act', way: 'back' }] },
  { id: 'posts', label: "{member}'s profile lists posts by direct members inside", parts: [{ effect: 'posts', way: 'forward' }] },
  { id: 'see', label: 'Chats of everyone inside come with {member}', parts: [{ effect: 'see', way: 'forward' }] },
  { id: 'act', label: '{member} may speak in chats of everyone inside', parts: [{ effect: 'act', way: 'forward' }] },
  { id: 'shown', label: 'Everyone inside shows as fronting with {member}', parts: [{ effect: 'shown', way: 'back' }] },
  { id: 'present', label: "Everyone inside counts for {member}'s speakers, @front, reads, alerts", parts: PRESENT.map((purpose) => ({ effect: 'present', purpose, way: 'back' })) },
];

/** Whether each is on; `present` lists the purposes that are. */
export type SwitchStates = Record<Exclude<SwitchId, 'present'>, boolean> & { present: string[] };
/** The state a switch is to have, as the fixture says it. */
export interface Flip { switch: SwitchId; to: boolean | string[] }
/** One press: a switch, or one purpose of `present`. What it writes is worked out from the state it meets. */
export interface Turn { switch: SwitchId; purpose?: string; on: boolean }
export type Blocked = Exclude<SubsystemLink, { group: string }>;
export interface SwitchOp { id: string; kind: string; scope: string; entity_id: string; payload: Fields }

const isMap = (v: unknown): v is Fields => !!v && typeof v === 'object' && !Array.isArray(v);

/** What stored fields say of one direction: true, false, null, or undefined for nothing said. */
function said(fields: Fields, { effect, purpose, way }: Part): boolean | null | undefined {
  let v = fields[effect];
  if (purpose && isMap(v)) v = v[purpose];
  if (isMap(v)) v = v[way];
  if (typeof v === 'boolean' || v === null) return v;
  switch (v) {
    case 'both': return true;
    case 'off': return false;
    case 'forward': case 'back': return v === way || null;
    default: return undefined; // absent or "inherit"
  }
}

interface Here { group: string; pref: string; row: string; type: { id: string; stored: boolean; fields: Fields; patches: Fields[] }; own: Fields }

/** What the switches read, for the group the pref names now. */
function here(p: Projection, account: string, member: string): Here | null {
  const pref = subsystemPref(p, account, member);
  if (!pref) return null;
  const { id, patches } = core.relationTemplates(account).contains as { id: string; patches: Fields[] };
  const stored = p.rows.relationship_type?.[id];
  const row = core.containsRowId(account, member);
  const fields = storedRelationship(p, row)?.fields ?? {};
  // written for another group, it says nothing about this one
  const counts = Array.isArray(fields.ends) && (fields.ends as Fields[]).some((e) => e.role === 'to' && e.id === pref.group);
  return {
    group: pref.group, pref: pref.op, row, own: counts ? fields : {},
    type: { id, patches, stored: !!stored?.exists, fields: stored?.exists ? stored.fields : Object.assign({}, ...patches) as Fields },
  };
}

const isOn = (h: Here, part: Part): boolean => {
  const own = said(h.own, part);
  return (own === undefined ? said(h.type.fields, part) : own) === true;
};
function statesOf(h: Here): SwitchStates {
  return Object.fromEntries(SWITCHES.map(({ id, parts }) =>
    [id, id === 'present' ? PRESENT.filter((_, i) => isOn(h, parts[i])) : parts.every((x) => isOn(h, x))])) as SwitchStates;
}

/** Only what core reads for it. */
function linkTables(p: Projection) {
  const { member_group, pref, relationship, relationship_type } = identityRows(p) as Record<string, Record<string, { exists: boolean; fields: Fields }>>;
  return { member_group, pref, relationship, relationship_type };
}

export interface Switches { /** the group they are for */ group: string; states: SwitchStates; blocked: Blocked | null }
/** The switches of `member` as they stand at `at`; null when the member is no subsystem. */
export function switchesOf(p: Projection, account: string, member: string, at: number): Switches | null {
  const h = here(p, account, member);
  const link = h && core.subsystemLink({ rows: linkTables(p) }, account, member, at);
  return h && link && { group: h.group, states: statesOf(h), blocked: 'group' in link ? null : link };
}

/** A pair of directions as the row stores it. */
function pair(at: (way: Way) => unknown): unknown {
  const [forward, back] = WAYS.map(at);
  return forward === 'inherit' && back === 'inherit' ? 'inherit' : { forward, back };
}

/** The ops of one flip, to be written as one unit; [] when it reads as asked already. */
export function planFlip(p: Projection, account: string, member: string, flip: Flip, at: number, newId: () => string): { ops: SwitchOp[] } | { blocked: Blocked } | null {
  const now = switchesOf(p, account, member, at);
  if (!now) return null;
  if (now.blocked) return { blocked: now.blocked };
  const h = here(p, account, member)!;
  const wanted = (part: Part) => (Array.isArray(flip.to) ? flip.to.includes(part.purpose!) : flip.to);
  const { parts } = SWITCHES.find((s) => s.id === flip.switch)!;
  // a purpose is a switch of its own; one switch for two effects turns both
  const turned = flip.switch === 'present' ? parts.filter((x) => isOn(h, x) !== wanted(x))
    : now.states[flip.switch] === flip.to ? [] : parts;
  if (!turned.length) return { ops: [] };

  const value = (part: Part): unknown => {
    if (turned.some((t) => t.effect === part.effect && t.purpose === part.purpose && t.way === part.way)) {
      const on = wanted(part);
      return on === (said(h.type.fields, part) === true) ? 'inherit' : on || null; // off gives nothing and refuses nothing
    }
    const own = said(h.own, part);
    return own === undefined ? 'inherit' : own;
  };
  const present = PRESENT.map((purpose) => [purpose, pair((way) => value({ effect: 'present', purpose, way }))] as const);
  const op = (kind: string, entity_id: string, payload: Fields): SwitchOp => ({ id: newId(), kind, scope: `account:${account}`, entity_id, payload });
  return { ops: [
    ...(h.type.stored ? [] : h.type.patches.map((patch) => op('reltype.set', h.type.id, patch))),
    op('relationship.set', h.row, {
      form: 'v2', type_id: h.type.id,
      ends: [{ role: 'from', kind: 'member', id: member }, { role: 'to', kind: 'group', id: h.group }],
      visibility: { mode: 'private' },
      migration_source: h.pref,
      ...Object.fromEntries(DIRECTED.map((effect) => [effect, pair((way) => value({ effect, way }))])),
      present: present.every(([, v]) => v === 'inherit') ? 'inherit' : Object.fromEntries(present),
      inseparable: h.own.inseparable === undefined ? 'inherit' : h.own.inseparable,
      one_shown: h.own.one_shown === undefined ? 'inherit' : h.own.one_shown,
    }),
  ] };
}

/** A press as the whole state it asks for, given the states it meets. */
export function flipOf(states: SwitchStates, turn: Turn): Flip {
  if (turn.switch !== 'present') return { switch: turn.switch, to: turn.on };
  return { switch: 'present', to: PRESENT.filter((x) => (x === turn.purpose ? turn.on : states.present.includes(x))) };
}

/** Whether one purpose of `present` is on. */
export const purposeOn = (states: SwitchStates, purpose: string): boolean => states.present.includes(purpose);

/** The states once `turns` are written, for a sheet that shows them before. */
export function turnedStates(states: SwitchStates, turns: Turn[]): SwitchStates {
  return turns.reduce((s, t) => { const f = flipOf(s, t); return { ...s, [f.switch]: f.to }; }, states);
}

const sameSwitch = (a: Turn, b: Turn) => a.switch === b.switch && (a.switch !== 'present' || b.switch !== 'present' || a.purpose === b.purpose);
/** The `turns` still worth writing: of each switch the last, unless it shows that already. A switch for two effects
 *  reads as off with one of them on, so on and off again would take that one away if both were written. */
export function settled(states: SwitchStates, turns: Turn[]): Turn[] {
  return turns.filter((t, i) => !turns.slice(i + 1).some((later) => sameSwitch(later, t))
    && JSON.stringify(turnedStates(states, [t])) !== JSON.stringify(states));
}

/** What a turn needs of the sync client. */
export interface SwitchStore {
  readonly accountId: string;
  mayWriteCapability(cap: string): boolean;
  projection(): Projection | null;
  newId(): string;
  createUnit(ops: SwitchOp[]): void;
}
export const mayTurnSwitches = (store: Pick<SwitchStore, 'mayWriteCapability'>): boolean => store.mayWriteCapability('ident1') && store.mayWriteCapability('ident4');

/** Write one press as one unit, planned on what the store holds this moment and not on what a sheet showed.
 *  False, with nothing written, when the switches can't be turned (any more), or not for `group` of `account`. */
export function turnSwitch(store: SwitchStore, account: string, member: string, group: string, turn: Turn, at = Date.now()): boolean {
  const p = store.projection();
  if (!p || store.accountId !== account || !mayTurnSwitches(store)) return false;
  const now = switchesOf(p, account, member, at);
  if (!now || now.group !== group) return false;
  const plan = planFlip(p, account, member, flipOf(now.states, turn), at, () => store.newId());
  if (!plan || !('ops' in plan)) return false;
  if (plan.ops.length) store.createUnit(plan.ops);
  return true;
}

/** The relationship that keeps the switches from being turned: who `member` is in it with, by name, and
 *  whether it can still be opened. Someone else's row at that id is named by everyone in it. */
export function decidingRelationship(p: Projection, account: string, member: string, id: string, at: number): { name: string; opens: boolean } {
  const fields = storedRelationship(p, id)?.fields ?? {};
  const to = (ends: unknown) => (Array.isArray(ends) ? (ends as Fields[]).find((e) => e.role === 'to' && e.kind === 'group')?.id : undefined) as string | undefined;
  const tables = linkTables(p);
  if (fields.type_id !== core.relationTemplates(account).contains.id || !to(fields.ends)) {
    const from = (self?: { kind: string; id: string }) => relationshipRows(p, account, [id], self).get(id);
    const inIt = from()?.members.includes(member);
    return { name: (inIt ? from({ kind: 'member', id: member })?.name : from()?.everyone) || 'someone', opens: fields.deleted_at == null };
  }
  // The row at the stable id: `ends` can be an older switch's. Without its dates core says whether the pref
  // links them, and then it is the pref's group.
  const ongoing = { ...tables, relationship: { ...tables.relationship, [id]: { exists: true, fields: { ...fields, until_at: null, since_at: null } } } };
  const link = (fields.until_at ?? fields.since_at) != null ? core.subsystemLink({ rows: ongoing }, account, member, at) : null;
  const group = link && 'group' in link ? link.group : to(fields.explicit_ends) ?? to(fields.ends)!;
  return { name: String(tables.member_group[group]?.fields.name ?? 'a removed group'), opens: true };
}
