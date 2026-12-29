import { chatMembers } from './subsystems';
// Which chats this account may look at right now (D-097 members' private chats, D-098 private
// chats in DMs), for every place that lists chats or their messages: the chat list, pickers and
// search. One rule, chat-list.ts `privateVisible`; this binds it to a projection.
import { channels, members, messageById, ownMemberIds, spaces, type ChannelRow } from './data';
import type { MemberChange } from './many-members';
import { REACTION_REFUSED, writeReactions, type ReactionStore } from './reaction-write';
import { canWriteAs } from './posts';
import { chatExclusions, chatPrefs, privateVisible } from './chat-list';
import { useResolver } from './duals';
import { deviceIdentity } from './identity-device';
import { privateSides } from './chat-manage';
import { bodyPresence } from './front-view';
import { closedFor, COMPOSER_CLOSED, lineageOf, type Lineage } from './lineage';
import type { Projection } from './sync/client';

function indexChatView(p: Projection) {
  const ownMembers = members(p);
  return {
    ownMembers,
    ownIds: new Set(ownMembers.map((m) => m.id)),
    bySpace: new Map(spaces(p).map((s) => [s.id, s])),
    byId: new Map(channels(p, undefined, true).map((c) => [c.id, c])),
  };
}

/** The channel chain from the channel up to its root channel (threads only), refusing
 *  incomplete, cyclic or cross-space ancestry. */
export function threadChain(p: Projection, channel: ChannelRow | undefined, byId = new Map(channels(p, undefined, true).map((c) => [c.id, c])), ancestors?: ReadonlyMap<string, { channel_id: string }>): ChannelRow[] | undefined {
  const chain: ChannelRow[] = [];
  const seen = new Set<string>();
  let c = channel;
  while (c) {
    if (seen.has(c.id)) return undefined;
    seen.add(c.id);
    chain.push(c);
    if (c.kind !== 'thread') return chain;
    if (!c.parent_message_id) return undefined;
    const id = c.parent_message_id;
    const parent = (id in (p.rows.message ?? {}) ? messageById(p, id) : ancestors?.get(id)) as { channel_id: string } | undefined;
    const next = parent && byId.get(parent.channel_id);
    if (!next || next.space_id !== c.space_id) return undefined;
    c = next;
  }
  return undefined;
}

/** Resolve thread privacy through every ancestor, refusing incomplete or cyclic ancestry. */
export function privacyChannel(p: Projection, channel: ChannelRow | undefined, byId = new Map(channels(p, undefined, true).map((c) => [c.id, c]))): ChannelRow | undefined {
  const chain = threadChain(p, channel, byId);
  return chain?.[chain.length - 1];
}

export interface DeviceChatGuard {
  readonly acting: boolean;
  readonly hasExclusions: boolean;
  visible(channel: ChannelRow | undefined): boolean;
  maySpeak(channel: ChannelRow | undefined, memberId: string): boolean;
  /** What these members recorded here may be taken back: the server's rule, each id as it reads now. */
  mayTakeBack(channel: ChannelRow | undefined, memberIds: readonly string[]): boolean;
}

/** The one client adapter for §5.7 list/composer visibility. Without acting rows or an active exclusion
 *  pref it does not ask core at all, preserving today's behavior; otherwise core's `identityResolve`
 *  with the opt-in device view flag answers for this projection snapshot and reader (cached there).
 *  Malformed membership, unknown channels and non-own or unknown members fail closed everywhere,
 *  including on unaffected channels and the no-exclusion fast path. */
export function deviceChatGuard(p: Projection, accountId: string, viewingAs: string | null = null, now?: number, ancestors?: ReadonlyMap<string, { channel_id: string }>): DeviceChatGuard {
  let ownIds: Set<string> | undefined;
  const isOwnMember = (id: unknown): id is string => {
    if (typeof id !== 'string' || !id) return false;
    return (ownIds ??= ownMemberIds(p, accountId)).has(id);
  };
  const knownChannel = (channel: ChannelRow | undefined): channel is ChannelRow => {
    if (!channel || channel.invalid_membership) return false;
    const raw = p.rows.channel?.[channel.id];
    if (!raw?.exists) return false;
    const listed = raw.fields.member_ids;
    return listed == null || (Array.isArray(listed) && listed.every((id) => typeof id === 'string'));
  };
  const exclusions = chatExclusions(p.rows.pref ?? {}, accountId);
  const affected = new Set<string>();
  for (const [channel, ids] of exclusions) if (ids && ids.length) affected.add(channel);
  const acting = useResolver(p, accountId);
  /** Whose a private chat in a DM is on our side (D-098) decides who may take back what was recorded in it, or in a
   *  thread of it: core is asked there whatever else is set. A chain that can't be read counts as private. */
  const kept = (channel: ChannelRow) => {
    if (p.rows.space?.[channel.space_id]?.fields.kind !== 'dm') return false;
    const chain = threadChain(p, channel, undefined, ancestors);
    return !chain || !!chain[chain.length - 1].member_ids?.some(isOwnMember);
  };
  const recorded = (channel: ChannelRow, memberIds: readonly string[]) =>
    deviceIdentity(p, accountId, { reader: viewingAs, ancestors }).recorded(channel.id, memberIds, now ?? Date.now()).recordedAllowed === true;
  if (!affected.size && !acting) return {
    acting,
    hasExclusions: false,
    visible: (channel) => knownChannel(channel),
    maySpeak: (channel, memberId) => knownChannel(channel) && isOwnMember(memberId),
    mayTakeBack: (channel, memberIds) => knownChannel(channel) && memberIds.every(isOwnMember) && (!kept(channel) || recorded(channel, memberIds)),
  };
  const identity = deviceIdentity(p, accountId, { reader: viewingAs, ancestors });
  const at = () => now ?? Date.now();
  let byId: Map<string, ChannelRow> | undefined;
  // Threads may inherit an exclusion from any parent; a complete chain with no affected ancestor
  // needs no core query, while an incomplete chain fails closed through core like `threadChain`.
  const mayBeAffected = (channel: ChannelRow) => {
    if (acting || affected.has(channel.id)) return true;
    if (channel.kind !== 'thread') return false;
    byId ??= new Map(channels(p, undefined, true).map((c) => [c.id, c]));
    const chain = threadChain(p, channel, byId, ancestors);
    return !chain || chain.some((c) => affected.has(c.id));
  };
  return {
    acting, hasExclusions: affected.size > 0,
    visible(channel) {
      if (!knownChannel(channel)) return false;
      if (!mayBeAffected(channel)) return true;
      if (acting) return identity.query({ deviceList: true }, at()).deviceList?.[channel.id] === true;
      const access = identity.resolution(channel.id, null, at()).chatAccess as { visible?: boolean } | null;
      return access?.visible === true;
    },
    maySpeak(channel, memberId) {
      if (!knownChannel(channel) || !isOwnMember(memberId)) return false;
      if (!mayBeAffected(channel)) return true;
      if (acting) return identity.composer(channel.id, at()).deviceSpeakers?.includes(memberId) === true;
      return identity.resolution(channel.id, memberId, at()).maySpeak === true;
    },
    mayTakeBack(channel, memberIds) {
      if (!knownChannel(channel) || !memberIds.every(isOwnMember)) return false;
      return (!mayBeAffected(channel) && !kept(channel)) || recorded(channel, memberIds);
    },
  };
}

/** Reuse the same own-member index and batched permission answer for the picker. */
export function chatSpeakerCheck(p: Projection, account: string, viewingAs: string | null) {
  return deviceChatGuard(p, account, viewingAs).maySpeak;
}

export function visibleReaders(p: Projection, account: string, channel: string, ownMembers: string[]) {
  const answer = deviceIdentity(p, account).composer(channel);
  const access = answer.chatAccess as { visible: boolean; kept: string[] } | null;
  if (!access?.visible) return [];
  const excluded = new Set(answer.deviceExcluded);
  const kept = new Set(access.kept);
  return ownMembers.filter(id => (!kept.size || kept.has(id)) && !excluded.has(id));
}

export function privateSpeakers(p: Projection, account: string, channel: string, reader: string | null) {
  const access = deviceIdentity(p, account, { reader }).resolution(channel).chatAccess as { speakers: string[] } | null;
  return access?.speakers ?? [];
}

/** Our members a private chat lists: ours of a private chat in a DM (D-098), everyone listed in our own space. */
function listedMine(root: ChannelRow | undefined, space: { kind: string } | undefined, own: (id: string) => boolean): string[] {
  if (!root || !space) return [];
  const mine = space.kind === 'internal' ? root.member_ids ?? [] : privateSides(root, space, own)?.mine ?? [];
  return [...new Set(mine)];
}

export interface PrivateChatState {
  /** Everyone of ours it lists has ended and nobody stands in: who, and the remap that did it. */
  closed: { memberIds: string[]; remapId: string | null } | null;
  /** The same, but a maintainer keeps it open: `by`, who the maintainer reads as now. */
  keptOpen: { by: string[]; memberIds: string[]; remapId: string | null } | null;
  /** Whose chat it is now on our side: who the listed members read as, or whoever keeps it open. */
  members: string[];
}

/** THE answer to "did this private chat close for us, or does somebody keep it open?" (§4.5, D-443), for a thread
 *  too. Core's, wherever stored rows make core answer for chats at all (`useResolver`: every live maintainer
 *  does); without them lineage alone says the same. */
export function privateChatState(p: Projection, account: string, channel: ChannelRow | undefined, now = Date.now()): PrivateChatState {
  const ours = ownMemberIds(p, account);
  const root = privacyChannel(p, channel);
  const listed = listedMine(root, spaces(p).find((s) => s.id === root?.space_id), (id) => ours.has(id));
  const lineage = lineageOf(p, account, now);
  const open = { closed: null, keptOpen: null, members: lineage ? lineage.currentIds(listed) : listed };
  if (!root || !lineage || !listed.length) return open;
  if (!useResolver(p, account)) return { ...open, closed: closedFor(lineage, listed) };
  const access = deviceIdentity(p, account).resolution(root.id, null, now).chatAccess as
    { kept: string[]; closed_for_us: boolean; why: { maintainer?: { remap: string } }[] } | null;
  const ended = { memberIds: listed, remapId: listed.map((id) => lineage.endedBy(id)).find((id) => id !== null) ?? null };
  if (access?.closed_for_us) return { closed: ended, keptOpen: null, members: [] };
  const stood = (access?.why ?? []).flatMap((w) => (w.maintainer ? lineage.maintainersOf(w.maintainer.remap) : []));
  const by = stood.filter((id) => access!.kept.includes(id));
  return by.length ? { closed: null, keptOpen: { by, ...ended }, members: by } : open;
}

function chatShownFrom(
  p: Projection,
  index: ReturnType<typeof indexChatView>,
  accountId: string,
  viewingAs: string | null = null,
  lineage: Lineage | null = lineageOf(p, accountId),
  inside: (ids: string[]) => string[] = chatMembers(p, accountId, lineage),
  now?: number,
  guard: DeviceChatGuard = deviceChatGuard(p, accountId, viewingAs, now),
): (c: ChannelRow | undefined) => boolean {
  const switched = bodyPresence(p, accountId);
  // the front exactly as switched for both (D-102)
  const front = switched;
  const hidePrivate = chatPrefs(p.rows.pref ?? {}, accountId).hidePrivate;
  return (channel) => {
    const c = privacyChannel(p, channel, index.byId);
    if (!c || !index.bySpace.has(c.space_id)) return false;
    return (guard.acting || privateVisible(c, index.bySpace.get(c.space_id), front, viewingAs, hidePrivate, (m) => index.ownIds.has(m), switched, inside, lineage))
      && guard.visible(channel);
  };
}

export function chatShown(p: Projection, accountId: string, viewingAs: string | null = null): (c: ChannelRow | undefined) => boolean {
  return chatShownFrom(p, indexChatView(p), accountId, viewingAs);
}

export interface SendCheckResult {
  ok: boolean;
  reason?: string;
  authors: string[];
}

/** One send-time choke point across composer, async attachment staging, replies/quotes, and forwards:
 * fails closed if the chat closed for us, became hidden/unreadable, lost thread ancestry, or if any
 * author is no longer a permitted live writer at the moment ops are about to be queued. */
export function canSendNow(
  p: Projection,
  accountId: string,
  channelId: string,
  authors: readonly string[],
  opts: { viewingAs?: string | null; quoteSourceChannelId?: string; replyChannelId?: string; now?: number } = {},
): SendCheckResult {
  const index = indexChatView(p);
  const ch = index.byId.get(channelId);
  if (!ch || ch.archived || ch.invalid_membership) {
    return { ok: false, reason: 'This chat is no longer available.', authors: [] };
  }
  const root = privacyChannel(p, ch, index.byId);
  const sp = root && index.bySpace.get(root.space_id);
  if (!root || !sp) {
    return { ok: false, reason: ch.kind === 'thread' ? 'This thread is no longer available.' : 'This chat is no longer available.', authors: [] };
  }
  const now = opts.now ?? Date.now();
  const lineage = lineageOf(p, accountId, now);
  const sides = privateSides(root, sp, (id) => index.ownIds.has(id));
  if (privateChatState(p, accountId, root, now).closed) {
    return { ok: false, reason: COMPOSER_CLOSED, authors: [] };
  }
  const inside = chatMembers(p, accountId, lineage);
  const guard = deviceChatGuard(p, accountId, opts.viewingAs ?? null, now);
  const shown = chatShownFrom(p, index, accountId, opts.viewingAs ?? null, lineage, inside, now, guard);
  if (!shown(ch)) {
    return { ok: false, reason: 'This chat is private.', authors: [] };
  }
  if (opts.quoteSourceChannelId && !shown(index.byId.get(opts.quoteSourceChannelId))) {
    return { ok: false, reason: 'A quoted message is no longer available.', authors: [] };
  }
  if (opts.replyChannelId && !shown(index.byId.get(opts.replyChannelId))) {
    return { ok: false, reason: 'The message you are replying to is no longer available.', authors: [] };
  }
  const liveTargets = lineage ? new Set(lineage.currentIds(index.ownMembers.map((m) => m.id))) : null;
  const allowedMine = !guard.acting && sides?.mine.length ? inside(sides.mine) : null;
  const writable = new Set(
    index.ownMembers
      .filter((m) => canWriteAs(p, m.id, accountId) && (allowedMine ? allowedMine.includes(m.id) : !liveTargets || liveTargets.has(m.id)))
      .map((m) => m.id),
  );
  if (!authors.length || !authors.every((id) => writable.has(id))) {
    return { ok: false, reason: 'Choose who is speaking first.', authors: [] };
  }
  if (!authors.every((id) => guard.maySpeak(ch, id))) {
    return { ok: false, reason: 'Choose who is speaking first.', authors: [] };
  }
  return { ok: true, authors: [...authors] };
}

/** Whether every listed own member may speak in this chat under the same device view as the
 *  composer and send guard; acting rows and exclusions use the same core query. */
export function canSpeakAllInChat(
  p: Projection,
  accountId: string,
  channelId: string,
  memberIds: readonly string[],
  opts: { viewingAs?: string | null; now?: number } = {},
): boolean {
  if (!channelId || !memberIds.length) return false;
  const index = indexChatView(p);
  const ch = index.byId.get(channelId);
  if (!ch || !memberIds.every((id) => typeof id === 'string' && id !== '' && index.ownIds.has(id))) return false;
  const guard = deviceChatGuard(p, accountId, opts.viewingAs ?? null, opts.now);
  return memberIds.every((id) => guard.maySpeak(ch, id));
}

/** Whether one own member may speak in this chat under the same device view as the composer and
 *  send guard; acting rows and exclusions use the same core query. Used by the Chat composer UI. */
export function canSpeakInChat(
  p: Projection,
  accountId: string,
  channelId: string,
  memberId: string,
  opts: { viewingAs?: string | null; now?: number } = {},
): boolean {
  const ids = typeof memberId === 'string' && memberId ? [memberId] : [];
  return canSpeakAllInChat(p, accountId, channelId, ids, opts);
}

export type OpCreate = (kind: string, scope: string, entityId: string | null, payload: Record<string, unknown>) => unknown;

export interface EditWritePayload {
  text: string;
  entities: readonly unknown[];
  segments: readonly { offset?: number; length?: number; authors: readonly string[] }[];
}

/** The one action-time gate for message edits: every effective author in every resulting segment
 *  must still be an own member allowed to speak in that chat (core device view for exclusions),
 *  then one message.edit op is queued with the exact payload. */
export function queueEditNow(
  create: OpCreate,
  p: Projection,
  accountId: string,
  channelId: string,
  scope: string,
  messageId: string,
  payload: EditWritePayload,
  opts: { viewingAs?: string | null; now?: number } = {},
): boolean {
  if (!channelId || !scope || !messageId || typeof payload?.text !== 'string') return false;
  if (!Array.isArray(payload.entities) || !Array.isArray(payload.segments) || !payload.segments.length) return false;
  const authors = new Set<string>();
  for (const segment of payload.segments) {
    if (!segment || !Array.isArray(segment.authors) || !segment.authors.length) return false;
    for (const id of segment.authors) {
      if (typeof id !== 'string' || !id) return false;
      authors.add(id);
    }
  }
  if (!canSpeakAllInChat(p, accountId, channelId, [...authors], opts)) return false;
  create('message.edit', scope, messageId, {
    message_id: messageId,
    text: payload.text,
    entities: payload.entities,
    segments: payload.segments,
  });
  return true;
}

/** Whether reactions may change in this chat at all: neither it nor a chat its thread hangs from is archived. */
export function reactionsOpen(p: Projection, channel: ChannelRow | undefined): boolean {
  if (!channel || channel.archived) return false;
  return channel.kind !== 'thread' || !(threadChain(p, channel) ?? []).some((c) => c.archived);
}

/** The one action-time gate for reactions to a message, by a tap (`together`) or by several members at
 *  once: whoever adds must be able to speak there now, and what is taken back must be ours to take back.
 *  Either everything is queued or nothing. Null, or why nothing changed. */
export function queueReactionNow(
  store: ReactionStore,
  p: Projection,
  accountId: string,
  channelId: string,
  scope: string,
  messageId: string,
  emoji: string,
  change: MemberChange,
  opts: { together?: boolean; viewingAs?: string | null; now?: number } = {},
): string | null {
  const { add, remove } = change;
  const fine = (ids: unknown): ids is string[] => Array.isArray(ids) && ids.every((id) => typeof id === 'string' && !!id);
  if (!channelId || !scope || !messageId || typeof emoji !== 'string' || !emoji || !fine(add) || !fine(remove) || !(add.length + remove.length)) return REACTION_REFUSED;
  const channel = channels(p, undefined, true).find((c) => c.id === channelId);
  if (!reactionsOpen(p, channel)) return REACTION_REFUSED;
  if (add.length && !canSpeakAllInChat(p, accountId, channelId, add, opts)) return REACTION_REFUSED;
  if (remove.length && !deviceChatGuard(p, accountId, opts.viewingAs ?? null, opts.now).mayTakeBack(channel, remove)) return REACTION_REFUSED;
  return writeReactions(store, ['reaction.add', 'reaction.remove'], scope, messageId, change,
    (id) => ({ target_type: 'message', target_id: messageId, emoji, member_id: id }), !!opts.together);
}

/** Last message in the view whose authors' current membership can still speak now (used for ArrowUp edit). */
export function latestEditableMessage<T extends { deleted?: boolean; account_id?: string; occurred_at: number; authors: string[] }>(
  msgs: readonly T[],
  accountId: string,
  writableIds: ReadonlySet<string>,
  lineage?: Lineage | null,
): T | undefined {
  for (let i = msgs.length - 1; i >= 0; i--) {
    const m = msgs[i];
    if (m.deleted || m.account_id !== accountId || !m.authors.length) continue;
    const ok = m.authors.every((id) => {
      const cur = lineage ? lineage.current(id) : [id];
      return cur.length > 0 && cur.every((h) => writableIds.has(h));
    });
    if (ok) return m;
  }
  return undefined;
}
