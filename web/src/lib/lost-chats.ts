// A chat this account can't view any more (D-453, SYNC §6.5 "A lost chat"): it stays in the chat list,
// greyed, until it is back or somebody takes it off this device's list (D-568). Android's `LostChats.kt` agrees.
import { chatTime } from './chat-list';
import { channels, type ChannelRow } from './data';
import type { LostChats, Projection } from './sync/client';

/** What its row and the opened chat say. */
export const lostLine = (since: number, now?: number): string => `No longer available since ${chatTime(since, now)}`;

/** Taken off this device's list, for this loss of it. */
export const offList = (lost: LostChats, id: string): boolean => lost.removed[id] !== undefined && lost.removed[id] === lost.since[id];

/** What the app would tell about a chat, without the lost ones: a mention there is neither listed nor counted. */
export function withoutLost<T extends { channelId?: string | null }>(items: T[], lost: LostChats): T[] {
  return items.filter((i) => !i.channelId || lost.since[i.channelId] === undefined);
}

/** A lost chat, opened; `channel` is absent for one this device can't name. `back`: it was given back, and is here once
 * the server has gone through it again. */
export interface Opened { id: string; channel?: ChannelRow; since: number; back?: boolean }

/** The lost chat that `asked` (a chat's id, or `space:<id>`) opens: then nothing of a chat is there, and it never gives
 * way to another one (which would be marked read, and written in). `last`: what was open before, which stays while a
 * chat given back is not here yet. */
export function opened(p: Projection, lost: LostChats, asked: string | undefined, last?: Opened): Opened | undefined {
  if (!asked || !last && !Object.keys(lost.since).length) return undefined;
  const home = asked.startsWith('space:') ? asked.slice(6) : undefined;
  const here = channels(p);
  // a space whose chats are all lost is its lost chat, never another space's
  const inside = (c: ChannelRow | undefined) => c?.space_id === home && c?.kind !== 'thread' && !here.some((o) => o.space_id === home);
  const names = channels(withLost(p, lost));
  const id = home === undefined ? asked : names.find((c) => lost.since[c.id] !== undefined && inside(c))?.id;
  if (id !== undefined && lost.since[id] !== undefined) return { id, since: lost.since[id], channel: names.find((c) => c.id === id) };
  const same = last && (home === undefined ? last.id === asked : inside(last.channel)) && !here.some((c) => c.id === last.id);
  return same ? { ...last, back: true } : undefined;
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
