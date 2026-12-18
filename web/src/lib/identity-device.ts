// The thin client bridge to core's R2r resolver (`identityResolve`) for this device's own data.
// The client caches per projection snapshot and reader; core owns every rule. Never use this
// device view as a server authorization decision (IDENTITY §11.5, D-536).
import { createSubscriber } from 'svelte/reactivity';
import { core, type IdentityCfg, type IdentityMoment, type IdentityQuery, type IdentityResolution, type Json } from './core';
import { channels } from './data';
import { wakeAt } from './lineage';
import { identityRows } from './duals';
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
  expiresAt: number;
}

export interface DeviceIdentity {
  /** Ask the §5.7 device view for one channel (and optionally one member's composer). */
  resolution(channel: string | null, member?: string | null, now?: number): IdentityResolution;
  /** The full counted answer (for the editor's inseparable notes), cached too. */
  counted(now?: number): IdentityResolution;
}

/** Per projection snapshot, account, reader and ancestor set; a new projection invalidates it. */
const resolvers = new WeakMap<Projection, Map<string, DeviceIdentity>>();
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
  let byKey = resolvers.get(p);
  if (!byKey) {
    byKey = new Map();
    resolvers.set(p, byKey);
  }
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
  const ask = (now: number, key: string, channel: string | null, member: string | null): IdentityResolution => {
    syncEpoch();
    const hit = cache.get(key);
    if (hit && now < hit.expiresAt) return hit.value;
    presence ??= devicePresence(p, accountId);
    chats ??= deviceChats(p, ancestors);
    cfgProjection ??= identityProjection(p);
    const query = channel == null ? undefined : ({
      deviceView: true,
      channel,
      ...(member != null ? { member } : {}),
    } as IdentityQuery & { deviceView: true });
    const moment: IdentityMoment = { at: now, presence, reader, chats };
    if (query) moment.query = query;
    const cfg: IdentityCfg = { projection: cfgProjection, account: accountId };
    const value = core.identityResolve(cfg, moment);
    const expiry = value.nextExpiryMs;
    const expiresAt = typeof expiry === 'number' && Number.isFinite(expiry) ? expiry : Number.POSITIVE_INFINITY;
    cache.set(key, { value, expiresAt });
    return value;
  };

  resolver = {
    resolution(channel, member = null, now = Date.now()) {
      resumeSub();
      const value = ask(now, `${channel ?? ''}\u0000${member ?? ''}`, channel, member);
      armWake(now);
      return value;
    },
    counted(now = Date.now()) {
      resumeSub();
      const value = ask(now, '\u0000counted', null, null);
      armWake(now);
      return value;
    },
  };
  byKey.set(key, resolver);
  return resolver;
}
