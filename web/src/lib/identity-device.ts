// The thin client bridge to core's R2r resolver (`identityResolve`) for this device's own data.
// The client caches per identity input set and reader; core owns every rule. Never use this
// device view as a server authorization decision (IDENTITY §11.5, D-536).
import { createSubscriber } from 'svelte/reactivity';
import { core, type IdentityCfg, type ImpactPreview, type IdentityMoment, type IdentityQuery, type IdentityResolution, type Json, type TypePreview } from './core';
import { channels } from './data';
import { remapRows, wakeAt } from './lineage';
import { bodyPresence } from './front-view';
import { useResolver, identityRows, TABLES } from './duals';
import type { Projection } from './sync/client';

type Row = { exists?: boolean; fields: Record<string, unknown> };
type Ancestors = ReadonlyMap<string, { channel_id: string }>;

/** Only the tables core's device loader and lineage reader need: never message bodies. */
function identityProjection(p: Projection): Json {
  return {
    rows: { ...identityRows(p), system: p.rows.system ?? {} },
    sets: { group_membership: p.sets.group_membership ?? {} },
  };
}

/** The folded front system this device holds, in core's `front_system::System` shape. Unconfigured
 *  accounts fall back to the legacy Body front list so current recorded presence still counts. */
export function devicePresence(p: Projection, accountId: string): Json {
  const named = p.front_systems?.[accountId];
  if (named?.system) return named.system;
  const current = p.fronts[accountId]?.current ?? [];
  const own = current.map((e) => ({
    subject_type: e.subject_type,
    subject_id: e.subject_id,
    layer_id: e.level,
    is_primary: !!e.is_primary,
  }));
  if (!own.length) return { layers: {}, fronts: {} };
  return {
    layers: {},
    fronts: {
      [accountId]: {
        id: accountId,
        name: 'Body',
        own,
        authorship_layers: null,
        notification_layers: null,
      },
    },
  };
}

/** Every channel as core's `Chat` input, including threads' parent channel and own-space kind. */
export function deviceChats(p: Projection, ancestors?: Ancestors): Record<string, Json> {
  const spaces = (p.rows.space ?? {}) as Record<string, Row>;
  const messages = (p.rows.message ?? {}) as Record<string, Row>;
  const channelRows = (p.rows.channel ?? {}) as Record<string, Row>;
  const out: Record<string, Json> = {};
  for (const c of channels(p, undefined, true)) {
    const raw = channelRows[c.id];
    const spaceRow = spaces[c.space_id];
    const spaceKind = spaceRow?.exists ? spaceRow.fields.kind : undefined;
    const space = spaceKind === 'internal' || spaceKind === 'dm' || spaceKind === 'shared' ? spaceKind : 'other';
    const kind = c.kind === 'thread' || c.kind === 'member_dm' ? c.kind : 'text';
    let parent: string | null = null;
    if (kind === 'thread' && c.parent_message_id) {
      const id = c.parent_message_id;
      // A local row (even a tombstone) shadows the remote ancestor, matching search localOrAncestor.
      if (id in messages) {
        const message = messages[id];
        parent = message?.exists && typeof message.fields.channel_id === 'string' && message.fields.channel_id
          ? message.fields.channel_id
          : null;
      } else {
        const ancestor = ancestors?.get(id);
        parent = ancestor && ancestor.channel_id ? ancestor.channel_id : null;
      }
    }
    out[c.id] = {
      id: c.id,
      kind,
      space,
      listed: c.invalid_membership ? null : (c.member_ids ?? []),
      thread_parent_channel: parent,
      archived: !!c.archived,
      deleted: raw?.exists === true && raw.fields.deleted_at != null,
    };
  }
  return out;
}

interface CachedResolution {
  value: IdentityResolution;
  at: number;
  expiresAt: number;
}

export interface DeviceIdentity {
  composer(channel: string, now?: number): IdentityResolution;
  /** Ask the §5.7 device view for one channel (and optionally one member's composer). */
  resolution(channel: string | null, member?: string | null, now?: number): IdentityResolution;
  /** May what these members recorded in the channel be changed? */
  recorded(channel: string, members: readonly string[], now?: number): IdentityResolution;
  /** Additional stage-4 questions (audience, side and profile posts). */
  query(query: IdentityQuery, now?: number): IdentityResolution;
  /** The full counted answer, including the editor's inseparable notes. */
  counted(now?: number): IdentityResolution;
}

// Copy-on-write tables survive unrelated deltas. Messages are patched in place, so
// snapshot only thread parent rows (including tombstones that shadow remote ancestors).
type Answers = Map<string, DeviceIdentity>;
const snapshots = new WeakMap<Projection, Answers>();
const latest = new WeakMap<object, { inputs: unknown[]; answers: Answers }>();
function resolverMap(p: Projection): Answers {
  const hit = snapshots.get(p);
  if (hit) return hit;
  const inputs: unknown[] = [...TABLES.map(t => p.rows[t]), ...Object.values(remapRows(p)),
    p.rows.system, p.rows.space, p.rows.channel, p.sets.group_membership, p.fronts, p.front_systems];
  for (const c of Object.values(p.rows.channel ?? {})) {
    const parent = c.fields.parent_message_id;
    if (typeof parent === 'string') inputs.push(p.rows.message?.[parent]);
  }
  const key = p.rows.pref ?? p.fronts;
  const prior = latest.get(key);
  const answers = prior && inputs.length === prior.inputs.length && inputs.every((v, i) => v === prior.inputs[i])
    ? prior.answers : new Map<string, DeviceIdentity>();
  latest.set(key, { inputs, answers });
  snapshots.set(p, answers);
  return answers;
}
const ancestorIds = new WeakMap<object, number>();
let ancestorSeq = 0;
function ancestorKey(ancestors?: Ancestors): string {
  if (!ancestors?.size) return '0';
  let id = ancestorIds.get(ancestors);
  if (!id) {
    id = ++ancestorSeq;
    ancestorIds.set(ancestors, id);
  }
  return `a${id}`;
}

/** Refresh on returning to the tab or regaining the network: cached device answers are dropped
 *  and every live derivation re-resolves at the new moment, even outside an expiry boundary. */
let resumeVersion = 0;
const resumeSub = createSubscriber((update) => {
  const doc = typeof document !== 'undefined' ? document : null;
  const win = typeof window !== 'undefined' ? window : null;
  if (!doc && !win) return;
  const resumed = () => { resumeVersion += 1; update(); };
  const onVisibility = () => {
    if (!doc || (typeof doc.hidden === 'boolean' ? !doc.hidden : true)) resumed();
  };
  doc?.addEventListener('visibilitychange', onVisibility);
  win?.addEventListener('online', resumed);
  win?.addEventListener('pageshow', resumed);
  return () => {
    doc?.removeEventListener('visibilitychange', onVisibility);
    win?.removeEventListener('online', resumed);
    win?.removeEventListener('pageshow', resumed);
  };
});

export function deviceIdentity(
  p: Projection,
  accountId: string,
  opts: { reader?: string | null; ancestors?: Ancestors } = {},
): DeviceIdentity {
  resumeSub();
  const reader = opts.reader ?? null;
  const ancestors = opts.ancestors;
  const key = `${accountId}\u0000${reader}\u0000${ancestorKey(ancestors)}`;
  const byKey = resolverMap(p);
  let resolver = byKey.get(key);
  if (resolver) return resolver;

  const cache = new Map<string, CachedResolution>();
  let presence: Json | undefined;
  let chats: Json | undefined;
  let cfgProjection: Json | undefined;
  let epoch = resumeVersion;
  let wakeUntil = Number.POSITIVE_INFINITY;
  let wake: () => void = () => {};
  const syncEpoch = () => {
    if (epoch === resumeVersion) return;
    epoch = resumeVersion;
    cache.clear();
  };
  /** The earliest pending expiry among cached answers, as a Svelte invalidation subscription. */
  const armWake = (now: number) => {
    let next = Number.POSITIVE_INFINITY;
    for (const entry of cache.values()) {
      if (entry.expiresAt > now && entry.expiresAt < next) next = entry.expiresAt;
    }
    if (next !== wakeUntil) {
      wakeUntil = next;
      wake = next === Number.POSITIVE_INFINITY ? () => {} : createSubscriber(wakeAt(next));
    }
    wake();
  };
  const ask = (now: number, key: string, query?: IdentityQuery): IdentityResolution => {
    syncEpoch();
    const hit = cache.get(key);
    if (hit && now >= hit.at && now < hit.expiresAt) return hit.value;
    presence ??= devicePresence(p, accountId);
    const needsChats = query?.channel || query?.deviceList;
    if (needsChats) chats ??= deviceChats(p, ancestors);
    cfgProjection ??= identityProjection(p);
    const moment: IdentityMoment = { at: now, presence, reader, chats: needsChats ? chats : undefined };
    if (query) moment.query = query;
    const cfg: IdentityCfg = { projection: cfgProjection, account: accountId };
    const value = core.identityResolve(cfg, moment);
    const expiry = value.nextExpiryMs;
    const expiresAt = typeof expiry === 'number' && Number.isFinite(expiry) ? expiry : Number.POSITIVE_INFINITY;
    cache.set(key, { value, expiresAt, at: now });
    return value;
  };

  resolver = {
    composer(channel, now = Date.now()) {
      return this.query({ channel, deviceView: true, deviceSpeakers: true }, now);
    },
    recorded(channel, members, now = Date.now()) {
      return this.query({ channel, deviceView: true, recorded: [...members] }, now);
    },
    resolution(channel, member = null, now = Date.now()) {
      resumeSub();
      const value = ask(now, `${channel ?? ''}\u0000${member ?? ''}`, channel == null ? undefined : { deviceView: true, channel, member });
      armWake(now);
      return value;
    },
    query(query, now = Date.now()) {
      resumeSub();
      const value = ask(now, JSON.stringify(query), query);
      armWake(now);
      return value;
    },
    counted(now = Date.now()) {
      resumeSub();
      const value = ask(now, '\u0000counted');
      armWake(now);
      return value;
    },
  };
  byKey.set(key, resolver);
  return resolver;
}

interface Edge { from: string; to: string; reltype: string }
interface Entry { member: string; primary?: boolean; layers?: string[]; why: { edge?: Edge; here?: { layers: string[] } }[] }
interface Counted {
  fronting?: Entry[];
  present: Record<string, Record<string, Entry[]>>;
  edges?: { see_messages?: Edge[] };
}

export function countedFronting(p: Projection, account: string): Set<string> {
  const ids = useResolver(p, account)
    ? ((deviceIdentity(p, account).counted().counted as Counted).fronting ?? []).map(e => e.member)
    : bodyPresence(p, account).filter(e => e.subject_type === 'member' && (e.level === 'front' || e.level === 'cocon')).map(e => e.subject_id);
  return new Set(ids);
}

export function purposePool(p: Projection, account: string, front: string, purpose: 'access' | 'reading' | 'mentions' | 'authorship') {
  const counted = deviceIdentity(p, account).counted().counted as Counted;
  return counted.present[front]?.[purpose] ?? [];
}

export function authorshipPool(p: Projection, account: string, front: string) {
  const { fronting, eligible_fronting } = deviceIdentity(p, account).query({ authorshipFront: front }).authorship!;
  return { fronting, eligible_fronting };
}

export function shownBody(p: Projection, account: string) {
  const entries = [...bodyPresence(p, account)];
  const via = new Map<string, string>();
  if (useResolver(p, account)) {
    for (const e of deviceIdentity(p, account).counted().shown as Entry[]) {
      const source = e.why.find(r => r.edge)?.edge?.to;
      if (!source || entries.some(r => r.subject_type === 'member' && r.subject_id === e.member)) continue;
      const level = e.why.find(r => r.here)?.here?.layers[0] ?? 'front';
      entries.push({ subject_type: 'member', subject_id: e.member, level, is_primary: false });
      via.set(e.member, source);
    }
  }
  return { entries, via };
}

function typeName(p: Projection, edge: Edge) {
  return String(p.rows.relationship_type?.[edge.reltype]?.fields.name ?? 'Relationship');
}

export function listedBeside(p: Projection, account: string, id: string) {
  if (!useResolver(p, account)) return [];
  return (deviceIdentity(p, account).counted().listed as Edge[])
    .filter(edge => edge.to === id).map(edge => ({ member: edge.from, name: typeName(p, edge) }));
}

export function audienceReaders(p: Projection, account: string, listed: string[]) {
  const answer = deviceIdentity(p, account).query({ listed }).audience;
  return answer && answer !== 'any' ? answer.only : [];
}

// Only describe readers granted by core. Edges supply labels, never authorization.
export function audienceInfo(p: Projection, account: string, listed: string[], readers: string[]) {
  if (!useResolver(p, account)) return [];
  const allowed = audienceReaders(p, account, listed);
  const counted = deviceIdentity(p, account).counted().counted as Counted;
  return (counted.edges?.see_messages ?? []).filter(edge =>
    readers.includes(edge.from) && !listed.includes(edge.from) && allowed.includes(edge.from) && allowed.includes(edge.to)
  ).map(edge => ({ reader: edge.from, target: edge.to, name: typeName(p, edge) }));
}

/** IDENTITY_STEP2 §5 (D-534, D-535, D-545): what saving `change`, a whole relation type snapshot,
 *  would do, over this device's own rows, presence and chats. Core words every line; the editor
 *  shows them as returned. */
export function previewType(
  p: Projection,
  account: string,
  change: Json,
  names: Record<string, string>,
  terminology: Record<string, string>,
  at: number = Date.now(),
): TypePreview {
  return core.identityPreviewType(
    { projection: identityProjection(p), account },
    { at, presence: devicePresence(p, account), chats: deviceChats(p), names, terminology },
    change,
  );
}

/** A relationship as it would stand: every projected field, edits laid over the stored ones. */
export interface ProposedRow { id: string; fields: Record<string, unknown> }
export interface PreviewWords { names: Record<string, string>; terminology: Record<string, string> }

/** Core's account of what `row` does and what saving it changes (IDENTITY_STEP2 §5). Nothing is
 *  judged here: a v1 row only gets the ends its own columns name, as core reads it from storage.
 *  `type` stands in for one this account has not written yet (a template). */
export function previewRelation(
  p: Projection, account: string, row: ProposedRow, words: PreviewWords,
  type: ProposedRow | null = null, at = Date.now(),
): ImpactPreview {
  const base = identityProjection(p) as { rows: Record<string, Record<string, unknown>>; sets: unknown };
  const types = (base.rows.relationship_type ?? {}) as Record<string, Row>;
  const stored = type && !types[type.id]?.exists ? { ...types, [type.id]: { exists: true, fields: type.fields } } : types;
  const f = row.fields;
  const same = stored[f.type_id as string]?.fields.is_symmetric;
  const role = (side: string) => (same === true || same === 1 ? 'peer' : side);
  const ends = Array.isArray(f.ends) ? f.ends : [
    { role: role('from'), kind: 'member', id: f.from_member_id }, { role: role('to'), kind: 'member', id: f.to_id }];
  const change = {
    id: row.id, type_id: f.type_id, ends, since_at: f.since_at ?? null, until_at: f.until_at ?? null,
    certain: f.certain !== false, priority: f.priority ?? null, condition: f.condition ?? null, effects: f,
    created_seq: f.created_seq ?? null, created_hlc: f.created_hlc ?? null,
  };
  return core.identityPreviewRelation(
    { projection: { ...base, rows: { ...base.rows, relationship_type: stored } }, account },
    { at, presence: devicePresence(p, account), chats: deviceChats(p), ...words }, change);
}
