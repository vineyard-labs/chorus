// The remap preview in words (IDENTITY §4.6, §4.11, §13.1; slice I3b): core's answer → the lines of
// the sheet's "Check it over" step. Nothing is judged here, only named. Android says the same.
import { changeLine, names } from './remap';
import type { Conflict, Preview, What } from './remap-input';

/** How the ids read on this device. */
export interface Words {
  member: (id: string) => string;
  /** A chat's title, or who is in it while it is hidden (D-155). */
  chat: (id: string) => string;
  list: (id: string) => string;
  group: (id: string) => string;
  /** A relationship: its type's name and the other end, as names. */
  relation: (id: string) => { type: string; ends: string[]; dual?: boolean } | null;
  /** Whose subsystem a `contains` row is. */
  holder: (id: string) => string | null;
  sticky: (key: string) => string;
  /** "1 Dec 2026". */
  date: (at: number) => string;
  remap: (id: string) => { from: number; until: number | null } | null;
}

export interface ChatLine { id: string; title: string; kind: string }
export interface Choice { member: string; lines: string[]; keep: string }

const s = (n: number, one: string, many: string) => (n === 1 ? one : many);
const q = (title: string) => `“${title}”`;
const isChat = (w: What) => w === 'chat' || w === 'private_chat';
const chatKind = (w: What) => (w === 'private_chat' ? 'Private chat' : "Members' chat");

/** Why the preview can't be recorded, as sentences; empty when it settled. */
export function refusal(p: Pick<Preview, 'settled' | 'rounds'>, w: Pick<Words, 'member'>): string[] {
  if (p.settled) return [];
  return p.rounds.flatMap((r) => {
    const what = r.stage === 2 ? 'Fronts' : 'Subsystems and relationships';
    return [
      r.settled ? `${what}: settled.` : `${what}: still changing after ${r.rounds} ${s(r.rounds, 'round', 'rounds')}.`,
      ...r.closed.map((c) => `These go round in a circle: ${names(c.map(w.member))}.`),
    ];
  });
}

/** Private chats first, then members' chats, in core's order within each. */
const chatsFirst = <T extends { what: What }>(list: T[]): T[] =>
  [...list.filter((g) => g.what === 'private_chat'), ...list.filter((g) => g.what === 'chat')];

/** What each heir will see that they don't now. */
export function joins(p: Pick<Preview, 'gains' | 'losses'>, w: Words): { member: string; chats: ChatLine[] }[] {
  const out = new Map<string, ChatLine[]>();
  // whoever it comes through may keep it (partly replaced): then it isn't past
  const whose = (g: Preview['gains'][number]) =>
    `${p.losses.some((l) => l.member === g.via && l.id === g.id) ? 'was ' : ''}${w.member(g.via)}'s`;
  for (const g of chatsFirst(p.gains)) {
    const list = out.get(g.heir) ?? [];
    if (!list.some((c) => c.id === g.id)) // one line per chat, whoever it comes through
      list.push({ id: g.id, title: w.chat(g.id), kind: g.via === g.heir ? chatKind(g.what) : `${chatKind(g.what)} · ${whose(g)}` });
    out.set(g.heir, list);
  }
  return [...out].map(([member, chats]) => ({ member, chats }));
}

const dormant = (p: Preview) => new Set(p.members.filter((m) => m.mode === 'dormant').flatMap((m) => m.from));

/** Chats nobody they list is left in: closed for us, or kept open by the maintainer (§4.5). Who that is stands
 *  under "Chats they join". */
export function nobodyLeft(p: Preview, w: Words): string[] {
  return chatsFirst(p.dangling.filter((d) => d.fate !== 'inactive' && isChat(d.what)))
    .map((d) => `${q(w.chat(d.id))}: ${names(d.members.map(w.member))} ${s(d.members.length, 'is', 'are')} no longer present. `
      + (d.fate === 'maintainer' ? 'The temporary maintainer keeps this chat open.' : 'Nobody here will see this chat.'));
}

/** Chats each member stops seeing, without those said elsewhere: a dormant member's stand beside
 *  their archive tick, and a chat nobody is left in has its own line. */
export function leaves(p: Preview, w: Words): { member: string; chats: string[] }[] {
  const resting = dormant(p);
  const gone = new Set(p.dangling.filter((d) => isChat(d.what)).map((d) => d.id));
  const out = new Map<string, string[]>();
  for (const l of chatsFirst(p.losses)) {
    if (resting.has(l.member) || gone.has(l.id)) continue;
    out.set(l.member, [...(out.get(l.member) ?? []), q(w.chat(l.id))]);
  }
  return [...out].map(([member, chats]) => ({ member, chats }));
}

export interface ArchiveLine { member: string; ticked: boolean; friends: string | null; chats: string | null }
export function archives(p: Preview, w: Words): ArchiveLine[] {
  const resting = dormant(p);
  return p.members.flatMap((m) => m.archive).map((a) => {
    const name = w.member(a.member);
    const out = resting.has(a.member) ? chatsFirst(p.losses.filter((l) => l.member === a.member)).map((l) => q(w.chat(l.id))) : [];
    return {
      member: a.member, ticked: a.ticked,
      friends: a.beyond_us ? `Friends who can see ${name} will see ${name} archived as soon as you confirm.` : null,
      chats: a.ticked && out.length ? `Archiving takes ${name} out of: ${out.join(', ')}.` : null,
    };
  });
}

export function swapLine(p: Pick<Preview, 'swapped'>, w: Words): string | null {
  if (!p.swapped.length) return null;
  const who = names(p.swapped.map(w.member));
  return p.swapped.length === 2 ? `${who} swap places, so each goes on as the other.` : `${who} trade places, so each goes on as another.`;
}

/** "3 switches after 1 Dec 2026 name Wren.", one choice per member. */
export function pastChoices(p: Pick<Preview, 'past_switches'>, from: number, w: Words): Choice[] {
  const by = new Map<string, Preview['past_switches']>();
  for (const r of p.past_switches) by.set(r.member, [...(by.get(r.member) ?? []), r]);
  return [...by].map(([member, rows]) => {
    const reads = (heirs: string[]) => names(heirs.map(w.member));
    return {
      member,
      lines: rows.map((r) => `${r.count} ${s(r.count, 'switch', 'switches')} after ${w.date(from)} ${s(r.count, 'names', 'name')} ${w.member(member)}.`
        + (rows.length > 1 ? (r.heirs.length ? ` They read as ${reads(r.heirs)}.` : ' They stay as recorded.') : '')),
      keep: rows.length > 1 ? 'Read them as shown above' : rows[0].heirs.length ? `Read them as ${reads(rows[0].heirs)}` : 'Keep them as recorded',
    };
  });
}

export function countLine(c: Preview['converging'][number], w: Words): string {
  const heir = w.member(c.heir);
  return `${names(c.from.map(w.member))} ${c.from.length === 2 ? 'both' : 'all'} read as ${heir} now.`;
}

/** D-270, for "Ends on": one line per member whose reading changes when it ends. */
export function endLines(p: Pick<Preview, 'bounded'>, from: number, w: Words): string[] {
  const b = p.bounded;
  if (!b) return [];
  const reads = (ids: string[]) => (ids.length ? names(ids.map(w.member)) : 'nobody');
  return b.expires.filter((x) => x.during.join() !== x.after.join()).map((x) => {
    const kept = b.kept.find((k) => k.member === x.member)?.heirs ?? x.during;
    const until = w.date(b.until_at);
    return `After ${until}, history written between ${w.date(from)} and ${until} still reads as ${reads(kept)}; access goes back to ${reads(x.after)}.`;
  });
}

export function frontLine(p: Pick<Preview, 'fronting'>, w: Words): string | null {
  return p.fronting.length
    ? `${names(p.fronting.map(w.member))} ${s(p.fronting.length, 'is', 'are')} fronting now. Friends see no change in the front.` : null;
}

/** Other remaps of the same members, and shared subsystems: information, never an error. */
export function notes(conflicts: Conflict[], from: number, until: number | null, w: Words): string[] {
  return conflicts.flatMap((c) => {
    if (c.kind === 'also_inside') return [`${w.member(c.member)} is also inside ${w.member(c.container)}.`];
    if (c.kind !== 'overlap') return [];
    const r = w.remap(c.remap);
    if (!r) return [];
    const who = names(c.members.map(w.member));
    const span = `from ${w.date(r.from)}${r.until === null ? '' : ` until ${w.date(r.until)}`}`;
    const apart = (r.until !== null && r.until <= from) || (until !== null && until <= r.from);
    if (!apart) return [`Another remap also changes ${who}, ${span}. Both apply, in date order.`];
    const was = r.from < from ? s(c.members.length, 'was', 'were') : s(c.members.length, 'is', 'are');
    return [`${who} ${was} also in a remap ${span}. The dates don't overlap.`];
  });
}

/** Members a full remap still has to name, when someone arrived since the second step. */
export const missing = (conflicts: Conflict[]): string[] => conflicts.flatMap((c) => (c.kind === 'missing' ? c.members : []));

/** Groups an heir counts as in now, to be offered as a real membership (§4.4). */
export const groupOffers = (p: Pick<Preview, 'gains'>): { group: string; member: string }[] =>
  p.gains.filter((g) => g.what === 'group').map((g) => ({ group: g.id, member: g.heir }));

/** Everything smaller: subsystems, relationships, lists, groups, speakers, rules, handles. */
export function rest(p: Preview, w: Words, passed: { handle: string; from: string; to: string }[]): string[] {
  const out: string[] = [];
  const has = (id: string) => w.holder(id);
  for (const g of p.gains) {
    const heir = w.member(g.heir);
    if (g.what === 'contains') {
      const holder = has(g.id);
      out.push(!holder || holder === g.via ? `${heir} holds ${holder ? `${w.member(holder)}'s` : 'a'} subsystem.` : `${heir} counts as inside ${w.member(holder)}.`);
    } else if (g.what === 'relation') {
      const r = w.relation(g.id);
      const other = r?.ends.filter((id) => id !== g.via).map(w.member) ?? [];
      if (r?.dual) out.push(`${heir} becomes a dual of ${names(other)}${g.via === g.heir ? '' : `, through ${w.member(g.via)}`}.`);
      else if (r) out.push(`${heir} has ${w.member(g.via)}'s relationship ${q(r.type)}${other.length ? ` with ${names(other)}` : ''}.`);
    } else if (g.what === 'list') out.push(`${heir} is in the list ${q(w.list(g.id))}.`);
    else if (g.what === 'group') out.push(`${heir} counts as in ${q(w.group(g.id))}.`);
    else if (g.what === 'sticky') out.push(`${heir} speaks by default in ${q(w.sticky(g.id))}.`);
    else if (g.what === 'notify_rule') out.push(`${heir} follows ${w.member(g.id)}'s notification rules.`);
  }
  for (const l of p.losses) {
    const who = w.member(l.member);
    if (l.what === 'contains') {
      const holder = has(l.id);
      out.push(!holder || holder === l.member ? `${who} no longer holds the subsystem.` : `${who} no longer counts as inside ${w.member(holder)}.`);
    } else if (l.what === 'relation') {
      const r = w.relation(l.id);
      const other = r?.ends.filter((id) => id !== l.member).map(w.member) ?? [];
      if (r?.dual) out.push(`${who} is no longer a dual of ${names(other)}.`);
      else if (r) out.push(`${who} no longer has the relationship ${q(r.type)}${other.length ? ` with ${names(other)}` : ''}.`);
    } else if (l.what === 'list') out.push(`${who} leaves the list ${q(w.list(l.id))}.`);
    else if (l.what === 'group') out.push(`${who} no longer counts as in ${q(w.group(l.id))}.`);
    else if (l.what === 'sticky') out.push(`${who} no longer speaks by default in ${q(w.sticky(l.id))}.`);
  }
  const rests = (id: string, why: string) => {
    const r = w.relation(id);
    out.push(r?.dual ? `The dual of ${names(r.ends.map(w.member))} rests: ${why}.` : r ? `The relationship ${q(r.type)} between ${names(r.ends.map(w.member))} rests: ${why}.` : `A subsystem link rests: ${why}.`);
  };
  for (const d of p.dangling) if (d.fate === 'inactive' && !isChat(d.what)) rests(d.id, 'one side has nobody left');
  for (const c of p.conflicts) {
    if (c.kind === 'degenerate') rests(c.relation, 'both sides are the same member now');
    if (c.kind === 'set_aside') rests(c.relation, 'another one takes its place');
  }
  for (const h of passed) out.push(`@${h.handle} passes from ${w.member(h.from)} to ${w.member(h.to)}.`);
  return [...new Set(out)];
}

export const changeLines = (p: Preview, w: Words): string[] => p.members.map((m) => changeLine(m as never, w.member));
