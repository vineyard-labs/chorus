import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { channels, messageById } from './data';
import { deviceChats, deviceIdentity } from './identity-device';
import {
  canSendNow,
  canSpeakAllInChat,
  canSpeakInChat,
  chatShown,
  deviceChatGuard,
  queueEditNow,
  queueReactionNow,
} from './chat-visible';
import { REACTION_REFUSED } from './reaction-write';
import { editedSegments } from './segments';
import { searchView } from './search-view';
import type { Projection } from './sync/client';

// Vitest's node resolver picks svelte/reactivity's server stub; these tests exercise the real
// client subscriber/timer invalidation that the browser build uses.
vi.mock('svelte/reactivity', async () => {
  // @ts-ignore real client reactivity module for node tests
  return await import('../../node_modules/svelte/src/reactivity/index-client.js');
});

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const ACCOUNT = 'acct';

interface FrontMember { id: string; level?: string }

function frontSystem(entries: FrontMember[]) {
  const own = entries.map((e, i) => ({
    subject_type: 'member', subject_id: e.id, layer_id: e.level ?? 'front', is_primary: i === 0,
  }));
  const resolved = {
    id: ACCOUNT, name: 'Body', deleted: false, own, effective: own,
    source: null, state: 'independent', issue: null, authorship: own, notifications: own,
    purpose_candidates: { access: own, authorship: own, chat_alerts: own, mentions: own, reading: own },
  };
  return {
    system: {
      layers: {},
      fronts: {
        [ACCOUNT]: {
          id: ACCOUNT, name: 'Body', own, follow: null, overridden: false,
          authorship_layers: null, notification_layers: null, deleted: false,
        },
      },
    },
    resolved: { [ACCOUNT]: resolved },
  };
}

function buildProjection(
  front: FrontMember[],
  exclusions: Record<string, string[] | null> = {},
  opts: { legacy?: boolean } = {},
): Projection {
  const pref: Record<string, unknown> = {};
  for (const [channel, ids] of Object.entries(exclusions)) {
    pref[`${ACCOUNT}||chat_exclude:${channel}`] = row({ value: ids });
  }
  const space = (kind: string, name: string) => row({ kind, name, deleted_at: null, owner_account_id: ACCOUNT, created_by_account_id: ACCOUNT });
  const current = front.map((e) => ({
    subject_type: 'member' as const, subject_id: e.id, level: (e.level ?? 'front') as 'front' | 'cocon' | 'present', is_primary: false,
  }));
  const base = {
    rows: {
      member: {
        a: row({ name: 'Ash', deleted_at: null, archived_at: null }),
        b: row({ name: 'Kai', deleted_at: null, archived_at: null }),
        c: row({ name: 'Lune', deleted_at: null, archived_at: null }),
        foreign: row({ name: 'Far', account_id: 'other', deleted_at: null, archived_at: null }),
      },
      space: { home: space('internal', 'Home'), direct: space('dm', 'Direct'), club: space('shared', 'Club') },
      channel: {
        general: row({ space_id: 'home', kind: 'text', name: 'general', member_ids: null }),
        internalEx: row({ space_id: 'home', kind: 'text', name: 'quiet', member_ids: null }),
        dm1: row({ space_id: 'direct', kind: 'text', name: 'Direct chat', member_ids: null }),
        shared1: row({ space_id: 'club', kind: 'text', name: 'shared', member_ids: null }),
        root: row({ space_id: 'home', kind: 'text', name: 'root', member_ids: null }),
        mid: row({ space_id: 'home', kind: 'thread', name: 'mid', parent_message_id: 'mRoot', member_ids: null }),
        leaf: row({ space_id: 'home', kind: 'thread', name: 'leaf', parent_message_id: 'mMid', member_ids: null }),
        dmRoot: row({ space_id: 'direct', kind: 'text', name: 'dm-root', member_ids: null }),
        dmThread: row({ space_id: 'direct', kind: 'thread', name: 'dm-thread', parent_message_id: 'mDmRoot', member_ids: null }),
        bad: row({ space_id: 'home', kind: 'text', name: 'bad', member_ids: 'oops' }),
      },
      message: {
        mRoot: row({ channel_id: 'root', text: 'root', authors: ['a'], entities: [], segments: [], occurred_at: 1 }),
        mMid: row({ channel_id: 'mid', text: 'mid', authors: ['a'], entities: [], segments: [], occurred_at: 2 }),
        mDmRoot: row({ channel_id: 'dmRoot', text: 'dm', authors: ['a'], entities: [], segments: [], occurred_at: 3 }),
        mGeneral: row({ channel_id: 'general', text: 'hello', authors: ['a'], entities: [], segments: [], occurred_at: 4 }),
        mInternalEx: row({ channel_id: 'internalEx', text: 'secret', authors: ['a'], entities: [], segments: [], occurred_at: 5 }),
        mShared: row({ channel_id: 'shared1', text: 'shared', authors: ['a'], entities: [], segments: [], occurred_at: 6 }),
        mLeaf: row({ channel_id: 'leaf', text: 'leaf', authors: ['a'], entities: [], segments: [], occurred_at: 7 }),
        mDmThread: row({ channel_id: 'dmThread', text: 'thread', authors: ['a'], entities: [], segments: [], occurred_at: 8 }),
      },
      pref,
    },
    sets: {},
    fronts: opts.legacy ? { [ACCOUNT]: { current, switches: [], intervals: [] } } : {},
    opaque: 0,
  } as unknown as Projection;
  if (!opts.legacy) {
    base.fronts = { [ACCOUNT]: { current, switches: [], intervals: [] } };
    base.front_systems = { [ACCOUNT]: frontSystem(front) } as never;
  }
  return base;
}

const chan = (p: Projection, id: string) => channels(p, undefined, true).find((c) => c.id === id);
const resolution = (visible: boolean, expiresAt: number | null = null) => ({
  counted: {}, chatAccess: { visible }, maySpeak: visible, side: null, profilePosts: null, audience: null,
  listed: [], shown: [], hiddenLists: [], hiddenFronts: {}, dualGroups: [], closedCycles: [], nextExpiryMs: expiresAt,
});

let effectRoot: (fn: () => void) => () => void = () => () => {};
let renderEffect: (fn: () => void) => void = () => {};
let flush: () => void = () => {};

beforeAll(async () => {
  await loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url)));
  // @ts-ignore real Svelte client reactivity for the rendered-boundary tests
  const client = await import('svelte/internal/client');
  effectRoot = client.effect_root;
  renderEffect = client.render_effect;
  flush = client.flush;
});

afterEach(async () => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  await Promise.resolve();
});

describe('device chat exclusions through shared core identityResolve', () => {
  it('hides internal soft, shared hard and DM hard chats while an excluded member is recorded here', () => {
    const prefs = { internalEx: ['b'], shared1: ['b'], dm1: ['b'] };
    const here = buildProjection([{ id: 'b' }], prefs);
    const shownHere = chatShown(here, ACCOUNT);
    for (const id of ['internalEx', 'shared1', 'dm1']) expect(shownHere(chan(here, id)), id).toBe(false);
    expect(shownHere(chan(here, 'general'))).toBe(true);
    const away = buildProjection([{ id: 'a' }], prefs);
    for (const id of ['internalEx', 'shared1', 'dm1']) expect(chatShown(away, ACCOUNT)(chan(away, id)), id).toBe(true);
    const cleared = buildProjection([{ id: 'b' }], { internalEx: null, shared1: [], dm1: null });
    for (const id of ['internalEx', 'shared1', 'dm1']) expect(chatShown(cleared, ACCOUNT)(chan(cleared, id)), id).toBe(true);
  });

  it('does not trigger on inferred-only presence or bypass through Read as', () => {
    const prefs = { internalEx: ['b'], shared1: ['b'], dm1: ['b'] };
    const inferred = buildProjection([{ id: 'b', level: 'present' }], prefs);
    for (const id of ['internalEx', 'shared1', 'dm1']) expect(chatShown(inferred, ACCOUNT)(chan(inferred, id)), id).toBe(true);
    const here = buildProjection([{ id: 'b' }], prefs);
    expect(chatShown(here, ACCOUNT, 'b')(chan(here, 'internalEx'))).toBe(false);
    expect(chatShown(here, ACCOUNT, 'a')(chan(here, 'internalEx'))).toBe(false);
  });

  it('blocks an excluded author while the chat is visible, and every composer while hidden', () => {
    const prefs = { internalEx: ['b'], shared1: ['b'], dm1: ['b'] };
    const away = buildProjection([{ id: 'a' }], prefs);
    for (const id of ['internalEx', 'shared1', 'dm1']) {
      expect(canSendNow(away, ACCOUNT, id, ['a'], { now: 100 }).ok, id).toBe(true);
      expect(canSendNow(away, ACCOUNT, id, ['b'], { now: 100 }).ok, id).toBe(false);
      expect(canSpeakInChat(away, ACCOUNT, id, 'a', { now: 100 }), id).toBe(true);
      expect(canSpeakInChat(away, ACCOUNT, id, 'b', { now: 100 }), id).toBe(false);
    }
    expect(canSpeakInChat(away, ACCOUNT, 'internalEx', 'ghost', { now: 100 })).toBe(false);
    const here = buildProjection([{ id: 'b' }], prefs);
    for (const id of ['internalEx', 'shared1', 'dm1']) {
      expect(canSendNow(here, ACCOUNT, id, ['a'], { now: 100 }).ok, id).toBe(false);
      expect(canSpeakInChat(here, ACCOUNT, id, 'a', { now: 100 }), id).toBe(false);
    }
  });

  it('inherits parent and thread exclusions through nested parents and hard as the parent', () => {
    const prefs = { root: ['b'], mid: ['c'], dmThread: ['c'] };
    const bHere = buildProjection([{ id: 'b' }], prefs);
    for (const id of ['root', 'mid', 'leaf']) expect(chatShown(bHere, ACCOUNT)(chan(bHere, id)), id).toBe(false);
    const cHere = buildProjection([{ id: 'c' }], prefs);
    expect(chatShown(cHere, ACCOUNT)(chan(cHere, 'root'))).toBe(true);
    expect(chatShown(cHere, ACCOUNT)(chan(cHere, 'mid'))).toBe(false);
    expect(chatShown(cHere, ACCOUNT)(chan(cHere, 'leaf'))).toBe(false);
    expect(chatShown(cHere, ACCOUNT)(chan(cHere, 'dmRoot'))).toBe(true);
    expect(chatShown(cHere, ACCOUNT)(chan(cHere, 'dmThread'))).toBe(false);
    const aHere = buildProjection([{ id: 'a' }], prefs);
    for (const id of ['root', 'mid', 'leaf', 'dmRoot', 'dmThread']) expect(chatShown(aHere, ACCOUNT)(chan(aHere, id)), id).toBe(true);
  });

  it('honours a thread own exclusion independently of its parent channel', () => {
    const p = buildProjection([{ id: 'c' }], { leaf: ['c'] });
    expect(chatShown(p, ACCOUNT)(chan(p, 'root'))).toBe(true);
    expect(chatShown(p, ACCOUNT)(chan(p, 'mid'))).toBe(true);
    expect(chatShown(p, ACCOUNT)(chan(p, 'leaf'))).toBe(false);
    expect(deviceChatGuard(p, ACCOUNT).visible(chan(p, 'leaf'))).toBe(false);
  });

  it('does not hide an unaffected thread whose parent chain comes from search ancestors', () => {
    const p = buildProjection([{ id: 'b' }], { internalEx: ['b'] });
    const rootMsg = messageById(p, 'mRoot')!;
    const midMsg = messageById(p, 'mMid')!;
    const leafMsg = messageById(p, 'mLeaf')!;
    delete p.rows.message.mRoot;
    delete p.rows.message.mMid;
    const ancestors = new Map([['mRoot', rootMsg], ['mMid', midMsg]]);
    expect(searchView(p, ACCOUNT, ancestors)(leafMsg)).toBe(true);
  });

  it('fails closed for invalid membership, missing/unknown channels and foreign or unknown members', () => {
    const p = buildProjection([{ id: 'b' }], { internalEx: ['b'] });
    expect(chatShown(p, ACCOUNT)(undefined)).toBe(false);
    expect(chatShown(p, ACCOUNT)(chan(p, 'bad'))).toBe(false);
    expect(deviceChatGuard(p, ACCOUNT).visible(chan(p, 'bad'))).toBe(false);
    expect(canSendNow(p, ACCOUNT, 'missing', ['a'], { now: 100 }).ok).toBe(false);
    expect(canSpeakInChat(p, ACCOUNT, 'missing', 'a', { now: 100 })).toBe(false);
    expect(deviceChatGuard(p, ACCOUNT).visible(undefined)).toBe(false);
    // Unaffected channels must still validate member ownership and unknown channels.
    expect(deviceChatGuard(p, ACCOUNT).maySpeak(chan(p, 'general'), 'ghost')).toBe(false);
    expect(deviceChatGuard(p, ACCOUNT).maySpeak(chan(p, 'general'), 'foreign')).toBe(false);
    expect(deviceChatGuard(p, ACCOUNT).maySpeak(chan(p, 'bad'), 'a')).toBe(false);
    expect(canSpeakInChat(p, ACCOUNT, 'general', 'ghost', { now: 100 })).toBe(false);
    expect(canSpeakAllInChat(p, ACCOUNT, 'general', [], { now: 100 })).toBe(false);
    const bogus = { ...chan(p, 'general')!, id: 'not-in-projection' };
    expect(deviceChatGuard(p, ACCOUNT).visible(bogus)).toBe(false);
    // With no exclusions active the pure guard must fail closed on the same malformed inputs.
    const none = buildProjection([{ id: 'a' }], {});
    expect(deviceChatGuard(none, ACCOUNT).visible(chan(none, 'bad'))).toBe(false);
    expect(deviceChatGuard(none, ACCOUNT).maySpeak(chan(none, 'bad'), 'a')).toBe(false);
    expect(deviceChatGuard(none, ACCOUNT).maySpeak(chan(none, 'general'), 'ghost')).toBe(false);
    expect(deviceChatGuard(none, ACCOUNT).maySpeak(chan(none, 'general'), 'foreign')).toBe(false);
  });

  it('maps malformed chat inputs to fail-closed core data', () => {
    const p = buildProjection([{ id: 'a' }], {});
    p.rows.space.home.fields.kind = 'mystery';
    const chats = deviceChats(p) as Record<string, Record<string, unknown>>;
    expect(chats.bad.listed).toBeNull();
    expect(chats.general.space).toBe('other');
    expect(chats.bad.thread_parent_channel).toBeNull();
  });

  it('preserves existing behavior and never asks core when there are no exclusions', () => {
    const spy = vi.spyOn(core, 'identityResolve');
    try {
      const p = buildProjection([{ id: 'b' }], {});
      const shown = chatShown(p, ACCOUNT);
      expect(shown(chan(p, 'general'))).toBe(true);
      expect(shown(chan(p, 'internalEx'))).toBe(true);
      expect(canSendNow(p, ACCOUNT, 'internalEx', ['a'], { now: 100 }).ok).toBe(true);
      expect(canSendNow(p, ACCOUNT, 'internalEx', ['b'], { now: 100 }).ok).toBe(true);
      expect(canSpeakInChat(p, ACCOUNT, 'internalEx', 'b', { now: 100 })).toBe(true);
      expect(spy).not.toHaveBeenCalled();
      // D-097/D-098 privacy still goes through privateVisible exactly as before.
      const dm = buildProjection([{ id: 'a' }], {});
      const dmRow = dm.rows.channel.dm1.fields;
      dm.rows.channel.dm1.fields = { ...dmRow, kind: 'member_dm', member_ids: ['a'] };
      expect(chatShown(dm, ACCOUNT)(chan(dm, 'dm1'))).toBe(true);
      dm.front_systems = { [ACCOUNT]: frontSystem([{ id: 'b' }]) } as never;
      dm.fronts = { [ACCOUNT]: { current: [{ subject_type: 'member', subject_id: 'b', level: 'front', is_primary: false }], switches: [], intervals: [] } };
      expect(chatShown(dm, ACCOUNT)(chan(dm, 'dm1'))).toBe(false);
      expect(spy).not.toHaveBeenCalled();
      const cleared = buildProjection([{ id: 'b' }], { internalEx: null, shared1: [] });
      expect(chatShown(cleared, ACCOUNT)(chan(cleared, 'internalEx'))).toBe(true);
      expect(canSendNow(cleared, ACCOUNT, 'internalEx', ['b'], { now: 100 }).ok).toBe(true);
      expect(spy).not.toHaveBeenCalled();
      const legacy = buildProjection([{ id: 'b' }], { internalEx: ['b'] }, { legacy: true });
      expect(chatShown(legacy, ACCOUNT)(chan(legacy, 'internalEx'))).toBe(false);
    } finally {
      spy.mockRestore();
    }
  });

  it('caches per projection snapshot, channel and member and skips unaffected channels', () => {
    const p = buildProjection([{ id: 'b' }], { internalEx: ['b'] });
    const spy = vi.spyOn(core, 'identityResolve');
    try {
      const guard = deviceChatGuard(p, ACCOUNT);
      const c = chan(p, 'internalEx');
      expect(guard.visible(c)).toBe(false);
      expect(guard.visible(c)).toBe(false);
      expect(chatShown(p, ACCOUNT)(c)).toBe(false);
      expect(spy).toHaveBeenCalledTimes(1);
      expect(guard.maySpeak(c, 'b')).toBe(false);
      expect(guard.maySpeak(c, 'b')).toBe(false);
      expect(spy).toHaveBeenCalledTimes(2);
      expect(guard.visible(chan(p, 'general'))).toBe(true);
      expect(spy).toHaveBeenCalledTimes(2);
      const fresh = structuredClone(p);
      expect(deviceChatGuard(fresh, ACCOUNT).visible(chan(fresh, 'internalEx'))).toBe(false);
      expect(spy).toHaveBeenCalledTimes(3);
    } finally {
      spy.mockRestore();
    }
  });

  it('caches until nextExpiryMs and re-resolves at the boundary', () => {
    const p = buildProjection([{ id: 'b' }], { internalEx: ['b'] });
    const spy = vi.spyOn(core, 'identityResolve').mockReturnValue(resolution(false, 1000));
    try {
      const identity = deviceIdentity(p, ACCOUNT);
      expect((identity.resolution('internalEx', null, 999).chatAccess as { visible?: boolean }).visible).toBe(false);
      expect(spy).toHaveBeenCalledTimes(1);
      identity.resolution('internalEx', null, 999);
      expect(spy).toHaveBeenCalledTimes(1);
      identity.resolution('internalEx', null, 1000);
      expect(spy).toHaveBeenCalledTimes(2);
    } finally {
      spy.mockRestore();
    }
  });

  it('re-renders visibility and composer state at nextExpiryMs without a projection change', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(500);
    const p = buildProjection([{ id: 'a' }], { internalEx: ['b'] });
    const spy = vi.spyOn(core, 'identityResolve').mockImplementation((_cfg, moment) => {
      const at = typeof moment.at === 'number' ? moment.at : Date.now();
      const open = at >= 1000;
      return resolution(open, open ? null : 1000);
    });
    let visible: boolean | undefined;
    let speak: boolean | undefined;
    let stop: (() => void) | undefined;
    try {
      stop = effectRoot(() => {
        renderEffect(() => {
          visible = deviceChatGuard(p, ACCOUNT).visible(chan(p, 'internalEx'));
          speak = canSpeakInChat(p, ACCOUNT, 'internalEx', 'a');
        });
      });
      flush();
      expect(visible).toBe(false);
      expect(speak).toBe(false);
      const calls = spy.mock.calls.length;
      expect(calls).toBeGreaterThan(0);
      vi.advanceTimersByTime(499);
      flush();
      expect(visible).toBe(false);
      expect(speak).toBe(false);
      expect(spy.mock.calls.length).toBe(calls);
      vi.advanceTimersByTime(1);
      flush();
      expect(visible).toBe(true);
      expect(speak).toBe(true);
      expect(spy.mock.calls.length).toBeGreaterThan(calls);
      expect((p.rows.pref?.[`${ACCOUNT}||chat_exclude:internalEx`]?.fields.value as string[])).toEqual(['b']);
    } finally {
      stop?.();
      flush();
      await Promise.resolve();
    }
  });

  it('re-resolves visibility and composer state on resume without a projection change', async () => {
    vi.useFakeTimers();
    vi.setSystemTime(500);
    const doc = new EventTarget() as EventTarget & { hidden: boolean };
    doc.hidden = true;
    vi.stubGlobal('document', doc);
    vi.stubGlobal('window', new EventTarget());
    const p = buildProjection([{ id: 'a' }], { internalEx: ['b'] });
    let resumed = false;
    const spy = vi.spyOn(core, 'identityResolve').mockImplementation(() => resolution(resumed, 5000));
    let visible: boolean | undefined;
    let speak: boolean | undefined;
    let stop: (() => void) | undefined;
    try {
      stop = effectRoot(() => {
        renderEffect(() => {
          visible = deviceChatGuard(p, ACCOUNT).visible(chan(p, 'internalEx'));
          speak = canSpeakInChat(p, ACCOUNT, 'internalEx', 'a');
        });
      });
      flush();
      expect(visible).toBe(false);
      expect(speak).toBe(false);
      const calls = spy.mock.calls.length;
      expect(calls).toBeGreaterThan(0);
      // No expiry boundary passed: only the visibility resume event causes a fresh ask.
      resumed = true;
      doc.hidden = false;
      doc.dispatchEvent(new Event('visibilitychange'));
      flush();
      expect(visible).toBe(true);
      expect(speak).toBe(true);
      expect(spy.mock.calls.length).toBeGreaterThan(calls);
    } finally {
      stop?.();
      flush();
      await Promise.resolve();
    }
  });

  it('guards single- and multi-segment edits for every effective author', () => {
    const prefs = { internalEx: ['b'] };
    const away = buildProjection([{ id: 'a' }], prefs);
    const create = vi.fn();
    const opts = { now: 100 };
    const single = { offset: 0, length: 2, authors: ['a'] };
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm1', {
      text: 'hi', entities: [], segments: [single],
    }, opts)).toBe(true);
    expect(create).toHaveBeenLastCalledWith('message.edit', 'space:home', 'm1', {
      message_id: 'm1', text: 'hi', entities: [], segments: [single],
    });
    create.mockClear();
    // current speaker a is allowed, but the resulting segment's recorded author b is excluded
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm2', {
      text: 'hi', entities: [], segments: [{ offset: 0, length: 2, authors: ['b'] }],
    }, opts)).toBe(false);
    expect(create).not.toHaveBeenCalled();
    const parse = (source: string) => ({ text: source, entities: [] });
    const mid = editedSegments(['one', 'two'], [
      { offset: 0, length: 3, authors: ['a'] },
      { offset: 4, length: 3, authors: ['b'] },
    ], {}, parse);
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm3', {
      text: mid.rich.text, entities: mid.rich.entities, segments: mid.segments,
    }, opts)).toBe(false);
    expect(create).not.toHaveBeenCalled();
    const ok = editedSegments(['one', 'two'], [
      { offset: 0, length: 3, authors: ['a'] },
      { offset: 4, length: 3, authors: ['c'] },
    ], {}, parse);
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm4', {
      text: ok.rich.text, entities: ok.rich.entities, segments: ok.segments,
    }, opts)).toBe(true);
    expect(create).toHaveBeenCalledTimes(1);
    create.mockClear();
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm5', {
      text: 'x', entities: [], segments: [],
    }, opts)).toBe(false);
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm6', {
      text: 'x', entities: [], segments: [{ offset: 0, length: 1, authors: [] }],
    }, opts)).toBe(false);
    expect(queueEditNow(create, away, ACCOUNT, 'internalEx', 'space:home', 'm7', {
      text: 'x', entities: [], segments: [{ offset: 0, length: 1, authors: ['ghost'] }],
    }, opts)).toBe(false);
    expect(create).not.toHaveBeenCalled();
  });

  it('guards a tap and several members at once, including removes and hard chats', () => {
    const prefs = { internalEx: ['b'], shared1: ['b'], dm1: ['b'] };
    const away = buildProjection([{ id: 'a' }], prefs);
    const create = vi.fn(), createUnit = vi.fn();
    let n = 0;
    const store = { create, createUnit, newId: () => `op${++n}` };
    const react = (p: Projection, chat: string, scope: string, message: string, emoji: string, change: { add?: string[]; remove?: string[] }, together = false) =>
      queueReactionNow(store, p, ACCOUNT, chat, scope, message, emoji, { add: [], remove: [], ...change }, { ...opts, together });
    const opts = { now: 100 };
    expect(react(away, 'internalEx', 'space:home', 'm1', '👍', { add: ['a'] })).toBeNull();
    expect(create).toHaveBeenLastCalledWith('reaction.add', 'space:home', 'm1', {
      target_type: 'message', target_id: 'm1', emoji: '👍', member_id: 'a',
    });
    create.mockClear();
    for (const id of ['internalEx', 'shared1', 'dm1']) {
      expect(react(away, id, 'space:x', 'm1', '👍', { add: ['b'] }), id).toBe(REACTION_REFUSED);
    }
    expect(create).not.toHaveBeenCalled();
    // several members at once: refuses all-or-nothing when any add or remove id is excluded
    expect(react(away, 'internalEx', 'space:home', 'm1', '👍', { add: ['a', 'b'] })).toBe(REACTION_REFUSED);
    expect(react(away, 'shared1', 'space:club', 'm1', '👍', { add: ['a'], remove: ['b'] })).toBe(REACTION_REFUSED);
    expect(react(away, 'dm1', 'space:direct', 'm1', '👍', { add: [], remove: ['b'] })).toBe(REACTION_REFUSED);
    expect(create).not.toHaveBeenCalled();
    expect(react(away, 'internalEx', 'space:home', 'm2', '👀', { add: ['a'], remove: ['c'] })).toBeNull();
    expect(create.mock.calls).toEqual([
      ['reaction.add', 'space:home', 'm2', { target_type: 'message', target_id: 'm2', emoji: '👀', member_id: 'a' }],
      ['reaction.remove', 'space:home', 'm2', { target_type: 'message', target_id: 'm2', emoji: '👀', member_id: 'c' }],
    ]);
    create.mockClear();
    expect(react(away, 'internalEx', 'space:home', 'm3', '', { add: ['a'] })).toBe(REACTION_REFUSED);
    expect(react(away, 'internalEx', 'space:home', 'm3', '👍', { add: [] })).toBe(REACTION_REFUSED);
    expect(react(away, 'internalEx', 'space:home', 'm3', '👍', { add: ['a', 7 as never] })).toBe(REACTION_REFUSED);
    expect(react(away, 'internalEx', 'space:home', 'm3', '👍', { add: 'a' as never })).toBe(REACTION_REFUSED);
    expect(create).not.toHaveBeenCalled();
    // hidden chat (excluded member recorded here) refuses every author and every write
    const here = buildProjection([{ id: 'b' }], prefs);
    expect(react(here, 'internalEx', 'space:home', 'm4', '👍', { add: ['a'] })).toBe(REACTION_REFUSED);
    expect(queueEditNow(create, here, ACCOUNT, 'internalEx', 'space:home', 'm4', {
      text: 'x', entities: [], segments: [{ offset: 0, length: 1, authors: ['a'] }],
    }, opts)).toBe(false);
    expect(create).not.toHaveBeenCalled();

    // two taken back by one tap are one unit; the sheet's stay one each
    expect(react(away, 'internalEx', 'space:home', 'm5', '👍', { remove: ['a', 'c'] }, true)).toBeNull();
    expect(create).not.toHaveBeenCalled();
    expect(createUnit.mock.calls).toEqual([[['a', 'c'].map((id, i) => ({ id: `op${i + 1}`, kind: 'reaction.remove', scope: 'space:home', entity_id: 'm5',
      payload: { target_type: 'message', target_id: 'm5', emoji: '👍', member_id: id } }))]]);
    // one that core refuses (too many, too heavy) is told, not half done
    createUnit.mockImplementation(() => { throw new Error('at most 64 changes go together'); });
    expect(react(away, 'internalEx', 'space:home', 'm5', '👍', { remove: ['a', 'c'] }, true)).toMatch(/^Nothing changed/);
    expect(create).not.toHaveBeenCalled();
  });

  it('an archived chat, or a thread of one, takes no reactions and gives none back', () => {
    const p = buildProjection([{ id: 'a' }]);
    const create = vi.fn();
    const store = { create, createUnit: vi.fn(), newId: () => 'op' };
    const tap = (chat: string, change: { add: string[]; remove: string[] }) => queueReactionNow(store, p, ACCOUNT, chat, 'space:home', 'm1', '👍', change, { now: 100, together: true });
    expect(tap('leaf', { add: ['a'], remove: [] })).toBeNull();
    p.rows.channel.root.fields.archived_at = 5;
    for (const chat of ['root', 'mid', 'leaf']) for (const change of [{ add: ['a'], remove: [] }, { add: [], remove: ['a'] }]) expect(tap(chat, change), chat).toBe(REACTION_REFUSED);
    expect(create).toHaveBeenCalledTimes(1);
  });

  it('hides excluded search hits, context and inherited thread children', () => {
    const p = buildProjection([{ id: 'b' }], { internalEx: ['b'], shared1: ['b'], root: ['b'] });
    const visible = searchView(p, ACCOUNT);
    expect(visible(messageById(p, 'mGeneral'))).toBe(true);
    expect(visible(messageById(p, 'mInternalEx'))).toBe(false);
    expect(visible(messageById(p, 'mShared'))).toBe(false);
    for (const id of ['mRoot', 'mMid', 'mLeaf']) expect(visible(messageById(p, id)), id).toBe(false);
    const own = buildProjection([{ id: 'c' }], { leaf: ['c'] });
    expect(searchView(own, ACCOUNT)(messageById(own, 'mRoot'))).toBe(true);
    expect(searchView(own, ACCOUNT)(messageById(own, 'mLeaf'))).toBe(false);
  });
});

describe('D-443 device adapter and action choke points', () => {
  it('keeps resolver/deviceView access and the exclusion pref key in their listed modules', () => {
    const root = fileURLToPath(new URL('./', import.meta.url));
    const files: string[] = [];
    const walk = (dir: string) => {
      for (const name of readdirSync(dir)) {
        const path = join(dir, name);
        if (statSync(path).isDirectory()) {
          if (!['testing', 'node_modules'].includes(name) && !path.replaceAll('\\', '/').endsWith('/core/pkg')) walk(path);
        } else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name)) files.push(path);
      }
    };
    walk(root);
    const rel = (f: string) => f.slice(root.length).replaceAll('\\', '/');
    const resolve = /\bidentityResolve\s*\(/;
    const preview = /\bidentityPreview\w*\s*\(/;
    const deviceView = /\bdeviceView\b/;
    const rawAccess = /\bchatAccess\b|\bmaySpeak\b|\brecordedAllowed\b/;
    const excludeKey = /chat_exclude/;
    const readers = (re: RegExp) => files.filter((f) => re.test(readFileSync(f, 'utf8'))).map(rel).sort();
    expect(readers(resolve)).toEqual(['core/index.ts', 'identity-device.ts']);
    // what a relationship does is said by core's preview, asked only through the device bridge (R2d2b)
    expect(readers(preview)).toEqual(['core/index.ts', 'identity-device.ts']);
    expect(readers(deviceView)).toEqual(['core/index.ts', 'identity-device.ts']);
    expect(readers(rawAccess)).toEqual(['chat-visible.ts', 'core/index.ts']);
    expect(readers(excludeKey)).toEqual(['chat-list.ts']);
    // planted bypasses must be caught by the same guards
    for (const bad of ['core.identityResolve(cfg, moment)', 'wasm.identityResolve({}, {})']) expect(resolve.test(bad), bad).toBe(true);
    for (const bad of ['core.identityPreviewRelation(cfg, moment, change)', 'wasm.identityPreviewRemap ({}, {})']) expect(preview.test(bad), bad).toBe(true);
    for (const bad of ['{ deviceView: true }', 'query.deviceView = true']) expect(deviceView.test(bad), bad).toBe(true);
    for (const bad of ['dto.chatAccess.visible', 'return dto.maySpeak === true']) expect(rawAccess.test(bad), bad).toBe(true);
    for (const bad of ["'chat_exclude:' + id", "prefs['chat_exclude:ch']"]) expect(excludeKey.test(bad), bad).toBe(true);
  });

  it('routes Chat edit and reaction writes through the shared action guard', () => {
    const src = readFileSync(new URL('./ui/Chat.svelte', import.meta.url), 'utf8');
    expect(src).toContain('queueEditNow');
    expect(src).toContain('queueReactionNow');
    expect(src).toContain('canSpeakAllInChat');
    const rawWrite = /\bsync\s*\.\s*create\s*\([^,;]*?['"\x60](?:message\.edit|reaction\.(?:add|remove))['"\x60]/;
    expect(src).not.toMatch(rawWrite);
    for (const planted of [
      "sync.create(\n  'message.edit', scope, editing.id, payload)",
      'sync . create (\n  "reaction.add", scope, m.id, payload)',
      "sync.create(\n  'reaction.remove', scope, m.id, payload)",
      "sync.create(\n  on ? 'reaction.add' : 'reaction.remove', scope, m.id, payload)",
    ]) expect(planted).toMatch(rawWrite);
    expect("sync.create('message.delete', scope, m.id, {})").not.toMatch(rawWrite);
    expect(src).toContain('speakerAllowed = $derived(chatSpeakerCheck(projection, sync.accountId, viewingAs))');
    expect(src).toContain('speakerAllowed(current, m.id)');
  });

  it('routes all web handover.ack writers through queueHandoverAckNow and Home visibility/refusal', () => {
    const root = fileURLToPath(new URL('./', import.meta.url));
    const files: string[] = [];
    const walk = (dir: string) => {
      for (const name of readdirSync(dir)) {
        const path = join(dir, name);
        if (statSync(path).isDirectory()) {
          if (!['testing', 'node_modules'].includes(name) && !path.replaceAll('\\', '/').endsWith('/core/pkg')) walk(path);
        } else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name)) files.push(path);
      }
    };
    walk(root);
    const rel = (f: string) => f.slice(root.length).replaceAll('\\', '/');
    const ackLiteral = /['"\x60]handover\.ack['"\x60]/;
    const rawAck = /\bsync\s*\.\s*create\s*\([^,;]*?['"\x60]handover\.ack['"\x60]/;
    const writers = (srcByFile: Map<string, string>) =>
      [...srcByFile.entries()].filter(([, src]) => ackLiteral.test(src)).map(([path]) => path).sort();
    const srcByFile = new Map(files.map((f) => [rel(f), readFileSync(f, 'utf8')]));
    expect(writers(srcByFile)).toEqual(['handover.ts']);

    const homeSrc = srcByFile.get('ui/HomeDashboard.svelte')!;
    expect(homeSrc).toContain('homeHandoverVisible(projection, accountId, hoChannel)');
    expect(homeSrc).toContain('queueHandoverAckNow(');
    expect(homeSrc).toContain('handoverAckRefusedLine(');
    expect(homeSrc).not.toMatch(rawAck);

    const chatSrc = srcByFile.get('ui/Chat.svelte')!;
    expect(chatSrc).toContain('queueHandoverAckNow(');
    expect(chatSrc).toContain('{ viewingAs }');
    expect(chatSrc).not.toMatch(rawAck);

    // Planted bypasses must be caught by both the literal allow-list and the raw create scan.
    const plantedFiles = new Map(srcByFile);
    plantedFiles.set('ui/Other.svelte', "sync.create('handover.ack', scope, id, ackPayload(id, reader))");
    expect(writers(plantedFiles)).toEqual(['handover.ts', 'ui/Other.svelte']);
    for (const planted of [
      "sync.create('handover.ack', `space:${hoChannel.space_id}`, id, ackPayload(id, reader))",
      'sync . create (\n  "handover.ack", scope, id, payload)',
    ]) {
      expect(planted).toMatch(rawAck);
      expect(planted).toMatch(ackLiteral);
    }
  });
});

it.each([
  ['chat list', (p: Projection) => deviceChatGuard(p, ACCOUNT).visible(chan(p, 'general')!)],
  ['chat and send guard', (p: Projection) => chatShown(p, ACCOUNT)(chan(p, 'general'))],
  ['search', (p: Projection) => searchView(p, ACCOUNT)(messageById(p, 'mGeneral'))],
] as const)('%s follows access layers without relationship rows', (_, visible) => {
  for (const legacy of [true, false]) for (const layer of ['front', 'present']) {
    const p = buildProjection([{ id: 'a', level: 'present' }], {}, { legacy });
    p.rows.pref['acct||identity.fronting_layers'] = row({ value: [layer] });
    p.rows.channel.general.fields.member_ids = ['a'];
    expect(visible(p), JSON.stringify({ legacy, layer })).toBe(layer === 'present');
  }
});
