// Chat info > Advanced > Exclude members (IDENTITY §5.7, D-264; R2c).
// The account's per-channel exclusion preference is our own scope preference; visibility and the
// composer follow the shared core resolver (chat-visible.ts). Writer actions require the current
// server's writable welcome acknowledging `ident4` (D-536): SyncClient.mayWriteCapability('ident4')
// at presentation and again at the action itself.
import { CHAT_EXCLUDE, chatExclusions } from './chat-list';
import { threadChain } from './chat-visible';
import { channels } from './data';
import { useResolver } from './duals';
import { ownMembers } from './remap-input';
import { andNames, lineageOf } from './lineage';
import { deviceIdentity } from './identity-device';
import type { Projection } from './sync/client';

export const EXCLUSION_COPY = {
  advanced: 'Advanced',
  heading: 'Exclude members',
  dmShared: "Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list.",
  internal: 'Hides this chat from your lists while any excluded member is here.',
} as const;

export function exclusionKey(channelId: string): string {
  return `${CHAT_EXCLUDE}${channelId}`;
}

export function exclusionCopy(spaceKind: string | undefined): string {
  return spaceKind === 'internal' ? EXCLUSION_COPY.internal : EXCLUSION_COPY.dmShared;
}

export function exclusionSelection(p: Projection, accountId: string, channelId: string): string[] {
  const value = chatExclusions(p.rows.pref ?? {}, accountId).get(channelId);
  return Array.isArray(value) ? [...value] : [];
}

/** Saving nobody writes the documented `null` reset (not `[]`). */
export function exclusionValue(selected: readonly string[]): string[] | null {
  const ids = [...new Set(selected.filter((id): id is string => typeof id === 'string' && id !== ''))];
  return ids.length ? ids : null;
}

export function exclusionPayload(channelId: string, selected: readonly string[]): { device: string; key: string; value: string[] | null } {
  return { device: '', key: exclusionKey(channelId), value: exclusionValue(selected) };
}

export interface ExclusionChoice {
  id: string;
  name: string;
  selected: boolean;
  archived: boolean;
  deleted: boolean;
}

/** Active own members, plus every already-selected archived/deleted/unknown id so it stays removable
 *  without revealing a deleted member's name. */
export function exclusionChoices(p: Projection, accountId: string, channelId: string): ExclusionChoice[] {
  const selected = exclusionSelection(p, accountId, channelId);
  const selectedSet = new Set(selected);
  const own = ownMembers(p, accountId);
  const ownById = new Map(own.map((m) => [m.id, m]));
  const active = own.filter((m) => !m.deleted && !m.archived);
  const out: ExclusionChoice[] = active.map((m) => ({
    id: m.id,
    name: m.display_name ?? m.name,
    selected: selectedSet.has(m.id),
    archived: false,
    deleted: false,
  }));
  const seen = new Set(out.map((c) => c.id));
  for (const id of selected) {
    if (seen.has(id)) continue;
    seen.add(id);
    const m = ownById.get(id);
    if (!m || m.deleted) {
      out.push({ id, name: 'Removed member', selected: true, archived: false, deleted: true });
    } else {
      out.push({ id, name: m.display_name ?? m.name, selected: true, archived: m.archived, deleted: false });
    }
  }
  return out;
}

export function exclusionNameOf(p: Projection, accountId: string): (id: string) => string {
  const byId = new Map(ownMembers(p, accountId).map((m) => [m.id, m]));
  return (id) => {
    const m = byId.get(id);
    if (!m || m.deleted) return 'Removed member';
    return m.display_name ?? m.name;
  };
}

/** The parent channel's inherited exclusions for the display note only; access decisions stay in
 *  core's identityResolve. Resolves ids through Current lineage and ignores non-own ids like core. */
export function inheritedExclusions(
  p: Projection,
  accountId: string,
  channelId: string,
  lineage = lineageOf(p, accountId),
): { parentName: string; names: string[] } | null {
  const chain = threadChain(p, channels(p, undefined, true).find((c) => c.id === channelId));
  if (!chain || chain.length < 2) return null;
  const parentName = chain[1].name;
  const prefs = chatExclusions(p.rows.pref ?? {}, accountId);
  const ids = new Set<string>();
  for (const ancestor of chain.slice(1).reverse()) {
    for (const id of prefs.get(ancestor.id) ?? []) {
      for (const heir of (lineage ? lineage.current(id) : [id])) if (heir) ids.add(heir);
    }
  }
  if (!ids.size) return null;
  const own = new Map(ownMembers(p, accountId).map((m) => [m.id, m]));
  const names: string[] = [];
  for (const id of ids) {
    const m = own.get(id);
    if (!m) continue;
    const name = m.deleted ? 'Removed member' : (m.display_name ?? m.name);
    if (!names.includes(name)) names.push(name);
  }
  return names.length ? { parentName, names } : null;
}

export function exclusionNotes(opts: {
  selected: readonly string[];
  nameOf: (id: string) => string;
  inseparable?: ReadonlyMap<string, readonly string[]> | Record<string, readonly string[]>;
  inherited?: { parentName: string; names: readonly string[] } | null;
}): string[] {
  const out: string[] = [];
  const selectedSet = new Set(opts.selected);
  const inseparable: ReadonlyMap<string, readonly string[]> = opts.inseparable instanceof Map
    ? opts.inseparable
    : new Map(Object.entries(opts.inseparable ?? {}));
  for (const id of opts.selected) {
    const others = (inseparable.get(id) ?? []).filter((other) => other !== id && !selectedSet.has(other));
    if (!others.length) continue;
    out.push(`Also excludes ${andNames(others.map(opts.nameOf))} (excluded together with ${opts.nameOf(id)}).`);
  }
  if (opts.inherited?.names.length) {
    out.push(`Also inherits exclusions from #${opts.inherited.parentName}: ${andNames([...opts.inherited.names])}.`);
  }
  return out;
}

export function deviceInseparable(p: Projection, accountId: string, now = Date.now()): Record<string, string[]> {
  if (!useResolver(p, accountId)) return {};
  const counted = deviceIdentity(p, accountId).counted(now).counted as { inseparable?: Record<string, string[]> } | undefined;
  return counted?.inseparable ?? {};
}

export interface CapabilitySource {
  /** Server support only (D-536); deliberately never consulted as writer permission. */
  acknowledges?: (cap: string) => boolean;
  /** The welcome-v2 writer gate; the only real-source writer check. */
  mayWriteCapability?: (cap: string) => boolean;
  status?: string;
  signedOut?: unknown;
  readOnly?: unknown;
  device?: { signed_out?: unknown; account_id?: string } | null;
}

const present = (value: unknown): boolean => value !== null && value !== undefined && value !== false;

export function canWriteExclusions(s: CapabilitySource): boolean {
  if (s.status === 'signed-out' || s.status === 'no-device') return false;
  if (present(s.signedOut) || present(s.device?.signed_out)) return false;
  if (s.readOnly === true || typeof s.readOnly === 'string') return false;
  return typeof s.mayWriteCapability === 'function' && s.mayWriteCapability('ident4') === true;
}

export interface PrefWriter extends CapabilitySource {
  accountScope: string;
  create: (kind: string, scope: string, entityId: string | null, payload: unknown) => unknown;
}

/** Check the gate at the action itself (not only the disabled button) and write one pref.set. */
export function saveExclusions(target: PrefWriter, channelId: string, selected: readonly string[]): boolean {
  if (!channelId || !canWriteExclusions(target)) return false;
  target.create('pref.set', target.accountScope, null, exclusionPayload(channelId, selected));
  return true;
}
