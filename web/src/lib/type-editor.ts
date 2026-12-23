// The custom relationship type editor's form state (IDENTITY_STEP2 row 20, §6.1–§6.3; D-533,
// D-534, D-535, D-540). Pure: a stored type's fields become a form, a form becomes the sparse
// `reltype.set` patches that change only what was edited, and a whole snapshot goes to core's
// preview. This file and the identity bridge are the only web code that reads relationship effect
// keys (D-443, `acting.test.ts`); the sheets read the form through the descriptors below.
import { core, type Json, type RelationTemplate, type TypePreview } from './core';
import { channels, groups, members, relationships } from './data';
import { previewType } from './identity-device';
import type { Projection } from './sync/client';
import { parseWords } from './words';

export type Dir = 'off' | 'forward' | 'back' | 'both';
export type EndKind = 'member' | 'group';
export type Exclusive = 'off' | 'all' | 'from' | 'to';
export type StarterKey = 'dual' | 'contains' | 'equivalent' | 'overseer';
export const DIRECTED = ['see', 'act', 'see_messages', 'shown', 'side', 'listed', 'posts'] as const;
export type DirectedKey = (typeof DIRECTED)[number];
const KINDS: EndKind[] = ['member', 'group'];
const V1 = new Set(['name', 'inverse_name', 'is_symmetric', 'color', 'icon']);

export interface TypeForm {
  name: string;
  inverse: string;
  /** v1 `is_symmetric`: one name, `peer` ends, every effect both ways. */
  same: boolean;
  color: string | null;
  icon: string;
  arity: 'pair' | 'group';
  /** Stored `directional`; null follows `same` (core's `directional_or_default`). */
  directional: boolean | null;
  /** Allowed kinds per role; only the roles of the current shape are written. */
  ends: { from: EndKind[]; to: EndKind[]; peer: EndKind[] };
  transitive: boolean;
  reciprocal: boolean;
  exclusive: Exclusive;
  priority: number;
  dirs: Record<DirectedKey, Dir>;
  inseparable: boolean;
  /** Each `present` purpose's own direction (off when unset); edited one purpose at a time. */
  presence: Record<string, Dir>;
  oneShown: string[];
}

// ── §6.1 / §6.2 / §6.3 owner-facing text (web and Android, word for word)
export const TITLE_NEW = 'New relationship type';
export const TITLE_EDIT = 'Edit relationship type';
export const SUBTITLE_NEW = "Name-only by default. Everyone's chats and fronting stay as they are.";
export const NAME_PLACEHOLDER = 'e.g. Caretaker, Sibling, Co-host';
export const SAME_LABEL = 'Same both ways';
export const SAME_HELP = 'Use different names each way, like Mentor and Apprentice.';
export const INVERSE_PLACEHOLDER = 'e.g. Apprentice';
export const ADVANCED = 'Effects and rules';
export const BUILT_IN_NOTE = "Built-in template. You can change how it works, but it can't be deleted.";
export const SEE_MESSAGES_WARNING = 'Opens messages restricted to specific members. Only applies inside your system.';
export const PRIORITY_HELP = 'When two relationships disagree on an effect, the higher number wins. Equivalent is 30, Dual is 25, Overseer is 10, Contains is 0.';
export const PRESENT_HELP = 'Never changes what friends see or when switch alerts go out.';
export const OTHERS_HELP = 'Updates at your next normal reveal, never right when you switch.';
export const CHAINS_HELP = 'If A connects to B and B to C, A also reaches C.';
export const RECIPROCAL_HELP = 'Only acts when a relationship exists in both directions.';
export const EXCLUSIVE_HELP = 'If two rows claim the same end, the older one wins and the newer one is set aside.';
const s = (n: number) => (n === 1 ? '' : 's');

export const STARTERS: { key: StarterKey; name: string; description: string }[] = [
  { key: 'dual', name: 'Dual', description: 'Alternates of one another. Only one shows at a time; they share chats, speaking, @front, reads and alerts.' },
  { key: 'contains', name: 'Contains', description: "A subsystem and the members inside it. Parts see and speak in the subsystem's chats." },
  { key: 'equivalent', name: 'Equivalent', description: 'Treated as the same member everywhere, including chats, @front, reads, alerts and exclusions.' },
  { key: 'overseer', name: 'Overseer', description: 'Looks over another member or group. Sees their chats and is listed beside them, without speaking for them.' },
];

export const PURPOSES: { id: string; label: string }[] = [
  { id: 'access', label: 'Private chats' },
  { id: 'mentions', label: '@front mentions' },
  { id: 'reading', label: 'Read marks' },
  { id: 'chat_alerts', label: 'Chat alerts' },
  { id: 'authorship', label: 'Default speaker' },
];
export const SCOPES: { id: string; label: string }[] = [
  { id: 'fronts', label: 'Our front card and switcher' },
  { id: 'lists', label: 'Our member lists' },
  { id: 'others', label: 'Friends and shared spaces' },
];

type Words = { a: string; b: string; type: string };
export interface EffectRow {
  key: DirectedKey | 'inseparable' | 'present' | 'one_shown';
  kind: 'dir' | 'bool' | 'present' | 'scopes';
  label: string;
  /** The summary word for "Effects and rules" when on. */
  short: string;
  help: (w: Words) => string;
}
const row = (key: EffectRow['key'], kind: EffectRow['kind'], label: string, short: string, help: (w: Words) => string): EffectRow => ({ key, kind, label, short, help });
export const EFFECT_GROUPS: { title: string; rows: EffectRow[] }[] = [
  { title: 'Chats & speaking', rows: [
    row('see', 'dir', 'See private chats', 'Sees chats', (w) => `${w.a} sees ${w.b}'s private chats while ${w.a} is here.`),
    row('act', 'dir', 'Speak in private chats', 'Speaks', (w) => `${w.a} can speak in private chats kept to ${w.b}.`),
    row('see_messages', 'dir', 'Read messages kept to them', 'Reads kept messages', (w) => `${w.a} can read messages restricted to ${w.b} while ${w.a} is fronting or co-conscious.`),
    row('inseparable', 'bool', 'Excluded together', 'Excluded together', () => 'Excluding one from a chat also excludes the other.'),
  ] },
  { title: 'Fronting & presence', rows: [
    row('present', 'present', 'Count as present for…', 'Counts as present', () => PRESENT_HELP),
    row('one_shown', 'scopes', 'Show only one at a time', 'One shown at a time', () => ''),
    row('shown', 'dir', 'Show as fronting with them', 'Shown fronting', (w) => `Shows ${w.a} beside ${w.b} on your own front card ("with ${w.b}"). Friends never see this.`),
  ] },
  { title: 'Display', rows: [
    row('side', 'dir', 'Same side in chat', 'Same side', (w) => `${w.a}'s messages sit on your side when ${w.b} is speaking.`),
    row('listed', 'dir', 'List beside their name', 'Listed', (w) => `Shows "${w.type}: ${w.a}" on ${w.b}'s profile and front card.`),
    row('posts', 'dir', 'Show their posts on profile', 'Shows posts', (w) => `${w.a}'s profile lists ${w.b}'s posts beside its own on your devices.`),
  ] },
];
const ROWS = EFFECT_GROUPS.flatMap((g) => g.rows);

// ── reading a stored type
type Fields = Record<string, unknown>;
const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
function dirOf(v: unknown): Dir {
  if (v === 'forward' || v === 'back' || v === 'both') return v;
  if (!isObj(v)) return 'off';
  const f = v.forward === true, b = v.back === true;
  return f && b ? 'both' : f ? 'forward' : b ? 'back' : 'off';
}
const kinds = (v: unknown): EndKind[] => (Array.isArray(v) ? KINDS.filter((k) => v.includes(k)) : [...KINDS]);
function fromFields(f: Fields): TypeForm {
  const ends = isObj(f.ends) ? f.ends : {};
  const present = isObj(f.present) ? f.present : {};
  const dirs = Object.fromEntries(DIRECTED.map((k) => [k, dirOf(f[k])])) as Record<DirectedKey, Dir>;
  const ex = f.exclusive;
  return {
    name: typeof f.name === 'string' ? f.name : '',
    inverse: typeof f.inverse_name === 'string' ? f.inverse_name : '',
    same: f.is_symmetric === true || f.is_symmetric === 1,
    color: typeof f.color === 'string' && f.color ? f.color : null,
    icon: typeof f.icon === 'string' ? f.icon : '',
    arity: f.arity === 'group' ? 'group' : 'pair',
    directional: typeof f.directional === 'boolean' ? f.directional : null,
    ends: { from: kinds(ends.from), to: kinds(ends.to), peer: kinds(ends.peer) },
    transitive: f.transitive === true,
    reciprocal: f.reciprocal === true,
    exclusive: ex === true || ex === 'all' ? 'all' : ex === 'from' || ex === 'to' ? ex : 'off',
    priority: typeof f.priority === 'number' ? f.priority : 0,
    dirs,
    inseparable: f.inseparable === true,
    presence: Object.fromEntries(PURPOSES.map((x) => [x.id, dirOf(present[x.id])])),
    oneShown: isObj(f.one_shown) && Array.isArray(f.one_shown.scopes) ? SCOPES.map((x) => x.id).filter((k) => (f.one_shown as { scopes: string[] }).scopes.includes(k)) : [],
  };
}
const merged = (t: RelationTemplate): Fields => Object.assign({}, ...t.patches);
function stored(p: Projection | null, id: string): Fields | null {
  const r = p?.rows.relationship_type?.[id];
  return r?.exists && r.fields.deleted_at == null ? r.fields : null;
}

export const newForm = (): TypeForm => fromFields({});
/** The form of a stored, live type, or null. */
export function formOf(p: Projection, id: string): TypeForm | null {
  const f = stored(p, id);
  return f ? fromFields(f) : null;
}
export const directionalOf = (f: TypeForm): boolean => f.directional ?? !f.same;

/** "Same both ways": one name and `peer` ends; a role-only rule has nothing to hold on to. */
/** An unset stored `directional` stays unset: it follows the switch, as Basic needs (D-534). */
/** `opened` (Basic only, where the hidden shape can't be edited): switching back to the value the
 *  type was opened with restores the hidden shape it was opened with (Helium r4). */
export function withSame(f: TypeForm, on: boolean, opened?: TypeForm): TypeForm {
  if (opened && on === opened.same) {
    return { ...f, same: on, directional: opened.directional, ends: opened.ends, exclusive: opened.exclusive, reciprocal: opened.reciprocal };
  }
  return reshape(f, { ...f, same: on, directional: f.directional === null ? null : on ? false : f.directional });
}
/** The Shape section's Direction; one way is never the same both ways. */
export const withDirectional = (f: TypeForm, directional: boolean): TypeForm =>
  reshape(f, { ...f, directional, same: directional ? false : f.same });
/** Keep the ends and the role-only rules valid for the shape `next` now has. */
function reshape(before: TypeForm, next: TypeForm): TypeForm {
  const was = directionalOf(before), now = directionalOf(next);
  if (was && !now) {
    if (next.exclusive === 'from' || next.exclusive === 'to') next.exclusive = 'all';
    next.reciprocal = false;
    next.ends = { ...next.ends, peer: KINDS.filter((k) => before.ends.from.includes(k) || before.ends.to.includes(k)) };
  } else if (!was && now) {
    next.ends = { ...next.ends, from: [...before.ends.peer], to: [...before.ends.peer] };
  }
  return next;
}

// ── writing
export interface TypeOp { kind: string; scope: string; entity_id: string; payload: Record<string, unknown> }
const wire = (d: Dir) => d;
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const endsFor = (f: TypeForm) => (directionalOf(f) ? { from: f.ends.from, to: f.ends.to } : { peer: f.ends.peer });
function sameEnds(a: Partial<Record<string, EndKind[]>>, raw: unknown): boolean {
  if (!isObj(raw)) return false;
  const roles = Object.keys(a).sort();
  return same(roles, Object.keys(raw).sort()) && roles.every((r) => same([...(a[r] ?? [])].sort(), Array.isArray(raw[r]) ? [...raw[r]].sort() : null));
}
const exclusiveWire =(e: Exclusive) => (e === 'off' ? false : e === 'all' ? true : e);

function v1Patch(f: TypeForm, base: TypeForm | null): Record<string, unknown> {
  const name = f.name.trim();
  const out: Record<string, unknown> = {};
  const inverse = f.same ? name : f.inverse.trim() || null;
  if (!base) {
    Object.assign(out, { name, inverse_name: inverse, is_symmetric: f.same });
    if (f.color) out.color = f.color;
    if (f.icon.trim()) out.icon = f.icon.trim();
    return out;
  }
  if (name !== base.name) out.name = name;
  if ((inverse ?? '') !== (base.same ? base.name : base.inverse) || f.same !== base.same) out.inverse_name = inverse;
  if (f.same !== base.same) out.is_symmetric = f.same;
  if (f.color !== base.color) out.color = f.color;
  if (f.icon.trim() !== base.icon) out.icon = f.icon.trim() || null;
  return out;
}

function v2Patch(f: TypeForm, base: TypeForm, raw: Fields): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  if (f.arity !== base.arity) out.arity = f.arity;
  const ends = endsFor(f);
  const endsChanged = raw.ends == null ? Object.values(ends).some((k) => k.length !== KINDS.length) : !sameEnds(ends, raw.ends);
  if (f.directional !== base.directional || endsChanged) out.directional = directionalOf(f);
  if (endsChanged) out.ends = ends;
  if (f.transitive !== base.transitive) out.transitive = f.transitive;
  if (f.reciprocal !== base.reciprocal) out.reciprocal = f.reciprocal;
  if (f.exclusive !== base.exclusive) out.exclusive = exclusiveWire(f.exclusive);
  const priority = Math.max(-1000, Math.min(1000, Math.round(f.priority) || 0));
  if (priority !== base.priority) out.priority = priority;
  for (const k of DIRECTED) if (f.dirs[k] !== base.dirs[k]) out[k] = wire(f.dirs[k]);
  if (f.inseparable !== base.inseparable) out.inseparable = f.inseparable;
  // `present` is one LWW field, so it is rewritten whole: the edited purposes as chosen, every
  // other one exactly as stored (absent stays absent, deferring to lower priorities; D-537). It is
  // never collapsed to "off", which would veto the purposes nobody touched.
  const edited = PURPOSES.map((x) => x.id).filter((k) => f.presence[k] !== base.presence[k]);
  if (edited.length) {
    const before = isObj(raw.present) ? raw.present : {};
    out.present = Object.fromEntries(PURPOSES.map((x) => x.id).flatMap((k) =>
      edited.includes(k) ? [[k, wire(f.presence[k])]] : raw.present === 'off' ? [[k, 'off']] : before[k] !== undefined ? [[k, before[k]]] : []));
  }
  if (!same(f.oneShown, base.oneShown)) out.one_shown = f.oneShown.length ? { scopes: f.oneShown } : 'off';
  return out;
}

/** The ops saving `form` as type `id` writes, in order: nothing when nothing changed. A starter
 *  template not stored yet is first written exactly as core ships it, then only what was edited. */
export function opsFor(account: string, id: string, p: Projection | null, form: TypeForm, template: RelationTemplate | null): TypeOp[] {
  const op = (payload: Record<string, unknown>): TypeOp => ({ kind: 'reltype.set', scope: `account:${account}`, entity_id: id, payload });
  const raw = stored(p, id);
  const ops: TypeOp[] = [];
  let baseRaw: Fields | null = raw;
  if (!raw && template) {
    ops.push(...template.patches.map(op));
    baseRaw = merged(template);
  }
  const base = baseRaw ? fromFields(baseRaw) : null;
  const v1 = v1Patch(form, base);
  if (Object.keys(v1).length) ops.push(op(v1));
  const v2 = v2Patch(form, base ?? newForm(), baseRaw ?? {});
  if (Object.keys(v2).length) ops.push(op(v2));
  return ops;
}

/** Whether these ops change how a type works (any v2 field), so the server must have acknowledged
 *  `ident4` first (D-536). A starter template written exactly as shipped and a name-only type
 *  (D-534) do not. */
export const changesEffects = (ops: TypeOp[], template: RelationTemplate | null): boolean =>
  ops.some((o) => !template?.patches.includes(o.payload) && Object.keys(o.payload).some((k) => !V1.has(k)));

/** Whether these ops change how the type works: anything but its names, colour and icon (a
 *  starter template written as shipped changes nothing). `is_symmetric` counts: it moves the
 *  default direction (core `directional_or_default`), so Basic's switch needs the shape check too. */
const LOOKS = new Set(['name', 'inverse_name', 'color', 'icon']);
const changesWorking = (ops: TypeOp[], template: RelationTemplate | null): boolean =>
  ops.some((o) => !template?.patches.includes(o.payload) && Object.keys(o.payload).some((k) => !LOOKS.has(k)));

/** The type as it stands now: stored, else the starter as shipped, else a new one. */
const currentForm = (p: Projection, id: string, template: RelationTemplate | null): TypeForm =>
  formOf(p, id) ?? (template ? fromFields(merged(template)) : newForm());

/** What was edited since the sheet opened (`opened` → `form`), laid over the type as it is now:
 *  a change another device made meanwhile to anything not edited here is kept, never reverted. */
export function rebase(current: TypeForm, opened: TypeForm, form: TypeForm): TypeForm {
  const pick = <T>(a: T, o: T, f: T): T => (same(f, o) ? a : f);
  const each = <T extends Record<string, unknown>>(a: T, o: T, f: T): T =>
    Object.fromEntries(Object.keys(f).map((k) => [k, pick(a[k], o[k], f[k])])) as T;
  const out = { ...current };
  for (const k of Object.keys(form) as (keyof TypeForm)[]) {
    if (k === 'ends' || k === 'dirs' || k === 'presence') continue;
    (out as Record<string, unknown>)[k] = pick(current[k], opened[k], form[k]);
  }
  out.ends = each(current.ends, opened.ends, form.ends);
  out.dirs = each(current.dirs, opened.dirs, form.dirs);
  out.presence = each(current.presence, opened.presence, form.presence);
  return out;
}

/** Symmetry, the inverse name, the direction, the ends and the role-only rules depend on each
 *  other: an edit to one of them can't be merged field by field with another device's change to
 *  another (Astra r2 item 3). */
const SHAPE: (keyof TypeForm)[] = ['same', 'inverse', 'directional', 'ends', 'exclusive', 'reciprocal'];
const touched = (a: TypeForm, b: TypeForm) => SHAPE.some((k) => !same(a[k], b[k]));
export const CHANGED_ELSEWHERE = 'This type changed on another device. Check your changes and save again.';
export const CHANGED_OPEN_ADVANCED = 'This type changed on another device. Open it in Advanced to check it.';
/** The shape fields Basic does not show (Astra r3): a conflict there can't be checked in Basic. */
const HIDDEN: (keyof TypeForm)[] = ['directional', 'ends', 'exclusive', 'reciprocal'];
const differ = (keys: (keyof TypeForm)[], a: TypeForm, b: TypeForm) => keys.some((k) => !same(a[k], b[k]));
/** A hidden-shape change, counting the effective direction: on a v1 type `directional` is unset
 *  and "Same both ways" alone moves it (Helium r4). */
const hiddenMoved = (a: TypeForm, b: TypeForm) => differ(HIDDEN, a, b) || directionalOf(a) !== directionalOf(b);

/** After CHANGED_ELSEWHERE: the sheet starts again from the type as it is now. The owner keeps
 *  only the fields they edited; every field they didn't touch, shown or hidden, is the other
 *  device's, so saving again never writes back what was narrowed meanwhile. */
export function resume(p: Projection, id: string, template: RelationTemplate | null, opened: TypeForm, form: TypeForm): { opened: TypeForm; form: TypeForm } {
  const current = currentForm(p, id, template);
  return { opened: current, form: rebase(current, opened, form) };
}

export type SavePlan =
  | { kind: 'none' }
  /** another device changed the shape the owner was editing: nothing is written. `hidden`: the
   *  clash is in fields Basic doesn't show, so it is refused until the type is opened in Advanced. */
  | { kind: 'changed'; message: string; hidden?: true }
  /** a v2 change before the server acknowledged ident4 (D-536) */
  | { kind: 'refused' }
  | { kind: 'blocked'; message: string; preview: TypePreview }
  | { kind: 'review'; ops: TypeOp[]; preview: TypePreview }
  | { kind: 'write'; ops: TypeOp[] };

/** What saving does, decided against the current projection every time it is asked (Save, and
 *  again at Apply). A change to how the type works always goes through core's preview: its shape
 *  preflight blocks rows that no longer fit, and its own count of affected relationships (stored
 *  rows and pref-only Contains links alike, §5) decides whether the owner reviews it first. */
export function planSave(p: Projection, account: string, id: string, opened: TypeForm, form: TypeForm,
  template: RelationTemplate | null, canWrite: boolean, advanced = true, at = Date.now()): SavePlan {
  const current = currentForm(p, id, template);
  if (!advanced && hiddenMoved(opened, form) && hiddenMoved(opened, current) && hiddenMoved(form, current)) {
    return { kind: 'changed', message: CHANGED_OPEN_ADVANCED, hidden: true };
  }
  if (touched(opened, form) && touched(opened, current) && SHAPE.some((k) => !same(form[k], current[k]))) {
    return { kind: 'changed', message: CHANGED_ELSEWHERE };
  }
  const intended = rebase(current, opened, form);
  if (!intended.name.trim()) return { kind: 'none' };
  const ops = opsFor(account, id, p, intended, template);
  if (!ops.length) return { kind: 'none' };
  if (changesEffects(ops, template) && !canWrite) return { kind: 'refused' };
  if (!changesWorking(ops, template)) return { kind: 'write', ops };
  const preview = previewFor(p, account, id, intended, template, at);
  const message = shapeConflict(preview);
  if (message) return { kind: 'blocked', message, preview };
  return preview.total_rows > 0 ? { kind: 'review', ops, preview } : { kind: 'write', ops };
}

const SHOWN: (keyof TypePreview)[] = ['title', 'banner', 'gains', 'losses', 'conditional', 'display', 'incomplete_warning', 'no_access_change', 'footer', 'total_rows'];
/** Whether two previews say the same thing to the owner. */
export const sameReview = (a: TypePreview, b: TypePreview): boolean => SHOWN.every((k) => same(a[k], b[k]));

/** Apply on the review sheet: plan again now. Only the very change the owner reviewed is written;
 *  if what it does has changed since, the fresh review is returned to confirm again. */
export function confirmApply(p: Projection, account: string, id: string, opened: TypeForm, form: TypeForm,
  template: RelationTemplate | null, canWrite: boolean, shown: TypePreview, advanced = true, at = Date.now()): SavePlan {
  const plan = planSave(p, account, id, opened, form, template, canWrite, advanced, at);
  return plan.kind === 'review' && sameReview(plan.preview, shown) ? { kind: 'write', ops: plan.ops } : plan;
}

/** The live card of §6.3 for a type no relationship uses (null once core counts any). */
export function cardFor(p: Projection, account: string, id: string, opened: TypeForm, form: TypeForm, template: RelationTemplate | null): TypePreview | null {
  const intended = rebase(currentForm(p, id, template), opened, form);
  if (!intended.name.trim()) return null;
  const preview = previewFor(p, account, id, intended, template);
  return preview.total_rows === 0 && !preview.blocking_rows.length ? preview : null;
}

// ── the screens' questions
/** Non-deleted relationship rows of this type. */
export const inUse = (p: Projection, id: string): number => relationships(p).filter((r) => r.type_id === id).length;
const builtIn = (account: string, id: string) => { const t = core.relationTemplates(account); return id === t.dual.id || id === t.contains.id; };
export const isBuiltIn = builtIn;
/** Why this type can't be deleted, or null. */
export function deleteBlock(p: Projection, account: string, id: string): string | null {
  if (builtIn(account, id)) return BUILT_IN_NOTE;
  const n = inUse(p, id);
  return n ? `In use by ${n} relationship${s(n)}. Remove or change those relationships before deleting this type.` : null;
}
/** The rows core's preflight found the new shape doesn't fit. */
export function shapeConflict(pv: Pick<TypePreview, 'blocking_rows'>): string | null {
  const n = pv.blocking_rows.length;
  return n ? `${n} relationship${s(n)} ${n === 1 ? "doesn't" : "don't"} fit this shape. Change or remove ${n === 1 ? 'it' : 'them'} first.` : null;
}
export const seeMessagesOn = (f: TypeForm): boolean => f.dirs.see_messages !== 'off';
export const othersOn = (f: TypeForm): boolean => f.oneShown.includes('others');

export function rowOn(f: TypeForm, r: EffectRow): boolean {
  if (r.kind === 'dir') return f.dirs[r.key as DirectedKey] !== 'off';
  if (r.kind === 'bool') return f.inseparable;
  if (r.kind === 'present') return PURPOSES.some((x) => f.presence[x.id] !== 'off');
  return f.oneShown.length > 0;
}
export const dirOfRow = (f: TypeForm, r: EffectRow): Dir => f.dirs[r.key as DirectedKey];
export const withDir = (f: TypeForm, r: EffectRow, d: Dir): TypeForm => ({ ...f, dirs: { ...f.dirs, [r.key]: d } });
export const withBool = (f: TypeForm, on: boolean): TypeForm => ({ ...f, inseparable: on });
export const purposeDir = (f: TypeForm, id: string): Dir => f.presence[id] ?? 'off';
/** One purpose's direction; every other purpose keeps its own. */
export const withPurpose = (f: TypeForm, id: string, d: Dir): TypeForm => ({ ...f, presence: { ...f.presence, [id]: d } });
export const hasScope = (f: TypeForm, id: string): boolean => f.oneShown.includes(id);
export const toggleScope = (f: TypeForm, id: string): TypeForm =>
  ({ ...f, oneShown: SCOPES.map((x) => x.id).filter((k) => (k === id ? !f.oneShown.includes(k) : f.oneShown.includes(k))) });
/** Allowed end kinds of one role; the last one checked stays (a role always allows something). */
export function toggleKind(f: TypeForm, role: 'from' | 'to' | 'peer', k: EndKind): TypeForm {
  const now = f.ends[role];
  const next = now.includes(k) ? now.filter((x) => x !== k) : KINDS.filter((x) => x === k || now.includes(x));
  return next.length ? { ...f, ends: { ...f.ends, [role]: next } } : f;
}
export const KIND_LABELS: { id: EndKind; label: string }[] = [{ id: 'member', label: 'Members' }, { id: 'group', label: 'Groups' }];

/** The direction choices for an effect:both ways only, unless the type is read from → to. */
export function dirOptions(f: TypeForm): { id: Dir; label: string }[] {
  return directionalOf(f)
    ? [{ id: 'off', label: 'Off' }, { id: 'forward', label: 'From → To' }, { id: 'back', label: 'To → From' }, { id: 'both', label: 'Both ways' }]
    : [{ id: 'off', label: 'Off' }, { id: 'both', label: 'Both ways' }];
}
export const helpWords = (f: TypeForm): Words => ({ a: 'From', b: 'To', type: f.name.trim() || 'Type' });

/** "Effects and rules" subtitle: `Off`, or what is on and the priority. */
export function effectsSummary(f: TypeForm): string {
  const on = ROWS.filter((r) => rowOn(f, r)).map((r) => r.short);
  return on.length ? [...on, `Priority ${f.priority}`].join(' · ') : 'Off';
}

/** The whole type as saving this form would leave it, in core's `RelType` shape (§5: previews
 *  take complete snapshots, never patches). */
export function snapshot(account: string, id: string, p: Projection | null, form: TypeForm, template: RelationTemplate | null): Json {
  const fields: Fields = Object.assign({}, stored(p, id) ?? (template ? merged(template) : {}), ...opsFor(account, id, p, form, template).map((o) => o.payload));
  const effects = Object.fromEntries(ROWS.map((r) => [r.key, fields[r.key]]).filter(([, v]) => v != null));
  return {
    id, is_symmetric: form.same, directional: directionalOf(form), reciprocal: fields.reciprocal === true, transitive: fields.transitive === true,
    exclusive: fields.exclusive ?? false, priority: typeof fields.priority === 'number' ? fields.priority : 0,
    ...(fields.arity ? { arity: fields.arity } : {}), ...(fields.ends ? { ends: fields.ends } : {}), ...(fields.template ? { template: fields.template } : {}),
    effects,
  };
}

/** Core's preview of saving `form` as type `id` (§6.3): a card for a type no row uses, the review
 *  of D-535 for one in use, with names and the account's own words. */
export function previewFor(p: Projection, account: string, id: string, form: TypeForm, template: RelationTemplate | null = null, at = Date.now()): TypePreview {
  const names: Record<string, string> = {};
  for (const m of members(p)) names[m.id] = m.display_name ?? m.name;
  for (const g of groups(p)) names[g.id] = g.name;
  for (const c of channels(p, undefined, true)) {
    names[c.id] = c.kind === 'member_dm' ? `DM with ${(c.member_ids ?? []).map((m) => names[m] ?? 'someone').join(', ')}` : `#${c.name}`;
  }
  names[id] = form.name.trim() || 'Type';
  const w = parseWords(p.rows.system?.[account]?.fields.terminology as string | undefined);
  return previewType(p, account, snapshot(account, id, p, form, template), names, { system: w.system, front: w.front, fronting: w.fronting }, at);
}

/** The four D-540 starter templates as the Relationships page lists them. */
export function starters(p: Projection, account: string) {
  const all = core.relationTemplates(account);
  return STARTERS.map((x) => {
    const template = all[x.key];
    const now = formOf(p, template.id);
    return { ...x, id: template.id, template, exists: !!now, name: now?.name || x.name, form: now ?? fromFields(merged(template)) };
  });
}
