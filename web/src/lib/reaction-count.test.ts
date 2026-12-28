// fixtures/reaction_counts.json (D-564, IDENTITY §4.9) through the real core and the web's own
// reading of it: core's tests and Android's ReactionCountsTest run the same cases.
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { canSpeakAllInChat } from './chat-visible';
import { core, loadCore } from './core';
import { project, WebReplica } from './core/pkg/chorus_wasm.js';
import { members, messages, reactions } from './data';
import { lineageOf } from './lineage';
import { mergedReactions, type PostDetail } from './post-threads';
import { posts } from './posts';
import { countedName, countOf, countReactions, EACH, tapChange } from './reaction-count';
import { sync, type Projection } from './sync/client';
import { accountOps, DAY, DEC1, ME, nameOf, NOW, who, type Op, type RemapShape } from './testing/lineage-fixture';
import Message from './ui/Message.svelte';
import PostCard from './ui/PostCard.svelte';

vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
afterEach(() => vi.restoreAllMocks());

interface Row { emoji: string; member_id: string | null; member_name: string | null }
interface Case {
  name: string; at: number; ops: unknown[]; server?: Record<string, Row[]>;
  expect: Record<string, Record<string, { members: (string | null)[]; label: string }[]>>;
  taps: { target: string; emoji: string; speaker: string; add: string[]; remove: string[] }[];
}
const fixture = JSON.parse(readFileSync(new URL('../../../fixtures/reaction_counts.json', import.meta.url), 'utf8')) as { account: string; names: Record<string, string>; cases: Case[] };

describe('the shared cases', () => {
  it('are there', () => expect(fixture.cases.length).toBeGreaterThanOrEqual(10));
  for (const c of fixture.cases) it(c.name, () => {
    const p = JSON.parse(project(JSON.stringify(c.ops))) as Projection;
    const l = lineageOf(p, fixture.account, c.at);
    const own = reactions(p);
    const count = countReactions(p, l);
    const shown: Case['expect'] = {};
    const chips = (id: string) => mergedReactions(c.server?.[id] ? { id, reactions: c.server[id] } as unknown as PostDetail : null, (x) => own.get(x));
    for (const id of own.keys()) {
      const { reactions: read, names } = chips(id);
      const name = (x: string) => fixture.names[x] ?? names.get(x) ?? 'Someone';
      shown[id] = Object.fromEntries([...read(id)].map(([emoji, ids]) => [emoji, count(id, emoji, ids).map((g) => (
        { members: g.ids.map((x) => (x.startsWith('someone:') ? null : x)), label: countedName(g, name) }))]));
    }
    expect(shown).toEqual(c.expect);
    for (const t of c.taps) {
      const counts = count(t.target, t.emoji, chips(t.target).reactions(t.target).get(t.emoji) ?? []);
      const change = tapChange(l, counts, t.speaker);
      expect(change, `${t.speaker} taps ${t.emoji}`).toEqual({ add: t.add, remove: t.remove });
      expect(!!countOf(l, counts, t.speaker)).toBe(t.remove.length > 0);
    }
  });
});

const { wren, ember, kai } = who;
const BOTH: RemapShape = { changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }, { from: ['kai'], to: ['ember'], mode: 'replaced' }] };
const [SPACE, CHAT] = ['0192f8c2-0000-7000-8000-00000000a001', '0192f8c2-0000-7000-8000-00000000c001'];
const mid = (n: number) => `0192f8c2-0000-7000-8000-${(0xe000 + n).toString(16).padStart(12, '0')}`;
const space = `space:${SPACE}`;
const react = (at: number, target: string, member: string, emoji = '💜', kind = 'reaction.add'): Op =>
  [at, kind, target, { target_type: kind.startsWith('post') ? 'post' : 'message', target_id: target, emoji, member_id: member }, kind.startsWith('post') ? undefined : space];
const chat = (n: number): Op[] => [
  [DEC1 - 20 * DAY, 'space.create', SPACE, { kind: 'internal', name: 'Home' }, space],
  [DEC1 - 20 * DAY, 'channel.create', CHAT, { space_id: SPACE, kind: 'channel', name: 'general' }, space],
  ...Array.from({ length: n }, (_, i): Op[] => [
    [DEC1 - DAY + i, 'message.send', mid(i), { channel_id: CHAT, authors: [wren], text: `m${i}`, entities: [] }, space],
    react(DEC1 - DAY + i, mid(i), wren), react(DEC1 - DAY + i, mid(i), kai)]).flat(),
];
const projected = (remaps: RemapShape[], more: Op[] = []) => {
  const r = new WebReplica('fixture', 1);
  r.absorb(accountOps(remaps, more), '[]');
  return JSON.parse(r.projection()) as Projection;
};

it('300 messages ask core once, and a redraw or another reaction of the same kind not again', () => {
  const p = projected([BOTH], chat(300));
  const l = lineageOf(p, ME, NOW)!;
  const ask = vi.spyOn(core, 'countGroups');
  const draw = (at: Projection) => { const count = countReactions(at, l); return [...reactions(at)].map(([id, by]) => count(id, '💜', by.get('💜')!).length); };
  expect(new Set(draw(p))).toEqual(new Set([1]));
  draw({ ...p });
  const key = Object.keys(p.sets.reaction)[0].replaceAll(mid(0), mid(900));
  const more = { ...p, sets: { ...p.sets, reaction: { ...p.sets.reaction, [key]: true } }, rows: { ...p.rows, reaction_at: { ...p.rows.reaction_at, [key]: { exists: true, fields: { at: DEC1 - DAY } } } } } as Projection;
  draw(more);
  expect(ask.mock.calls.length).toBeLessThanOrEqual(2); // two people, then one alone
  expect(ask.mock.calls[0][1]).toHaveLength(1);
});

it('an account without a remap never asks, and every chip is what was recorded', () => {
  const ask = vi.spyOn(core, 'countGroups');
  for (const remaps of [[], [{ ...BOTH, reversed: true }]]) {
    const p = projected(remaps, chat(3));
    expect(countReactions(p, lineageOf(p, ME, NOW))).toBe(EACH);
  }
  expect(EACH('m', '💜', [wren, kai])).toEqual([{ ids: [wren], heirs: [] }, { ids: [kai], heirs: [] }]);
  expect(ask).not.toHaveBeenCalled();
});

it('the archived members a tap takes back may be taken back', () => {
  const gone: Op[] = [[NOW - 2, 'member.archive', wren, {}], [NOW - 2, 'member.archive', kai, {}]];
  const p = projected([BOTH], [...chat(1), ...gone]);
  expect(canSpeakAllInChat(p, ME, CHAT, [wren, kai], { now: NOW })).toBe(true);
});

describe('on the screens', () => {
  beforeEach(() => {
    vi.useFakeTimers(); vi.setSystemTime(NOW);
    vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
    vi.spyOn(sync, 'accountId', 'get').mockReturnValue(ME);
  });
  afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
  const noop = () => {};
  const plain = (html: string) => html.replace(/<!--.*?-->/g, '');
  const POST = mid(0x500);
  const all = [...chat(1), [DEC1 - DAY, 'post.create', POST, { kind: 'post', authors: [wren], text: 'hello', entities: [], visibility: { mode: 'private' } }] as Op,
    react(DEC1 - DAY, POST, wren, '💜', 'post.react'), react(DEC1 - DAY, POST, kai, '💜', 'post.react')];
  const drawn = (remaps: RemapShape[]) => {
    const p = projected(remaps, all);
    const lineage = lineageOf(p, ME, NOW);
    const people = new Map(members(p).map((m) => [m.id, m]));
    const m = messages(p, CHAT)[0];
    const message = plain(render(Message, { props: { m, lineage, counted: countReactions(p, lineage), people, reacts: reactions(p).get(m.id), speaker: ember,
      cont: false, dark: false, lookup: () => undefined, mine: true, onreply: noop, onreplyin: noop, onquote: noop, onedit: noop, ondelete: noop, onrestore: noop,
      onpin: noop, onforward: noop, onselect: noop, selecting: false, selected: false, onthread: noop, onreact: noop, emojiById: new Map(), cwAutoExpand: false } as never }).body);
    const post = plain(render(PostCard, { props: { post: posts(p).find((x) => x.id === POST)!, people, dark: false, reactions: reactions(p).get(POST)!, speaker: ember,
      projection: p, onreply: noop, onreact: noop } as never }).body);
    return { message, post };
  };
  it('a message and a post count the two as one, and say from whom', () => {
    const { message, post } = drawn([BOTH]);
    const label = `Ember (from ${nameOf(wren)} and ${nameOf(kai)})`;
    expect(message).toMatch(new RegExp(`class="react[^"]*mine[^"]*"[^>]*title="${label.replace(/[()]/g, '\\$&')}"`));
    expect(message).toMatch(/💜\s*<span[^>]*>1<\/span>/);
    expect(post).toContain(`title="💜 ${label}"`);
    expect(post).toContain('Remove heart as Ember (1)');
  });
  it('without the remap both count', () => {
    const { message, post } = drawn([]);
    expect(message).toContain('title="Wren, Kai"');
    expect(message).toMatch(/💜\s*<span[^>]*>2<\/span>/);
    expect(post).toContain('Heart as Ember (2)');
  });
});
