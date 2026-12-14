import { chatMembers } from './subsystems';
// Which chats this account may look at right now (D-097 members' private chats, D-098 private
// chats in DMs), for every place that lists chats or their messages: the chat list, pickers and
// search. One rule, chat-list.ts `privateVisible`; this binds it to a projection.
import { channels, members, messageById, spaces, type ChannelRow } from './data';
import { canWriteAs } from './posts';
import { chatPrefs, privateVisible } from './chat-list';
import { privateSides } from './chat-manage';
import { bodyPresence } from './front-view';
import { closedFor, lineageOf, type Lineage } from './lineage';
import type { Projection } from './sync/client';

/** Resolve thread privacy through every ancestor, refusing incomplete or cyclic ancestry. */
export function privacyChannel(p: Projection, channel: ChannelRow | undefined, byId = new Map(channels(p, undefined, true).map((c) => [c.id, c]))): ChannelRow | undefined {
  const seen = new Set<string>();
  let c = channel;
  while (c?.kind === 'thread') {
    if (seen.has(c.id) || !c.parent_message_id) return undefined;
    seen.add(c.id);
    const parent = messageById(p, c.parent_message_id);
    const next = parent && byId.get(parent.channel_id);
    if (!next || next.space_id !== c.space_id) return undefined;
    c = next;
  }
  return c;
}

export function chatShown(p: Projection, accountId: string, viewingAs: string | null = null): (c: ChannelRow | undefined) => boolean {
  const own = new Set(members(p).map((m) => m.id));
  const lineage = lineageOf(p, accountId);
  const inside = chatMembers(p, accountId, lineage);
  const switched = bodyPresence(p, accountId);
  // the front exactly as switched for both (D-102)
  const front = switched;
  const hidePrivate = chatPrefs(p.rows.pref ?? {}, accountId).hidePrivate;
  const bySpace = new Map(spaces(p).map((s) => [s.id, s]));
  const byId = new Map(channels(p, undefined, true).map((c) => [c.id, c]));
  const shown = (channel: ChannelRow | undefined): boolean => {
    const c = privacyChannel(p, channel, byId);
    if (!c || !bySpace.has(c.space_id)) return false;
    return privateVisible(c, bySpace.get(c.space_id), front, viewingAs, hidePrivate, (m) => own.has(m), switched, inside, lineage);
  };
  return (c) => shown(c);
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
  const byId = new Map(channels(p, undefined, true).map((c) => [c.id, c]));
  const bySpace = new Map(spaces(p).map((s) => [s.id, s]));
  const ch = byId.get(channelId);
  if (!ch || ch.archived || ch.invalid_membership) {
    return { ok: false, reason: 'This chat is no longer available.', authors: [] };
  }
  const root = privacyChannel(p, ch, byId);
  const sp = root && bySpace.get(root.space_id);
  if (!root || !sp) {
    return { ok: false, reason: ch.kind === 'thread' ? 'This thread is no longer available.' : 'This chat is no longer available.', authors: [] };
  }
  const lineage = lineageOf(p, accountId, opts.now ?? Date.now());
  const ownIds = new Set(members(p).map((m) => m.id));
  const sides = privateSides(root, sp, (id) => ownIds.has(id));
  const closedIds = sides?.mine.length ? sides.mine : sp.kind === 'internal' && root.member_ids?.length ? root.member_ids : [];
  if (closedFor(lineage, closedIds)) {
    return { ok: false, reason: "You can't write here any more.", authors: [] };
  }
  const shown = chatShown(p, accountId, opts.viewingAs ?? null);
  if (!shown(ch)) {
    return { ok: false, reason: 'This chat is private.', authors: [] };
  }
  if (opts.quoteSourceChannelId && !shown(byId.get(opts.quoteSourceChannelId))) {
    return { ok: false, reason: 'A quoted message is no longer available.', authors: [] };
  }
  if (opts.replyChannelId && !shown(byId.get(opts.replyChannelId))) {
    return { ok: false, reason: 'The message you are replying to is no longer available.', authors: [] };
  }
  const liveTargets = lineage ? new Set(lineage.currentIds(members(p).map((m) => m.id))) : null;
  const allowedMine = sides?.mine.length ? chatMembers(p, accountId, lineage)(sides.mine) : null;
  const writable = new Set(
    members(p)
      .filter((m) => canWriteAs(p, m.id, accountId) && (allowedMine ? allowedMine.includes(m.id) : !liveTargets || liveTargets.has(m.id)))
      .map((m) => m.id),
  );
  if (!authors.length || !authors.every((id) => writable.has(id))) {
    return { ok: false, reason: 'Choose who is speaking first.', authors: [] };
  }
  return { ok: true, authors: [...authors] };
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
