// fixtures/reaction_counts.json (D-564, IDENTITY §4.9) through the real core and the web's own
// reading of it: core's tests and Android's ReactionCountsTest run the same cases.
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { queueReactionNow } from './chat-visible';
import { core, loadCore } from './core';
import { project, WebReplica } from './core/pkg/chorus_wasm.js';
import { members, messages } from './data';
import { lineageOf } from './lineage';
import { actors, memberChange, postSpeaker, ticked, touch, type Touched } from './many-members';
import { servedReactions, type PostDetail } from './post-threads';
import { posts } from './posts';
import { countedName, countOf, countsOf, reactionChips, recordedIn, tapChange, type Served } from './reaction-count';
import { reactToPost, REACTION_REFUSED, type ReactionStore } from './reaction-write';
import { sync, type Projection } from './sync/client';
import { accountOps, DAY, DEC1, ME, nameOf, NOW, who, type Op, type RemapShape } from './testing/lineage-fixture';
import Message from './ui/Message.svelte';
import PostCard from './ui/PostCard.svelte';
import RemotePostActions from './ui/RemotePostActions.svelte';

vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
afterEach(() => vi.restoreAllMocks());

interface Case {
  name: string; at: number; ops: unknown[]; server?: Record<string, Served>;
  expect: Record<string, Record<string, { members: (string | null)[]; label: string }[]>>;
  taps: { target: string; emoji: string; speaker: string; add: string[]; remove: string[] }[];
  order?: Record<string, string[]>;
}
interface Write { name: string; at: number; ops: unknown[]; channel: string | null; target: string; emoji: string; add: string[]; remove: string[]; allowed: boolean }
const fixture = JSON.parse(readFileSync(new URL('../../../fixtures/reaction_counts.json', import.meta.url), 'utf8')) as
  { account: string; names: Record<string, string>; friends: Record<string, string>; before: unknown[]; cases: Case[];
    people: { name: string; at: number; ops: unknown[]; writers: string[]; speaker: string | null }[]; writes: Write[];
    sheets: { name: string; order: string[]; steps: { had?: string[]; tap?: string; only?: string[] }[]; add: string[]; remove: string[] }[];
    threads: { name: string; detail: PostDetail | null; activity: Record<string, Served> | null; expect: Record<string, string[] | null> }[] };
const made = (ops: unknown[]) => JSON.parse(project(JSON.stringify([...fixture.before, ...ops]))) as Projection;

describe('the shared cases', () => {
  it('are there', () => expect(fixture.cases.length).toBeGreaterThanOrEqual(20));
  // as opened, and as if every reaction had arrived one by one the other way round
  for (const c of fixture.cases) for (const late of [false, true]) it(`${c.name}${late ? ', arriving backwards' : ''}`, () => {
    const p = made(c.ops);
    if (late) p.sets.reaction = Object.fromEntries(Object.entries(p.sets.reaction ?? {}).reverse());
    const chips = reactionChips(p, lineageOf(p, fixture.account, c.at), fixture.account);
    const of = (target: string) => chips(target, c.server?.[target]);
    const name = (id: string) => fixture.names[id] ?? fixture.friends[id] ?? 'Someone';
    expect(Object.fromEntries(Object.keys(c.expect).map((target) => [target, Object.fromEntries(of(target).map(({ emoji, counts }) => [emoji,
      counts.map((g) => ({ members: g.ids.map((id) => (id.startsWith('someone:') ? null : id)), label: countedName(g, name) }))]))]))).toEqual(c.expect);
    for (const [target, emojis] of Object.entries(c.order ?? {})) expect(of(target).map((x) => x.emoji)).toEqual(emojis);
    for (const t of c.taps) {
      const counts = countsOf(of(t.target), t.emoji);
      expect(tapChange(counts, t.speaker), `${name(t.speaker)} taps ${t.emoji}`).toEqual({ add: t.add, remove: t.remove });
      expect(!!countOf(counts, t.speaker)).toBe(t.remove.length > 0);
    }
  });
});

describe('the shared cases of the apps', () => {
  beforeEach(() => { vi.useFakeTimers(); vi.spyOn(sync, 'accountId', 'get').mockReturnValue(fixture.account); vi.spyOn(sync, 'accountScope', 'get').mockReturnValue(`account:${fixture.account}`); });
  afterEach(() => { vi.useRealTimers(); });
  for (const c of fixture.people) it(`a post: ${c.name}`, () => {
    vi.setSystemTime(c.at);
    const p = made(c.ops);
    expect(actors(p, fixture.account).map((m) => m.id).sort()).toEqual([...c.writers].sort());
    expect(postSpeaker(p, fixture.account)).toBe(c.speaker);
  });
  for (const c of fixture.writes) it(c.name, () => {
    vi.setSystemTime(c.at);
    const p = made(c.ops);
    const written: unknown[] = [];
    const store: ReactionStore = { newId: () => 'x', create: (kind, _s, _e, x) => written.push([kind, x.member_id]), createUnit: (ops) => written.push(...ops.map((o) => [o.kind, o.payload.member_id])) };
    const change = { add: c.add, remove: c.remove };
    const said = c.channel ? queueReactionNow(store, p, fixture.account, c.channel, 'space:x', c.target, c.emoji, change, { together: true, now: c.at })
      : reactToPost(p, c.target, c.emoji, change, true, store);
    expect(said).toBe(c.allowed ? null : REACTION_REFUSED);
    expect(written).toHaveLength(c.allowed ? c.add.length + c.remove.length : 0);
  });
  for (const c of fixture.sheets) it(`the sheet: ${c.name}`, () => {
    let had = new Set<string>(), touched: Touched = new Map();
    for (const s of c.steps) {
      if (s.had) had = new Set(s.had);
      else if (s.tap) touched = touch(touched, had, [s.tap], new Set(ticked(touched, had, s.tap) ? [] : [s.tap]));
      else touched = touch(touched, had, c.order, new Set(s.only));
    }
    expect(memberChange(c.order, had, touched)).toEqual({ add: c.add, remove: c.remove });
  });
  for (const c of fixture.threads) it(`a thread: ${c.name}`, () => {
    const served = servedReactions(c.detail, c.activity as never);
    for (const [id, whom] of Object.entries(c.expect)) expect(served(id)?.map((r) => r.member_id) ?? null, id).toEqual(whom);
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
  const draw = (at: Projection) => { const chips = reactionChips(at, l, ME); return Array.from({ length: 300 }, (_, i) => countsOf(chips(mid(i)), '💜').length); };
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
    expect(reactionChips(p, lineageOf(p, ME, NOW), ME)(mid(0))).toEqual([{ emoji: '💜', counts: [{ ids: [wren], heirs: [], taps: [wren] }, { ids: [kai], heirs: [], taps: [kai] }] }]);
  }
  expect(ask).not.toHaveBeenCalled();
});

/** This device: what it makes goes into a real replica, and what the replica saves and sends can be read. */
class Device implements ReactionStore {
  private n = 0;
  private readonly now = JSON.stringify({ now: NOW, tz_offset_min: 0 });
  constructor(readonly replica: WebReplica) {}
  static of(remaps: RemapShape[], more: Op[]) {
    const r = new WebReplica('fixture', 1);
    r.absorb(accountOps(remaps, more), '[]');
    r.takeRecordChanges();
    return new Device(r);
  }
  newId = () => mid(0x700 + this.n++);
  create = (kind: string, scope: string, entity_id: string | null, payload: object) => {
    this.replica.createRecords(JSON.stringify({ kind, scope, entity_id, payload, member_id: null, user_time: null }), this.now, new Uint8Array(64).fill(++this.n));
  };
  createUnit = (ops: object[]) => { this.replica.createUnit(JSON.stringify(ops), this.now); };
  get projection() { return JSON.parse(this.replica.projection()) as Projection; }
}
const dm = (over: object = {}): Op[] => chat(1).map((o) => (o[1] === 'space.create' ? [o[0], o[1], o[2], { kind: 'dm', name: 'DM' }, space] : o[1] === 'channel.create' ? [o[0], o[1], o[2], { ...o[3], ...over }, space] : o) as Op);
const hearts = (p: Projection, target: string, served?: Served) => countsOf(reactionChips(p, lineageOf(p, ME, NOW), ME)(target, served), '💜');

describe('one tap on a merged count', () => {
  beforeEach(() => { vi.useFakeTimers(); vi.setSystemTime(NOW); vi.spyOn(sync, 'accountId', 'get').mockReturnValue(ME); vi.spyOn(sync, 'accountScope', 'get').mockReturnValue(`account:${ME}`); });
  afterEach(() => { vi.useRealTimers(); });

  it('takes it away as one unit, which survives closing the app offline, is sent together and comes back whole when refused', () => {
    for (const [target, more, tap] of [
      [mid(0), chat(1), (d: Device, change: { add: string[]; remove: string[] }) => queueReactionNow(d, d.projection, ME, CHAT, space, mid(0), '💜', change, { together: true, now: NOW })],
      [mid(1), [react(DEC1 - DAY, mid(1), wren, '💜', 'post.react'), react(DEC1 - DAY, mid(1), kai, '💜', 'post.react')], (d: Device, change: { add: string[]; remove: string[] }) => reactToPost(d.projection, mid(1), '💜', change, true, d)],
    ] as const) {
      const d = Device.of([BOTH], [...more]);
      const change = tapChange(hearts(d.projection, target), ember);
      expect(change).toEqual({ add: [], remove: [wren, kai] });
      expect(tap(d, change)).toBeNull();
      expect(hearts(d.projection, target)).toEqual([]);
      // closed before anything was sent: both are saved, and each names the whole unit
      const saved = JSON.parse(d.replica.takeRecordChanges()) as { ops: { id: string; json: string }[]; hlc_last: string; meta_json?: string };
      const made = saved.ops.map((o) => JSON.parse(o.json) as { id: string; kind: string; unit?: string[] }).filter((o) => /remove|unreact/.test(o.kind));
      expect(made).toHaveLength(2);
      for (const o of made) expect(o.unit).toEqual(made.map((x) => x.id));
      const again = WebReplica.restoreRecords('fixture', 1, saved.meta_json ?? '', JSON.stringify(saved.ops), saved.hlc_last);
      again.connect(JSON.stringify({ wall: NOW, mono: null, boot_id: null }), 's');
      const frames = JSON.parse(again.onFrameRecords(JSON.stringify({ t: 'welcome', server_time: NOW, epoch: 'e:1', account_id: ME, offset_ms: 0, scopes: [`account:${ME}`, space], max_seq: {}, snapshot: [], core_min: '0.0.0', reconcile: false }), NOW)) as { frames?: string[] } | string[];
      const pushed = (Array.isArray(frames) ? frames : frames.frames ?? []).map((f) => JSON.parse(f)).filter((f) => f.t === 'push');
      const together = pushed.filter((f) => f.ops.some((o: { id: string }) => o.id === made[0].id));
      expect(together).toHaveLength(1);
      expect(together[0].ops.map((o: { id: string }) => o.id)).toEqual(expect.arrayContaining(made.map((o) => o.id)));
      // the server refuses a unit whole
      again.absorb(accountOps([BOTH], [...more]), '[]');
      expect(hearts(JSON.parse(again.projection()) as Projection, target)).toEqual([]);
      again.onFrameRecords(JSON.stringify({ t: 'ack', batch: together[0].batch, results: together[0].ops.map((o: { id: string }) => ({ id: o.id, error: { code: 'forbidden', retry: false, message: 'no' } })) }), NOW);
      expect(recordedIn(hearts(JSON.parse(again.projection()) as Projection, target))).toEqual([wren, kai]);
    }
  });

  it('may take back what somebody archived left, but nothing of a member in Trash, and says so', () => {
    const post: Op[] = [react(DEC1 - DAY, mid(1), wren, '💜', 'post.react'), react(DEC1 - DAY, mid(1), kai, '💜', 'post.react')];
    const archived = Device.of([BOTH], [...chat(1), ...post, [NOW - 2, 'member.archive', wren, {}], [NOW - 2, 'member.archive', kai, {}]]);
    const change = { add: [], remove: [wren, kai] };
    expect(queueReactionNow(archived, archived.projection, ME, CHAT, space, mid(0), '💜', change, { together: true, now: NOW })).toBeNull();
    expect(reactToPost(archived.projection, mid(1), '💜', change, true, archived)).toBeNull();
    const gone = Device.of([BOTH], [...post, [NOW - 2, 'member.delete', kai, {}]]);
    expect(reactToPost(gone.projection, mid(1), '💜', change, true, gone)).toBe(REACTION_REFUSED);
    expect(recordedIn(hearts(gone.projection, mid(1)))).toEqual([wren, kai]);
    expect(reactToPost(archived.projection, mid(1), '💜', { add: [wren], remove: [] }, true, archived)).toBe(REACTION_REFUSED);
    expect(reactToPost(archived.projection, mid(1), '💜', { add: [], remove: [mid(9)] }, true, archived)).toBe(REACTION_REFUSED);
  });

  it('in a private chat kept to the two, now Ember’s: what they left is judged as recorded, a new one by who may speak', () => {
    const acting = (d: Device) => { const p = d.projection; p.rows.relationship ??= {}; p.rows.relationship_type ??= {}; return p; };
    const here = (member: string): Op => [NOW - 9, 'front.switch', ME, { entries: [{ subject_type: 'member', subject_id: member, level: 'front' }] }];
    const kept = dm({ member_ids: [wren, kai] });
    const d = Device.of([BOTH], [...kept, here(ember)]);
    const at = (change: { add: string[]; remove: string[] }, p = acting(d)) => queueReactionNow(d, p, ME, CHAT, space, mid(0), '💜', change, { together: true, now: NOW });
    expect(at({ add: [wren], remove: [] })).toBe(REACTION_REFUSED);
    expect(at({ add: [], remove: [wren, kai] }, acting(Device.of([BOTH], [...kept, here(who.moss)])))).toBe(REACTION_REFUSED); // hidden while somebody else is here
    expect(at({ add: [], remove: [wren, who.moss] })).toBe(REACTION_REFUSED);
    expect(at({ add: [], remove: [wren, kai] })).toBeNull();
    expect(at({ add: [ember], remove: [] })).toBeNull();
    // an heir who is kept out of a chat stays out, whoever is here
    const out = Device.of([BOTH], [...dm(), here(who.moss), [NOW - 3, 'pref.set', mid(0x7ff), { device: '', key: `chat_exclude:${CHAT}`, value: [ember] }]]);
    expect(Object.keys(out.projection.rows.pref ?? {})).toEqual([`||chat_exclude:${CHAT}`]);
    for (const p of [out.projection, acting(out)]) {
      expect(at({ add: [], remove: [wren, kai] }, p)).toBe(REACTION_REFUSED);
      expect(at({ add: [who.moss], remove: [] }, p)).toBeNull();
    }
  });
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
    const message = plain(render(Message, { props: { m, lineage, chips: reactionChips(p, lineage)(m.id), people, speaker: ember,
      cont: false, dark: false, lookup: () => undefined, mine: true, onreply: noop, onreplyin: noop, onquote: noop, onedit: noop, ondelete: noop, onrestore: noop,
      onpin: noop, onforward: noop, onselect: noop, selecting: false, selected: false, onthread: noop, onreact: noop, emojiById: new Map(), cwAutoExpand: false } as never }).body);
    const post = plain(render(PostCard, { props: { post: posts(p).find((x) => x.id === POST)!, people, dark: false, speaker: ember,
      projection: p, onreply: noop } as never }).body);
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

  const card = (more: Op[], server: string[]) => plain(render(RemotePostActions, { props: { speaker: ember, speakerName: 'Ember', projection: projected([BOTH], more),
    post: { id: POST, text: 'x', occurred_at: 1, reactions: server.map((m) => ({ emoji: '💜', member_id: m, member_name: m === mid(9) ? 'Robin' : 'x' })) } } as never }).body);
  it('on another account’s post, what was decided here wins over an older answer of the server', () => {
    expect(card([react(DEC1 - DAY, POST, wren, '💜', 'post.react'), react(NOW - 5, POST, wren, '💜', 'post.unreact')], [wren])).toContain('aria-label="Heart as Ember"');
    expect(card([react(NOW - 5, POST, wren, '💜', 'post.react')], [])).toContain('aria-label="Remove heart as Ember (1)"');
    const both = card([react(DEC1 - DAY, POST, wren, '💜', 'post.react')], [mid(9), wren]);
    expect(both).toContain('aria-label="Remove heart as Ember (2)"');
    expect(both).toContain('title="Ember (from Wren) · Robin"');
  });
});
