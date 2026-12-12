// What a remap changes on the screens (IDENTITY §4.1, §4.2; slice I3d), against the real core.
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
import { members, type MessageRow } from '../data';
import { dateText, lineageOf } from '../lineage';
import { posts } from '../posts';
import { lineageLine } from '../lineage-words';
import { sync, type Projection } from '../sync/client';
import { accountOps, DAY, DEC1, ME, nameOf, NOW, remapId, who, type Op, type RemapShape } from '../testing/lineage-fixture';
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import History from './History.svelte';
import Insights from './Insights.svelte';
import Members from './Members.svelte';
import Message from './Message.svelte';
import PostCard from './PostCard.svelte';
import Profile from './Profile.svelte';
import ProfileLineage from './ProfileLineage.svelte';
import RemapList from './RemapList.svelte';
import RichText from './RichText.svelte';

// the router reads the page address when it loads
vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
const HOUR = 3_600_000;
const { wren, ember, ash, kit, moss, kai } = who;
const [SPACE, CHAT] = ['0192f8c2-0000-7000-8000-00000000a001', '0192f8c2-0000-7000-8000-00000000c001'];
const BECAME: RemapShape = { changes: [{ from: ['wren'], to: ['ember'], mode: 'recreated' }] };
// the device's own date words; noon UTC is the same day in the zone pinned below
const [D1, D2] = [dateText(DEC1), dateText(DEC1 + DAY)];
const END = DEC1 + 90 * DAY;
/** This device's replica of the fixture's account, and what it projects. */
const replicaOf = (remaps: RemapShape[], more: Op[] = []) => { const r = new WebReplica('fixture', 1); r.absorb(accountOps(remaps, more), '[]'); return r; };
const projected = (remaps: RemapShape[], more: Op[] = []) => JSON.parse(replicaOf(remaps, more).projection()) as Projection;
const LATE = ' before the remap reached this device';

beforeAll(async () => loadCore(readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
beforeEach(() => {
  vi.stubEnv('TZ', 'UTC'); vi.useFakeTimers(); vi.setSystemTime(NOW);
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  Object.assign(sync, { opening: false, device: { account_id: ME } });
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllEnvs(); vi.unstubAllGlobals(); Object.assign(sync, { replica: null, cached: null, device: null }); });

const html = (c: unknown, props: Record<string, unknown>) => render(c as never, { props } as never).body;
/** The words a person reads, without the markup. */
const words = (body: string) => body.replace(/<!--.*?-->/gs, '').replace(/<[^>]+>/g, '\u0001').replace(/\s*\u0001[\s\u0001]*/g, ' ').replace(/\s+([,.)])/g, '$1').replace(/\s+/g, ' ').trim();
const noop = () => {};
const message = (p: Projection, over: Partial<MessageRow>) => html(Message, {
  m: { id: 'm1', account_id: ME, channel_id: 'c1', authors: [wren], text: 'hello', entities: [], occurred_at: DEC1 - DAY, segments: [], attachments: [], reactions: {}, forward_snapshot: [], ...over },
  lineage: lineageOf(p), cont: false, people: new Map(members(p).map((m) => [m.id, m])), dark: true, lookup: () => undefined, mine: false, onreply: noop, onreplyin: noop, onquote: noop,
  onedit: noop, ondelete: noop, onrestore: noop, onpin: noop, onforward: noop, onselect: noop, selecting: false, selected: false, onthread: noop,
  reacts: undefined, speaker: null, onreact: noop, emojiById: new Map(), cwAutoExpand: false, readOnly: true,
});

it('a message: the heir, and who it was recorded as, linking to them', () => {
  const p = projected([BECAME]);
  const before = message(p, {});
  expect(words(before)).toContain('recorded as Wren');
  expect(words(before)).not.toContain(LATE);
  expect(before).toContain(`href="#/profile/${wren}"`);
  expect(before).toMatch(/Ember/);
  expect(words(message(p, { occurred_at: DEC1 + HOUR }))).toContain(`recorded as Wren${LATE}`);
  expect(words(message(p, { authors: [moss] }))).not.toContain('recorded');
});

it('a message by another account never reads our remaps, nor does one in an account without any', () => {
  const p = projected([BECAME]);
  for (const body of [message(p, { account_id: 'someone-else' }), message(projected([]), {})]) {
    expect(words(body)).toContain('Wren');
    expect(words(body)).not.toMatch(/Ember|recorded/);
  }
});

it('a mention keeps its words and says who it reads as', () => {
  const props = { text: 'hi @Wren', entities: [{ type: 'mention', start: 3, end: 8, offset: 3, length: 5, target_type: 'member', target_id: wren }] };
  expect(html(RichText, { ...props, reads: (id: string) => (id === wren ? 'Reads as Ember' : undefined) })).toContain('title="Reads as Ember"');
  expect(html(RichText, props)).not.toContain('Reads as');
});

it('a profile counts messages for whoever they read as, as its front hours do', () => {
  const say = (n: number, at: number, author: string): Op =>
    [at, 'message.send', `0192f8c2-0000-7000-8000-00000000e00${n}`, { channel_id: CHAT, authors: [author], text: `hi ${n}`, entities: [] }, `space:${SPACE}`];
  const ops: Op[] = [[DEC1 - 5 * DAY, 'channel.create', CHAT, { space_id: SPACE, kind: 'text', name: 'notes' }, `space:${SPACE}`], say(1, DEC1 - DAY, wren), say(2, DEC1 - DAY + 1, ember), say(3, DEC1 - DAY + 2, moss)];
  const count = (p: Projection, id: string) => words(html(Profile, { projection: p, id, dark: false })).match(/\d+ messages?/)?.[0];
  const [before, after] = [projected([], ops), projected([BECAME], ops)];
  expect([count(before, wren), count(before, ember)]).toEqual(['1 messages', '1 messages']);
  expect([count(after, wren), count(after, ember), count(after, moss)]).toEqual(['0 messages', '2 messages', '1 messages']);
});

const postOp = (n: number, at: number, author: string): [number, string, string, object] =>
  [at, 'post.create', `0192f8c2-0000-7000-8000-00000000f${n.toString().padStart(3, '0')}`, { authors: [author], text: `post ${n}`, audience: { kind: 'private' } }];
it('a post: the heir and the note; no note without a remap', () => {
  const card = (p: Projection) => html(PostCard, { projection: p, post: posts(p)[0], people: new Map(members(p).map((m) => [m.id, m])), reactions: new Map(), dark: false });
  const ops = [postOp(1, DEC1 - DAY, wren)];
  expect(words(card(projected([BECAME], ops)))).toMatch(/Ember.*recorded as Wren/);
  expect(words(card(projected([], ops)))).not.toMatch(/Ember|recorded/);
});

/** Wren fronts from five hours ago, then Moss; Wren became Ember three hours ago. */
function fronting(remaps: RemapShape[]) {
  const presence = (subject_id: string) => ({ subject_type: 'member', subject_id, layer_id: 'front', is_primary: true });
  const replica = replicaOf(remaps, [
    [NOW - 5 * HOUR, 'front.change', ME, { action: 'switch', entries: [presence(wren)] }],
    [NOW - 2 * HOUR, 'front.change', ME, { action: 'switch', entries: [presence(moss)] }],
    [NOW - HOUR, 'front.change', ME, { action: 'switch', entries: [presence(wren)] }]]);
  const projection = JSON.parse(replica.projection()) as Projection;
  Object.assign(sync, { replica, cached: projection });
  return projection;
}

it('history rows read at their own time, and the long note is only on an entry', () => {
  const rows = words(html(History, { projection: fronting([{ ...BECAME, at: NOW - 3 * HOUR }]), dark: false }));
  expect(rows).toContain('Ember started fronting recorded as Wren');
  expect(rows).toContain('Moss took over from Ember');
  expect(rows).toContain(`Ember took over from Moss recorded as Wren${LATE}`);
  expect(rows).not.toContain('Wren started');
  const plain = words(html(History, { projection: fronting([]), dark: false }));
  expect(plain).toContain('Wren started fronting');
  expect(plain).not.toContain('recorded as');
});

it('insights count time for whoever it reads as: past: keep splits it at the remap', () => {
  const time = (past: string) => {
    const body = html(Insights, { projection: fronting([{ at: NOW - 3 * HOUR, changes: [{ from: ['wren'], to: ['ember'], mode: 'recreated', past }] }]) });
    return [...body.matchAll(/class="seg-bit[^>]*title="([^"]*)"/g)].map((m) => m[1]).sort();
  };
  expect(time('heirs')).toEqual(['Ember · 4.0 h', 'Moss · 1.0 h']);
  expect(time('keep')).toEqual(['Ember · 2.0 h', 'Moss · 1.0 h', 'Wren · 2.0 h']);
});

it('member list and profile: what a remap rests, apart from the status line', () => {
  const p = projected([{ changes: [{ from: ['wren'], mode: 'dormant' }, { from: ['moss'], mode: 'unknown' }, { from: ['kai'], mode: 'ended' }, { from: ['ash'], to: ['kit'], mode: 'recreated' }] }]);
  p.rows.pref = { [`${ME}||member_status:${wren}`]: { exists: true, fields: { value: { tags: [], note: 'Resting', at: NOW - HOUR, clear_on_leave: false } } } };
  const lines = (body: string) => [...body.matchAll(/<span class="status-line[^"]*" title="([^"]*)"/g)].map((m) => m[1]);
  expect(lines(html(Members, { projection: p, dark: false })).sort()).toEqual(['Resting', `dormant since ${D1}`, `lineage ended ${D1}`, `unknown since ${D1}`]);
  expect(lines(html(Profile, { projection: p, id: wren, dark: false }))).toEqual(['Resting', `dormant since ${D1}`]);
  expect(lines(html(Profile, { projection: p, id: kit, dark: false }))).toEqual([]);
});

it('the profile’s Lineage: one line per remap that touches them, each opening it', () => {
  const remaps: RemapShape[] = [BECAME, { at: DEC1 + DAY, changes: [{ from: ['ember', 'ash'], to: ['kit'], mode: 'recreated' }] }, { at: DEC1 + 2 * DAY, changes: [{ from: ['moss'], mode: 'dormant' }] }];
  const replica = replicaOf(remaps);
  const p = JSON.parse(replica.projection()) as Projection;
  Object.assign(sync, { replica, cached: p });
  const block = (id: string) => html(ProfileLineage, { lineage: lineageOf(p), id, nameOf });
  const body = block(ember);
  expect(words(body)).toBe(`More Lineage Was Wren until ${D1} Ember and Ash became Kit on ${D2}`);
  expect([...body.matchAll(/href="([^"]*)"/g)].map((m) => m[1])).toEqual([0, 1].map((n) => `#/members/remap/${remapId(n)}`));
  expect(words(block(kai))).toBe('');
  const list = html(RemapList, { projection: p, at: remapId(1) });
  expect([...list.matchAll(/<article[^>]*aria-label="([^"]*)"[^>]* class="[^"]*\bat\b/g)].map((m) => m[1])).toEqual([`Remap, ${D2}`]);
});

it('says each change in words', () => {
  const said = (me: string, mode: string, from: string[], to: string[], until_at: number | null = null) =>
    lineageLine({ remap: 'r', entry: 'e', mode, from, to, effective_at: DEC1, until_at } as never, me, nameOf);
  expect(said(wren, 'recreated', [wren], [ember])).toBe(`Became Ember on ${D1}`);
  expect(said(wren, 'replaced', [wren], [ember, ash])).toBe(`Became Ember and Ash on ${D1}`);
  expect(said(ash, 'replaced', [wren], [ember, ash])).toBe(`Wren became Ember and Ash on ${D1}`);
  expect(said(ember, 'recreated', [wren], [ember])).toBe(`Was Wren until ${D1}`);
  expect(said(wren, 'recreated', [wren], [ember], END)).toBe(`Became Ember on ${D1}, until ${dateText(END)}`);
  expect(said(ember, 'recreated', [wren], [ember], END)).toBe(`Wren became Ember on ${D1}, until ${dateText(END)}`);
  expect(said(wren, 'shared', [wren], [ember])).toBe(`Shares a lineage with Ember since ${D1}`);
  expect(said(ember, 'shared', [wren], [ember])).toBe(`Shares a lineage with Wren since ${D1}`);
  expect(said(wren, 'dormant', [wren], [])).toBe(`Dormant since ${D1}`);
  expect(said(wren, 'unknown', [wren], [])).toBe(`Unknown since ${D1}`);
  expect(said(wren, 'ended', [wren], [])).toBe(`Lineage ended ${D1}`);
  expect(said(wren, 'a-later-mode', [wren], [ember])).toBeNull();
});
