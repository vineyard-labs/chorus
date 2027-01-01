// A chat this account can't view any more (D-453, SYNC §6.5 "A lost chat"): it stays in the chat list,
// greyed, until it is back or somebody takes it off this device's list (D-568). Android's `LostChats.kt` agrees.
import { chatTime } from './chat-list';
import type { LostChats, Projection } from './sync/client';

/** What its row and the opened chat say. */
export const lostLine = (since: number, now?: number): string => `No longer available since ${chatTime(since, now)}`;

/** Taken off this device's list, for this loss of it. */
export const offList = (lost: LostChats, id: string): boolean => lost.removed[id] !== undefined && lost.removed[id] === lost.since[id];

/** What the app would tell about a chat, without the lost ones: a mention there is neither listed nor counted. */
export function withoutLost<T extends { channelId?: string | null }>(items: T[], lost: LostChats): T[] {
  return items.filter((i) => !i.channelId || lost.since[i.channelId] === undefined);
}

type Tables = Pick<Projection['rows'], 'channel' | 'space'>;
let merged: { of: unknown[]; tables: Tables } | undefined;
const overlays = new WeakMap<Projection, { lost: LostChats; p: Projection }>();

/** The projection with the rows of the lost chats and their spaces beside the others, so the same rules list and
 * name them (whose private chat it is and who is here: D-097, D-098). Only for showing them: they have no messages. */
export function withLost(p: Projection, lost: LostChats): Projection {
  if (!Object.keys(lost.rows.channel).length) return p;
  const hit = overlays.get(p);
  if (hit?.lost === lost) return hit.p;
  // the same tables while neither side changed: the identity answers are kept by them
  const of = [p.rows.channel, p.rows.space, lost.rows];
  if (!merged || merged.of.some((t, i) => t !== of[i])) {
    merged = { of, tables: { channel: { ...lost.rows.channel, ...p.rows.channel }, space: { ...lost.rows.space, ...p.rows.space } } };
  }
  const out = { ...p, rows: { ...p.rows, ...merged.tables } };
  overlays.set(p, { lost, p: out });
  return out;
}
