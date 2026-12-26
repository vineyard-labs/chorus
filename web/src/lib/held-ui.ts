// "Waiting for you" (IDENTITY §8.5): the one place that turns core's `heldView` into what the badge, the rows and the cards
// say, and a press into its ops (D-443). Which change waits, and why, core says; nothing here decides it again.
// `held-desk.ts` does the pressing. Android's `HeldUi` agrees (`fixtures/identity/held/ui_cards.json`, `place_trash.json`).
import { deviceName, OTHER_DEVICE, THIS_DEVICE } from './front-reviews';
import { asked, named, type HeldAsked, type HeldPlacing, type HeldWrite } from './held-place';
import { CHECKING_HELD, changeLine, names, type Entry } from './remap';
import { ERASED_ELSEWHERE, HELD_REFUSED, NOT_ERASED } from './sync-issues';
import type { HeldChange, HeldItem, HeldOp, HeldView } from './sync/client';

export { ERASED_ELSEWHERE, HELD_REFUSED, NOT_ERASED };

/** What the cards take from the app beside core's answer: names, the device this is, and how it writes a date. */
export interface HeldWords {
  name: (id: string) => string;
  /** Whoever a front entry names, by type: a member, a subsystem or a state. */
  subject: (type: string, id: string) => string;
  layer: (id: string) => string;
  /** The front a switch is on, where there is more than one. */
  front: (id: string) => string | null;
  devices: ReadonlyMap<string, string>;
  me: string | undefined;
  date: (ms: number) => string;
  time: (ms: number) => string;
}

/** What a press asks first: a title, and either `choices` (each with its line) or `lines` alone. */
export interface HeldQuestion { title: string; lines: string[]; choices: string[] }

/** One change that waits, or that was set aside. */
export interface HeldCard {
  id: string;
  device: string | null;
  at: number;
  /** What it is ("Switch to Kit (Fronting)", "Remap from 3 Nov 2026, 10:48"), a remap's changes under it, and what else it would do. */
  title: string;
  changes: string[];
  plan: string | null;
  planAll: string[];
  /** The device, the front and the time. */
  meta: string;
  reasons: string[];
  /** Its review items, which a press answers together. */
  items: string[];
  /** It can't just be applied: someone has to say who this was. */
  placing: HeldPlacing | null;
  /** The switches "Apply up to this remap" moves to Trash, with the front of each (null: an old switch, without one). */
  upTo: { id: string; front: string | null }[];
  /** Every item of it, when core lets it be deleted for good; else empty. */
  erase: string[];
  aside: HeldQuestion | null;
  /** Its buttons are there and can't be pressed. */
  disabled: boolean;
  eraseOff: boolean;
  /** "Delete forever" was pressed and it is still here: the server says when it is gone. */
  deleting: boolean;
  /** Why it couldn't be deleted. */
  problem: string | null;
  /** It was set aside: a row in Trash. */
  trash: boolean;
  /** In Trash: what "More" says where it can't be deleted for good. */
  whyNot: string | null;
}

export interface HeldGroup { device: string; apply: string | null; cards: HeldCard[] }
export interface HeldSection {
  banners: string[];
  empty: string | null;
  bulk: { applyAll: boolean; note: string | null } | null;
  groups: HeldGroup[];
  quarantined: boolean;
}

export const APPLY = 'Apply';
export const PLACE = 'Place this change';
export const SET_ASIDE = 'Set aside';
export const UP_TO = 'Apply up to this remap';
export const ERASE = 'Delete forever';
export const APPLY_ALL = 'Apply all';
export const DISCARD_ALL = 'Discard all';
export const MORE = 'More';
export const RESTORE = 'Restore';
export const TITLE = 'Waiting for you';
export const ASIDE = 'Set-aside changes';
export const STILL_ASIDE = "Not saved. It's still in Trash.";
export const DELETING = 'Deleting…';
export const DELETED = 'Deleted forever.';
export const SAVING = 'Saving…';
/** The remap sheet's words, for one change among several. */
export const CHANGED = 'Something changed while you were looking. Nothing was changed; check it over again.';
/** Core's: more ops than this can't stand or fall together. */
export const MAX_UNIT = 64;
export const TOO_LARGE = 'This change is too large to place in one go.';
const ASIDE_NOW = 'Set aside in Trash.';
const WAITS_NOW = 'Back in Waiting for you.';
const NOTHING_HERE = 'Nothing here';
const ASIDE_EMPTY = 'Nothing set aside.';
const EMPTY = 'Nothing waiting for you.';
const RETURNS = 'Returns to Waiting for you in Front history.';
const QUARANTINED = 'Held changes need a repair on your server. Ask whoever runs it. Your own front history still works here.';
const PAUSED = 'Held changes are paused on your server. What you chose here is saved and sent when it goes on.';
const SAVED = "Saved on this device. Your server checks it when you're online.";
/** Web's own: a tab that doesn't sync isn't told what may be deleted. */
const ONE_TAB = 'Open Chorus in one tab to delete forever.';
const CONNECT = 'Connect to your server to delete forever.';
const CHECKING = 'Checking with your server.';
const GENERAL = 'Waiting for your review before applying.';
const RESTORED = 'Recovered after a restore. Waiting for you to check.';
const ASIDE_TITLE = 'Set this remap aside?';
export const DISCARD_ASK: HeldQuestion = { title: 'Discard all waiting changes?', lines: ['Keep the last online state and set these aside in Trash?'], choices: [] };
export const ERASE_ASK: HeldQuestion = { title: 'Delete this unsaved change forever?', lines: ["This can't be undone. It was never part of your history."], choices: [] };

export const NONE: HeldSection = { banners: [], empty: null, bulk: null, groups: [], quarantined: false };

// ── how many, on the tab, over the front, in Notifications ──

export const stateOf = (view: HeldView | null, id: string): string | undefined => view?.outcomes?.[id]?.state;
const within = (view: HeldView | null, state: string): string[] =>
  (view?.on ? Object.keys(view.outcomes ?? {}).filter((id) => stateOf(view, id) === state).sort() : []);

/** The changes that wait, as core says; none without held review. */
export const waiting = (view: HeldView | null): string[] => within(view, 'waiting');
/** Those that were set aside. */
export const trashed = (view: HeldView | null): string[] => within(view, 'trash');
/** Core's list is whole, so what isn't in it is gone. */
const whole = (view: HeldView): boolean => view.on && !view.checking && !view.quarantined;
const deleted = (view: HeldView, states: (string | undefined)[]): boolean =>
  whole(view) && states.length > 0 && states.every((s) => s === undefined || s === 'erased');

const count = (n: number): string => `${n} ${n === 1 ? 'change' : 'changes'}`;
export const badge = (n: number): string | null => (n <= 0 ? null : n > 99 ? '99+' : String(n));
export const badgeLabel = (n: number): string | null => (n <= 0 ? null : `Fronting, ${n} waiting for you`);
export const frontBanner = (n: number): string | null => (n <= 0 ? null : `${count(n)} waiting for you`);

/** A name of ours in the middle of a sentence. */
const quiet = (device: string): string => (device === THIS_DEVICE || device === OTHER_DEVICE ? device.toLowerCase() : device);
const applyLabel = (device: string): string =>
  (device === THIS_DEVICE ? "Apply this device's" : device === OTHER_DEVICE ? "Apply the other device's" : `Apply ${device}'s`);

/** The one row in Notifications: how many, and from which device when it is one. No names of members. */
export function notification(view: HeldView | null, words: Pick<HeldWords, 'devices' | 'me'>): string | null {
  const ids = waiting(view);
  if (!ids.length) return null;
  const devices = new Set(ids.map((id) => view?.ops?.[id]?.device_id ?? null));
  const from = devices.size === 1 ? ` from ${quiet(deviceName(words.devices, [...devices][0], words.me))}` : '';
  return `${count(ids.length)}${from} ${ids.length === 1 ? 'is' : 'are'} waiting for you`;
}

/** When the newest of them counts, to order the row by. */
export const newest = (view: HeldView | null): number => Math.max(0, ...waiting(view).map((id) => view?.ops?.[id]?.at ?? 0));

// ── the two lists ──

const byOp = (view: HeldView): Map<string, HeldItem[]> => {
  const out = new Map<string, HeldItem[]>();
  for (const i of view.items ?? []) out.set(i.op_id, [...(out.get(i.op_id) ?? []), i]);
  return out;
};
/** With a repair needed nothing can be chosen, so nothing is promised about it. */
const state = (view: HeldView): string[] => (view.quarantined ? [QUARANTINED] : view.paused ? [PAUSED] : []);
const order = (a: { at: number; id: string }, b: { at: number; id: string }): number => a.at - b.at || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
export const cardsOf = (s: HeldSection | null): HeldCard[] => s?.groups.flatMap((g) => g.cards) ?? [];

type Remaps = { id: string; effective_at: number }[];

/** `erasable`: the items core's `canEraseHeld` says yes to. `remaps`: the recorded ones, to date a reversal. */
export function section(view: HeldView | null, words: HeldWords, erasable: ReadonlySet<string> = new Set(), remaps: Remaps = []): HeldSection {
  if (!view?.on) return NONE;
  const items = byOp(view);
  const cards = waiting(view).map((id) => card(view, id, items.get(id) ?? [], words, erasable, remaps, false));
  const open = cards.filter((c) => !c.deleting);
  const toPlace = open.filter((c) => c.placing).length;
  const devices = new Map<string | null, HeldCard[]>();
  for (const c of cards.sort(order)) devices.set(c.device, [...(devices.get(c.device) ?? []), c]);
  const last = (g: HeldCard[]) => g[g.length - 1];
  const groups = [...devices.values()].sort((a, b) => last(b).at - last(a).at || (last(a).id < last(b).id ? -1 : 1));
  const titles = groups.map((g) => deviceName(words.devices, g[0].device, words.me));
  return {
    banners: [...state(view), ...(view.checking ? [CHECKING_HELD] : [])],
    empty: cards.length || view.quarantined || view.checking ? null : EMPTY,
    bulk: open.length < 2 || view.quarantined ? null
      : { applyAll: toPlace < open.length, note: toPlace === 0 ? null : toPlace === 1 ? '1 needs placing first.' : `${toPlace} need placing first.` },
    groups: groups.map((g, i) => ({
      // two devices of one name, or without any: told apart by when each last changed something
      device: titles.filter((t) => t === titles[i]).length > 1 ? `${titles[i]} · ${words.time(last(g).at)}` : titles[i],
      apply: groups.length > 1 && !view.quarantined && g.some((c) => !c.placing && !c.deleting) ? applyLabel(titles[i]) : null,
      cards: g,
    })),
    quarantined: view.quarantined,
  };
}

/** Not for "checking" alone: it would come and go at every start. `linked`: a link leads here. */
export const appears = (s: HeldSection | null, linked: boolean): boolean =>
  !!s && (cardsOf(s).length > 0 || s.quarantined || (linked && (s.banners.length > 0 || s.empty !== null)));

/** This tab's place in the world: connected to the server, and the one of the browser's tabs that syncs. */
export interface HeldReach { live: boolean; leader: boolean }

/** Trash's "Set-aside changes", the newest first: what core says was set aside. */
export function trash(view: HeldView | null, words: HeldWords, erasable: ReadonlySet<string>, reach: HeldReach, remaps: Remaps = []): HeldSection {
  if (!view?.on) return NONE;
  const items = byOp(view);
  const rows = trashed(view).map((id) => {
    const c = card(view, id, items.get(id) ?? [], words, erasable, remaps, true);
    return { ...c, reasons: [...c.reasons, RETURNS], whyNot: c.erase.length || c.disabled ? null : whyNot(view, id, items.get(id) ?? [], reach) };
  }).sort((a, b) => b.at - a.at || (a.id < b.id ? -1 : 1));
  return {
    ...NONE,
    banners: rows.length ? state(view) : [],
    empty: rows.length ? null : view.checking ? CHECKING_HELD : ASIDE_EMPTY,
    groups: rows.length ? [{ device: ASIDE, apply: null, cards: rows }] : [],
    quarantined: view.quarantined,
  };
}

/** What will never change comes first: neither another tab nor connecting helps there. */
function whyNot(view: HeldView, id: string, items: HeldItem[], reach: HeldReach): string | null {
  const op = view.ops[id];
  if (op?.unpacked?.length) return "Can't be deleted forever: its edits were already handled.";
  if ((op?.payload?.companion_ids as string[] | undefined)?.length) return "Can't be deleted forever: it created members.";
  // whether it ever counted isn't known any more: nothing to say about it
  if (items.some((i) => i.reason === 'restored')) return null;
  return outOfReach(view, reach);
}

const outOfReach = (view: HeldView | null, reach: HeldReach): string | null => (!reach.leader ? ONE_TAB : !reach.live ? CONNECT : view?.checking ? CHECKING : null);

/** What Trash says with nothing to list; `any`: something is there that isn't shown. Null: nothing yet, until core has
 *  answered (`view` is null until then). */
export const trashEmpty = (view: HeldView | null, any: boolean): string | null =>
  (any ? NOTHING_HERE : !view ? null : view.on && view.checking ? CHECKING_HELD : 'Trash is empty');

/** For Trash's search: `needle` in lower case. */
export const matches = (c: HeldCard, needle: string): boolean => [c.title, c.meta, ...c.changes, ...c.reasons].some((t) => t.toLowerCase().includes(needle));

/** What of `s` the page Trash shows on the tab `tab` for a search. `acted`: something was pressed, so the heading stays,
 *  for the focus and for what is said; it is never there with nothing under it (`empty`). */
export function asideList(s: HeldSection | null, acted: boolean, tab: string, query: string): { rows: HeldCard[]; visible: boolean; empty: string | null } {
  const needle = query.trim().toLowerCase();
  const rows = tab === 'all' ? cardsOf(s).filter((c) => matches(c, needle)) : [];
  return { rows, visible: tab === 'all' && !!s && (rows.length > 0 || acted), empty: rows.length ? null : s?.empty ?? NOTHING_HERE };
}

/** Every item of it is answered, whichever of them core still waits for: it doesn't say which, and answering one again
 *  changes nothing. Only who it was isn't asked twice. Out of Trash come only those that were set aside. */
function card(view: HeldView, id: string, all: HeldItem[], words: HeldWords, erasable: ReadonlySet<string>, remaps: Remaps, inTrash: boolean): HeldCard {
  const op = view.ops?.[id];
  const payload = op?.payload ?? {};
  const items = all.filter((i) => (inTrash ? i.resolution === 'discard' : i.resolution !== 'replaced'));
  const lineage = items.find((i) => i.reason === 'lineage');
  // a correction is in the item's change, never in the op's own payload
  const change = lineage?.change ?? op?.change;
  const placing: HeldPlacing | null = lineage ? {
    item: lineage.item_id, others: items.filter((i) => i !== lineage).map((i) => i.item_id), front: lineage.front_id ?? null,
    at: lineage.at ?? op?.at ?? 0, change: lineage.change ?? ({} as HeldChange), ask: asked(change, lineage.heirs ?? {}),
  } : null;
  const remap = op?.kind === 'remap.create';
  const clashes = items.filter((i) => i.reason === 'late').flatMap((i) => i.detail ?? []).map((d) => view.ops[d]).filter((o): o is HeldOp => !!o);
  const switches = clashes.filter((o) => o.kind.startsWith('front.') && !o.retracted && stateOf(view, o.id) !== 'trash');
  const plan = remap ? planLines(payload, words) : [];
  const front = op?.kind.startsWith('front.') && op.entity_id ? words.front(op.entity_id) : null;
  const refused = op?.erase?.refused;
  return {
    id, device: op?.device_id ?? null, at: op?.at ?? 0, title: heading(op, change, words, view, remaps),
    changes: remap ? ((payload.entries as Entry[] | undefined) ?? []).map((e) => changeLine(e, words.name)) : [],
    plan: planLine(payload, plan), planAll: plan.length > PLAN_SHORT ? plan : [],
    meta: [deviceName(words.devices, op?.device_id, words.me), front, op && words.time(op.at)].filter(Boolean).join(' · '),
    reasons: reasonsOf(items, payload, clashes.filter((o) => o.kind === 'remap.create'), switches, placing, words),
    items: items.map((i) => i.item_id), placing,
    upTo: inTrash ? [] : switches.map((o) => ({ id: o.id, front: o.kind === 'front.change' ? o.entity_id : null })),
    erase: all.length && all.every((i) => erasable.has(i.item_id)) ? all.map((i) => i.item_id) : [],
    aside: !inTrash && remap && items.some((i) => i.reason === 'late') ? asideAsk(payload, !!op?.unpacked?.length) : null,
    disabled: view.quarantined, eraseOff: view.quarantined || view.paused,
    // with the server until it is gone, or refused
    deleting: !!op?.erase && !refused, problem: refused ? eraseRefused(refused) : null, trash: inTrash, whyNot: null,
  };
}

/** What the card says of the change itself, to compare. Whether it can be deleted goes by the connection, and says
 *  nothing about it. */
export const changeOf = (c: HeldCard): string => JSON.stringify({ ...c, erase: [], eraseOff: false, deleting: false, problem: null, whyNot: null });

export const actions = (c: HeldCard): string[] => (c.trash ? [RESTORE] : [c.placing ? PLACE : APPLY, SET_ASIDE]);
export const more = (c: HeldCard): string[] => [...(c.upTo.length ? [UP_TO] : []), ...(c.erase.length ? [ERASE] : [])];
/** Whether "More" has anything to show. */
export const hasMore = (c: HeldCard): boolean => more(c).length > 0 || c.planAll.length > 0 || c.whyNot !== null;

function reasonsOf(items: HeldItem[], remap: Record<string, unknown>, remaps: HeldOp[], switches: HeldOp[], placing: HeldPlacing | null, words: HeldWords): string[] {
  const entries = (remap.entries as Entry[] | undefined) ?? [];
  // in the order the remap names them
  const order = [...new Set([...entries.flatMap((e) => e.from), ...entries.flatMap((e) => e.to)])];
  const over = (verb: string, item: HeldItem, others: HeldOp[]): string => {
    const whom = new Set(others.flatMap((o) => item.over?.[o.id] ?? []));
    return whom.size ? ` ${verb} ${names(order.filter((id) => whom.has(id)).map(words.name))}` : '';
  };
  const lines = items.flatMap((item): string[] => {
    const said = item.reason === 'late' ? [
      ...(remaps.length ? [`Sent offline at the same time as another remap${over('touching', item, remaps)}.`] : []),
      ...(switches.length ? [`Sent offline for ${words.date(Number(remap.effective_at))}, before ${switches.length} ${switches.length === 1 ? 'switch' : 'switches'}${over('naming', item, switches)}.`] : []),
    ] : item.reason === 'lineage' ? (placing?.ask ?? []).map((a) => recorded(a, words)) : item.reason === 'restored' ? [RESTORED] : [];
    return said.length ? said : [GENERAL];
  });
  return lines.length ? [...new Set(lines)] : [GENERAL];
}

export function recorded(a: HeldAsked, words: Pick<HeldWords, 'name'>): string {
  const who = words.name(a.member);
  if (a.ended) return `Recorded as ${who} after ${who}'s lineage ended.`;
  return a.ids.length > 1 ? `Recorded as ${who} after ${who} became ${names(a.ids.map(words.name))}.` : `Recorded as ${who}. Check who this was.`;
}

function heading(op: HeldOp | undefined, change: HeldChange | undefined, words: HeldWords, view: HeldView, remaps: Remaps): string {
  if (!op) return 'A change';
  const p = op.payload ?? {};
  if (op.kind === 'remap.create') return `Remap from ${words.time(Number(p.effective_at))}${p.until_at == null ? '' : ` until ${words.time(Number(p.until_at))}`}`;
  if (op.kind === 'remap.reverse') {
    const at = remaps.find((r) => r.id === op.entity_id)?.effective_at
      ?? Object.values(view.ops).find((o) => o.kind === 'remap.create' && o.entity_id === op.entity_id)?.payload.effective_at;
    return (p.reversed === true ? 'Reverse' : 'Apply') + (at == null ? ' a remap' : ` remap from ${words.date(Number(at))}`);
  }
  const who = (e: Record<string, unknown>) => words.subject(String(e.subject_type), String(e.subject_id));
  const placed = (e: { subject_type?: unknown; subject_id?: unknown; layer_id?: unknown }) => `${who(e)} (${words.layer(String(e.layer_id))})`;
  switch (change?.action) {
    case 'switch': return `Switch to ${names(named(change).map(placed)) || 'no one'}`;
    case 'add': return `Add ${named(change).map(placed).join('')}`;
    case 'remove': return `Remove ${who(change)}`;
    case 'update': return change.layer_id == null ? `Change ${who(change)}` : `Move ${who(change)} to ${words.layer(String(change.layer_id))}`;
    default: return 'A change to a front';
  }
}

// ── what a remap would do beside its changes ──

const PLAN_SHORT = 4;
type Plan = { edits?: { kind: string; entity_id?: string | null; payload?: Record<string, unknown> }[]; trash?: unknown[] };
const planOf = (payload: Record<string, unknown>): Plan => (payload.plan as Plan | undefined) ?? {};

function planLines(payload: Record<string, unknown>, words: HeldWords): string[] {
  const { edits = [], trash = [] } = planOf(payload);
  return [
    ...edits.map((e) => {
      const p = e.payload ?? {};
      if (e.kind === 'member.archive') return `archive ${words.name(String(e.entity_id))}`;
      if (e.kind === 'handle.move') return `move @${p.handle} to ${words.name(String(p.to))}`;
      if (e.kind === 'group.add_member') return `add ${words.name(String(p.member_id))} to ${words.subject('group', String(e.entity_id))}`;
      return 'another edit';
    }),
    ...(trash.length ? [`move ${trash.length} ${trash.length === 1 ? 'switch' : 'switches'} to Trash`] : []),
  ];
}

/** One line: what it is while that is short, else how many of each. */
function planLine(payload: Record<string, unknown>, all: string[]): string | null {
  if (!all.length) return null;
  if (all.length <= PLAN_SHORT) return `Also: ${all.join(', ')}.`;
  const { edits = [], trash = [] } = planOf(payload);
  const some = (n: number, one: string, many: string) => (n ? [`${n} ${n === 1 ? one : many}`] : []);
  const kind = (k: string) => edits.filter((e) => e.kind === k).length;
  return `Also: ${[...some(kind('member.archive'), 'archive', 'archives'), ...some(kind('handle.move'), 'handle move', 'handle moves'),
    ...some(kind('group.add_member'), 'group change', 'group changes'), ...some(trash.length, 'switch to Trash', 'switches to Trash')].join(', ')}.`;
}

function asideAsk(payload: Record<string, unknown>, handled: boolean): HeldQuestion | null {
  if (!planOf(payload).edits?.length) return null;
  if (handled) return { title: ASIDE_TITLE, lines: ['Edits already made stay as they are.'], choices: [] };
  const stay = (payload.companion_ids as string[] | undefined)?.length ? ' New members it created stay.' : '';
  return {
    title: ASIDE_TITLE, choices: ['Keep these edits aside', 'Make these edits anyway'],
    lines: [`Nothing in this remap's plan is made.${stay}`, 'Archives, handle moves and group changes only. Switches stay as they are.'],
  };
}

export function upToAsk(c: HeldCard): HeldQuestion {
  const one = c.upTo.length === 1;
  return {
    title: `Apply remap and move ${one ? '1 switch' : `${c.upTo.length} switches`} to Trash?`,
    lines: [`You can bring ${one ? 'it' : 'them'} back in Front history, under Saved entries.`], choices: [],
  };
}

// ── what a press writes ──

type Next = () => string;
const answer = (account: string, item: string, resolution: string, next: Next, release = false): HeldWrite => ({
  id: next(), kind: 'front.review_resolve', scope: `account:${account}`, entity_id: null,
  payload: { review_id: item, resolution, ...(release ? { companion_action: 'release' } : {}) },
});

/** Those that can be applied as they are; the ones to place stay. */
export const applyOps = (account: string, cards: HeldCard[], next: Next): HeldWrite[] =>
  cards.filter((c) => !c.placing).flatMap((c) => c.items.map((i) => answer(account, i, 'apply', next)));

/** `release`: "Make these edits anyway". Only the remap's own item can carry it. */
export const asideOps = (account: string, cards: HeldCard[], next: Next, release = false): HeldWrite[] =>
  cards.flatMap((c) => c.items.map((i) => answer(account, i, 'discard', next, release && !i.includes('#'))));

/** Back to waiting: every item that was set aside. */
export const restoreOps = (account: string, c: HeldCard, next: Next): HeldWrite[] => c.items.map((i) => answer(account, i, 'hold', next));

export const upToOps = (account: string, c: HeldCard, next: Next): HeldWrite[] => [
  ...applyOps(account, [c], next),
  ...c.upTo.map(({ id, front }): HeldWrite => {
    const op = next();
    return front === null
      ? { id: op, kind: 'front.retract', scope: `account:${account}`, entity_id: op, payload: { target_op_id: id } }
      : { id: op, kind: 'front.change', scope: `account:${account}`, entity_id: front, payload: { action: 'retract', target_op_id: id } };
  }),
];

/** All of them or none: they go as one unit (D-547). */
export const eraseOps = (account: string, c: HeldCard, next: Next): HeldWrite[] => c.erase.map((i) => answer(account, i, 'erase', next));

// ── what is said after it ──

/** Of a press that is saved here; nothing claims that it is done before the server has it. */
export const said = (live: boolean, paused: boolean): string => (!live ? SAVED : paused ? PAUSED : SAVING);

/** Once the server has the answer: what became of the `changes` it was about, since another device's answer can have come
 *  first or later. Null: something else became of them, which the lists show. */
export function became(press: string, view: HeldView, changes: string[]): string | null {
  const [fits, words] = press === SET_ASIDE || press === DISCARD_ALL ? ['trash', ASIDE_NOW]
    : press === RESTORE ? ['waiting', WAITS_NOW] : press === PLACE ? ['replaced', 'Applied.'] : ['applied', 'Applied.'];
  const states = changes.map((id) => stateOf(view, id));
  if (states.length && states.every((s) => s === fits)) return words;
  return deleted(view, states) ? ERASED_ELSEWHERE : null;
}

/** What became of one that was being deleted here: it is gone, or something else came first. Undefined while it is still
 *  listed, and while core can't tell. */
export function goneSince(view: HeldView, id: string): 'deleted' | 'counts' | undefined {
  if (!whole(view)) return undefined;
  const s = stateOf(view, id);
  return deleted(view, [s]) ? 'deleted' : s === 'applied' || s === 'replaced' ? 'counts' : undefined;
}

/** What became of one that left the list while its "More" was open: answered on another device, or in another tab. */
export function elsewhere(view: HeldView, id: string): string {
  switch (stateOf(view, id)) {
    case 'applied': case 'replaced': return NOT_ERASED;
    case 'trash': return ASIDE_NOW;
    case 'waiting': return WAITS_NOW;
    default: return deleted(view, [stateOf(view, id)]) ? ERASED_ELSEWHERE : CHANGED;
  }
}

/** What the card says when the server refused to delete it. */
function eraseRefused(why: { code: string; message: string }): string {
  if (why.code === 'already_applied') return NOT_ERASED;
  const text = why.message.trim().replace(/\.+$/, '') || why.code.replaceAll('_', ' ');
  return `Not deleted · ${text.charAt(0).toLowerCase()}${text.slice(1)}`;
}

/** Why a change can't be deleted for good after all, asked at the press; null: it only changed. */
export const notErased = (view: HeldView | null, id: string, reach: HeldReach): string | null =>
  (['applied', 'replaced'].includes(stateOf(view, id) ?? '') ? NOT_ERASED : outOfReach(view, reach));

/** Where the focus goes once `gone` left: the next card, else the heading (null). */
export function focusAfter(before: string[], gone: string[], now: string[]): string | null {
  const at = before.reduce((last, id, i) => (gone.includes(id) ? i : last), -1);
  return before.slice(at + 1).find((id) => now.includes(id)) ?? null;
}

export function heldBadge(view: HeldView | null) {
  const count = waiting(view).length;
  return count ? { count, badge: badge(count)!, label: badgeLabel(count)! } : null;
}
export const heldFrontBanner = (view: HeldView | null) => frontBanner(waiting(view).length);
export function heldNotification(view: HeldView | null, devices: ReadonlyMap<string, string> | Record<string, string>, me?: string) {
  const title = notification(view, { devices: devices instanceof Map ? devices : new Map(Object.entries(devices)), me });
  return title ? { title, at: newest(view) } : null;
}
