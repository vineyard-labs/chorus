// What a relationship's "More" sheet edits and writes (IDENTITY §5.2, §5.5, D-537; slice R2d2b).
// Pure: ids and the time come in, ops come out, written as one batch. The sheet's draft holds the
// wire values themselves, so an override this editor has no control for is kept as it is.
import type { Audience } from './profile-audience';
import type { Words } from './words';

export type Fields = Record<string, unknown>;
export interface StoredRow { id: string; fields: Fields }
export interface RelationOp { id: string; kind: string; scope: string; entity_id: string; payload: Fields }

export const CHANGED = 'This relationship changed on another device. Open it again.';
/** Save found the row in force when the screen had it not yet started or already ended, or the other way. */
export const MOVED = 'This relationship started or ended while this was open. Open it again.';

// ── "Only active when…": people here and hours of the day, all of them together ──
export interface Here { kind: 'here'; /** `member:<id>` or `group:<id>` */ who: string; front: string; /** none: any layer */ layers: string[] }
export interface Hours { kind: 'hours'; from: string; to: string; /** ISO weekdays */ days: number[] }
export type Clause = Here | Hours;
/** `other`: a stored condition these controls can't show (any, not, anyone), kept whole. */
export interface ConditionDraft { clauses: Clause[]; other?: unknown }
export const EVERY_DAY = [1, 2, 3, 4, 5, 6, 7];
export const DAY_NAMES = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
export const MAX_CLAUSES = 16;

const strings = (v: unknown): v is string[] => Array.isArray(v) && v.every((x) => typeof x === 'string');

function clauseOf(node: unknown, account: string): Clause | null {
  if (!node || typeof node !== 'object') return null;
  const [[kind, value]] = Object.entries(node) as [string, Fields][];
  if (kind === 'present' && value.who && typeof value.who === 'object') {
    if (value.layers !== undefined && !(strings(value.layers) && value.layers.length)) return null;
    const [[who, id]] = Object.entries(value.who);
    return { kind: 'here', who: `${who}:${id}`, front: (value.front as string | undefined) ?? account, layers: (value.layers as string[] | undefined) ?? [] };
  }
  if (kind === 'time') {
    const days = value.days === undefined ? EVERY_DAY : [...new Set(value.days as number[])].sort();
    return days.length ? { kind: 'hours', from: value.from as string, to: value.to as string, days } : null;
  }
  return null;
}

export function readCondition(stored: unknown, account: string): ConditionDraft {
  if (stored == null) return { clauses: [] };
  const all = (stored as Fields).all;
  const clauses = (Array.isArray(all) ? all : [stored]).map((n) => clauseOf(n, account));
  return clauses.length && clauses.length <= MAX_CLAUSES && clauses.every((c) => c !== null) ? { clauses } : { clauses: [], other: stored };
}

/** Body goes unnamed, as core's preview can check only that form exactly (D-545). */
export function writeCondition(d: ConditionDraft, account: string): unknown {
  if (d.other !== undefined) return d.other;
  const nodes = d.clauses.map((c): Fields => {
    if (c.kind === 'hours') return { time: { from: c.from, to: c.to, ...(c.days.length < 7 ? { days: [...c.days].sort() } : {}), zone: 'system' } };
    const at = c.who.indexOf(':');
    return { present: { who: { [c.who.slice(0, at)]: c.who.slice(at + 1) }, ...(c.front === account ? {} : { front: c.front }), ...(c.layers.length ? { layers: c.layers } : {}) } };
  });
  return nodes.length > 1 ? { all: nodes } : nodes[0] ?? null;
}

export function conditionProblem(d: ConditionDraft): string | null {
  for (const c of d.clauses) {
    if (c.kind === 'here' && !c.who) return 'Choose who has to be here.';
    if (c.kind === 'hours' && !(c.from && c.to)) return 'Choose both times.';
    if (c.kind === 'hours' && !c.days.length) return 'Choose at least one day.';
  }
  return null;
}
export const usesTime = (condition: unknown): boolean => JSON.stringify(condition ?? null).includes('"time":');

// ── overrides: follow the type, defer, off, or a value of its own (D-537) ──
type Shape = 'direction' | 'together' | 'scopes' | 'purposes';
export interface EffectRow { key: string; label: string; shape: Shape }
export interface EffectGroup { label: string; effects: EffectRow[] }

/** IDENTITY_STEP2 §6.2's names for the effects, with the account's own words. */
export const effectGroups = (w: Words): EffectGroup[] => [
  { label: 'Chats & speaking', effects: [
    { key: 'see', label: 'See private chats', shape: 'direction' },
    { key: 'act', label: 'Speak in private chats', shape: 'direction' },
    { key: 'see_messages', label: 'Read messages kept to them', shape: 'direction' },
    { key: 'inseparable', label: 'Excluded together', shape: 'together' },
  ] },
  { label: `${w.fronting.charAt(0).toUpperCase()}${w.fronting.slice(1)} & presence`, effects: [
    { key: 'present', label: 'Count as present for…', shape: 'purposes' },
    { key: 'one_shown', label: 'Show only one at a time', shape: 'scopes' },
    { key: 'shown', label: `Show as ${w.fronting} with them`, shape: 'direction' },
  ] },
  { label: 'Display', effects: [
    { key: 'side', label: 'Same side in chat', shape: 'direction' },
    { key: 'listed', label: 'List beside their name', shape: 'direction' },
    { key: 'posts', label: 'Show their posts on profile', shape: 'direction' },
  ] },
];
export const PURPOSES: [string, string][] = [
  ['access', 'Private chats'], ['mentions', '@front mentions'], ['reading', 'Read marks'], ['chat_alerts', 'Chat alerts'], ['authorship', 'Default speaker'],
];
export const scopes = (w: Words): [string, string][] => [
  ['fronts', `Our ${w.front} card and switcher`], ['lists', 'Our member lists'], ['others', 'Friends and shared spaces'],
];
const EFFECTS = ['see', 'act', 'see_messages', 'inseparable', 'present', 'one_shown', 'shown', 'side', 'listed', 'posts'];

export type Choice = 'inherit' | 'defer' | 'off' | 'forward' | 'back' | 'both' | 'own' | 'mixed';
const isMap = (v: unknown): v is Fields => !!v && typeof v === 'object' && !Array.isArray(v);
const WIRE: Partial<Record<Choice, unknown>> = { inherit: 'inherit', defer: null, off: 'off', forward: 'forward', back: 'back', both: 'both' };

/** Which choice a stored or drafted value is; `mixed` when its two directions differ in a way the
 *  list has no name for. */
export function choiceOf(v: unknown): Choice {
  if (v === undefined || v === 'inherit') return 'inherit';
  if (v === null) return 'defer';
  if (v === false) return 'off';
  if (v === true) return 'both';
  if (!isMap(v)) return v as Choice;
  if (!('forward' in v || 'back' in v)) return 'own';
  switch (JSON.stringify([v.forward ?? (v.forward === null ? null : 'inherit'), v.back ?? (v.back === null ? null : 'inherit')])) {
    case '["inherit","inherit"]': return 'inherit';
    case '[null,null]': return 'defer';
    case '[false,false]': return 'off';
    case '[true,null]': return 'forward';
    case '[null,true]': return 'back';
    case '[true,true]': return 'both';
    default: return 'mixed';
  }
}

/** The wire value of a choice, as a payload carries it. */
export function valueOf(choice: Choice, shape: Shape): unknown {
  if (shape === 'together' && (choice === 'both' || choice === 'off')) return choice === 'both';
  if (choice === 'own') return shape === 'scopes' ? { scopes: ['fronts', 'lists'] } : {};
  return WIRE[choice];
}

export interface Option { id: Choice; label: string }
/** `from`, `to`: null when the type reads the same from both ends. */
export function options(type: string, shape: Shape, ends: { from: string; to: string } | null, now: Choice): Option[] {
  const all: Option[] = [
    { id: 'inherit', label: `Follows "${type}"` }, { id: 'defer', label: 'Clear (defer to lower priority)' }, { id: 'off', label: 'Off' }];
  if (shape === 'scopes' || shape === 'purposes') all.push({ id: 'own', label: shape === 'scopes' ? 'Choose where' : 'Choose for each' });
  else {
    if (ends && shape === 'direction') all.push({ id: 'forward', label: `${ends.from} → ${ends.to}` }, { id: 'back', label: `${ends.to} → ${ends.from}` });
    all.push({ id: 'both', label: 'Both ways' });
  }
  if (!all.some((o) => o.id === now)) all.push({ id: now, label: now === 'mixed' ? 'Different each way' : 'One way' });
  return all;
}

/** The same value always reads the same: what a change is measured by, and what is written. A map
 *  names every purpose, because it replaces the stored one whole. */
function settled(key: string, v: unknown): unknown {
  if (key === 'present' && isMap(v)) {
    const each = PURPOSES.map(([p]) => [p, settled('', v[p])] as const);
    return each.every(([, x]) => x === 'inherit') ? 'inherit' : Object.fromEntries(each);
  }
  if (key === 'one_shown' && isMap(v)) {
    const on = ['fronts', 'lists', 'others'].filter((s) => (v.scopes as string[]).includes(s));
    return on.length ? { scopes: on } : 'off';
  }
  if (key === 'inseparable' || key === 'one_shown') return v === undefined ? 'inherit' : v;
  const choice = choiceOf(v);
  if (choice !== 'mixed') return choice in WIRE ? WIRE[choice] : v;
  const { forward = 'inherit', back = 'inherit' } = v as Fields;
  return { forward, back };
}

// ── the draft, and what it writes ──
export interface Draft { certain: boolean; condition: ConditionDraft; /** by effect key; absent follows the type */ overrides: Fields }

export function draftOf(row: StoredRow, account: string): Draft {
  return {
    certain: row.fields.certain !== false && row.fields.certain !== 0,
    condition: readCondition(row.fields.condition, account),
    overrides: Object.fromEntries(EFFECTS.filter((k) => row.fields[k] !== undefined).map((k) => [k, row.fields[k]])),
  };
}

/** Only what differs from the stored row: an untouched override is never written (D-537). */
export function changesOf(row: StoredRow, draft: Draft, account: string): Fields {
  const before = draftOf(row, account);
  const out: Fields = {};
  if (draft.certain !== before.certain) out.certain = draft.certain;
  const condition = writeCondition(draft.condition, account);
  if (JSON.stringify(condition) !== JSON.stringify(writeCondition(before.condition, account))) out.condition = condition;
  for (const key of EFFECTS) {
    const value = settled(key, draft.overrides[key]);
    if (JSON.stringify(value) !== JSON.stringify(settled(key, before.overrides[key]))) out[key] = value;
  }
  return out;
}

const LINK = ['from_member_id', 'to_kind', 'to_id', 'to_label'];
const SHARED = ['type_id', 'note', 'to_label', 'visibility'];
const KEPT = ['ends', 'until_at', 'certain', 'priority', 'condition'];

/** The row is still what the sheet opened on: anything a person can edit, not the server's stamps. */
export const sameRow = (a: StoredRow, b: StoredRow | null): boolean => {
  const text = (r: StoredRow) => JSON.stringify([...LINK, ...SHARED, ...KEPT, 'since_at', 'deleted_at', ...EFFECTS].map((k) => r.fields[k] === undefined ? 'absent' : [r.fields[k]]));
  return !!b && text(a) === text(b);
};
export const inForce = (row: StoredRow, at: number): boolean => ((row.fields.since_at as number | null) ?? -Infinity) < at && at < ((row.fields.until_at as number | null) ?? Infinity);

/** The last to be made, so an exclusive type lets every stored row claim its ends first. */
const NEWEST = { created_seq: null, created_hlc: 'ffffffffffff-ffff-ffffffff' };
/** The row as saving would leave it, for core's preview. "From now" is a fresh row in its place. */
export const proposed = (row: StoredRow, changes: Fields, fresh: boolean): StoredRow =>
  ({ id: row.id, fields: { ...row.fields, ...changes, ...(fresh ? NEWEST : {}) } });

interface Writer { account: string; newId: () => string }
const op = (w: Writer, kind: string, entity_id: string, payload: Fields): RelationOp => ({ id: w.newId(), kind, scope: `account:${w.account}`, entity_id, payload });

/** Technical (§5.5): the row as it should have been. */
export const updateInPlace = (w: Writer, row: StoredRow, changes: Fields): RelationOp[] => [op(w, 'relationship.set', row.id, changes)];

export interface Note { text: string; authors: string[]; audience: Audience }
/** Semantic (§5.5): the old row ends at `at` and a new one starts there. A pair with a v1 form keeps
 *  it (§3.1), in a patch of its own, so older devices still show it. */
export function recordChange(w: Writer, row: StoredRow, changes: Fields, at: number, note: Note | null): RelationOp[] {
  const f: Fields = { ...row.fields, ...changes };
  const pick = (keys: string[]) => Object.fromEntries(keys.filter((k) => f[k] != null).map((k) => [k, f[k]]));
  const id = w.newId();
  const v2 = {
    ...pick(KEPT), ...Object.fromEntries(EFFECTS.filter((k) => f[k] !== undefined && f[k] !== 'inherit').map((k) => [k, f[k]])),
    since_at: at, supersedes: row.id,
  };
  return [
    op(w, 'relationship.set', row.id, { until_at: at }),
    ...(f.form === 'v2' ? [op(w, 'relationship.set', id, { form: 'v2', ...pick(SHARED), ...v2 })]
      : [op(w, 'relationship.set', id, pick([...LINK, ...SHARED])), op(w, 'relationship.set', id, v2)]),
    ...(note?.text.trim() ? [op(w, 'post.create', w.newId(), {
      kind: 'note', authors: note.authors, title: null, text: note.text.trim(), entities: [], mood: null, tags: [], cw: null, visibility: note.audience,
    })] : []),
  ];
}
