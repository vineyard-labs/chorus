import { render } from 'svelte/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  EXCLUSION_COPY,
  canWriteExclusions,
  exclusionChoices,
  exclusionCopy,
  exclusionKey,
  exclusionNotes,
  exclusionPayload,
  exclusionSelection,
  exclusionValue,
  inheritedExclusions,
  saveExclusions,
  type PrefWriter,
} from './chat-exclusions';
import { CHAT_EXCLUDE, chatExclusions } from './chat-list';
import { sync, type Projection } from './sync/client';
import ChatExclusions from './ui/ChatExclusions.svelte';

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const ACCOUNT = 'acct';

const coherentSnapshot = {
  server: 'http://chorus.test/api/v1',
  account: ACCOUNT,
  caps: ['ident4'],
  readOnly: null,
  writable: true,
  statedCaps: ['ident4'],
  acknowledges: (cap: string) => cap === 'ident4',
  mayWrite: (cap: string) => cap === 'ident4',
};

function baseProjection(exclusions: Record<string, unknown> = {}): Projection {
  const pref: Record<string, unknown> = {};
  for (const [id, value] of Object.entries(exclusions)) pref[`${ACCOUNT}||${CHAT_EXCLUDE}${id}`] = row({ value });
  return {
    rows: {
      member: {
        a: row({ name: 'Ash' }),
        b: row({ name: 'Kai' }),
        c: row({ name: 'Lune' }),
        luna: row({ name: 'Luna' }),
        gone: row({ name: 'Gone', deleted_at: 1 }),
        old: row({ name: 'Old', archived_at: 2 }),
      },
      space: { s: row({ kind: 'internal', name: 'Home', owner_account_id: ACCOUNT }) },
      channel: { ch: row({ space_id: 's', kind: 'text', name: 'general' }) },
      message: {},
      pref,
    },
    sets: {},
    fronts: {},
    opaque: 0,
  } as unknown as Projection;
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe('chat exclusion prefs and editor model', () => {
  it('reads account/thread prefs with pending precedence, null reset and malformed values ignored', () => {
    const p = baseProjection();
    type PrefRow = { exists?: boolean; fields: Record<string, unknown> };
    const pref: Record<string, PrefRow> = {
      [`${ACCOUNT}||${CHAT_EXCLUDE}ch`]: row({ value: ['a', 'b', 'a', '', 7] }),
      [`||${CHAT_EXCLUDE}ch`]: row({ value: null }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}other`]: row({ value: ['b'] }),
      [`other||${CHAT_EXCLUDE}ch`]: row({ value: ['a'] }),
      [`${ACCOUNT}|phone|${CHAT_EXCLUDE}ch`]: row({ value: ['a'] }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}`]: row({ value: ['a'] }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}bad`]: row({ value: 'a' }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}mixed`]: row({ value: ['a', 7] }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}empty`]: row({ value: [] }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}removed`]: { exists: false, fields: { value: ['a'] } },
    };
    p.rows.pref = pref as never;
    const parsed = chatExclusions(pref, ACCOUNT);
    expect(parsed.get('ch')).toBeNull();
    expect(parsed.get('other')).toEqual(['b']);
    expect(parsed.get('bad')).toBeNull();
    expect(parsed.get('mixed')).toBeNull();
    expect(parsed.get('empty')).toEqual([]);
    expect(parsed.has('')).toBe(false);
    expect(parsed.has('removed')).toBe(false);
    expect(exclusionSelection(p, ACCOUNT, 'ch')).toEqual([]);
    expect(exclusionSelection(p, ACCOUNT, 'other')).toEqual(['b']);
    expect(exclusionSelection(p, ACCOUNT, 'missing')).toEqual([]);
  });

  it('writes an id list or the documented null reset, never []', () => {
    expect(exclusionKey('ch')).toBe('chat_exclude:ch');
    expect(exclusionValue([])).toBeNull();
    expect(exclusionValue([''])).toBeNull();
    expect(exclusionValue(['a', 'b', 'a', ''])).toEqual(['a', 'b']);
    expect(exclusionPayload('ch', ['a'])).toEqual({ device: '', key: 'chat_exclude:ch', value: ['a'] });
    expect(exclusionPayload('ch', [])).toEqual({ device: '', key: 'chat_exclude:ch', value: null });
  });

  it('offers active own members and keeps archived/deleted selected ids removable quietly', () => {
    const p = baseProjection({ ch: ['a', 'old', 'gone', 'missing'] });
    const choices = exclusionChoices(p, ACCOUNT, 'ch');
    expect(choices.find((c) => c.id === 'a')).toMatchObject({ name: 'Ash', selected: true, archived: false, deleted: false });
    expect(choices.find((c) => c.id === 'b')).toMatchObject({ name: 'Kai', selected: false });
    expect(choices.find((c) => c.id === 'old')).toMatchObject({ name: 'Old', selected: true, archived: true, deleted: false });
    expect(choices.find((c) => c.id === 'gone')).toMatchObject({ name: 'Removed member', selected: true, deleted: true });
    expect(choices.find((c) => c.id === 'missing')).toMatchObject({ name: 'Removed member', selected: true, deleted: true });
    expect(choices.some((c) => c.name === 'Gone')).toBe(false);
  });

  it('uses exact helper copy for internal and DM/shared spaces', () => {
    expect(exclusionCopy('internal')).toBe(EXCLUSION_COPY.internal);
    expect(exclusionCopy('internal')).toBe('Hides this chat from your lists while any excluded member is here.');
    for (const kind of ['dm', 'shared', undefined]) {
      expect(exclusionCopy(kind)).toBe("Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list.");
    }
  });

  it('renders the exact inseparable and inherited thread notes', () => {
    const nameOf = (id: string) => ({ lune: 'Lune', luna: 'Luna' } as Record<string, string>)[id] ?? id;
    const inseparable = { lune: ['lune', 'luna'], luna: ['lune', 'luna'] };
    expect(exclusionNotes({ selected: ['lune'], nameOf, inseparable })).toEqual([
      'Also excludes Luna (excluded together with Lune).',
    ]);
    expect(exclusionNotes({ selected: ['lune', 'luna'], nameOf, inseparable })).toEqual([]);
    expect(exclusionNotes({
      selected: ['lune'],
      nameOf,
      inseparable,
      inherited: { parentName: 'general', names: ['Kai', 'Luna'] },
    })).toEqual([
      'Also excludes Luna (excluded together with Lune).',
      'Also inherits exclusions from #general: Kai and Luna.',
    ]);
  });

  it('reads inherited exclusions from the parent chain through lineage', () => {
    const p = baseProjection();
    p.rows.channel.parent = row({ space_id: 's', kind: 'text', name: 'general' });
    p.rows.channel.mid = row({ space_id: 's', kind: 'thread', name: 'night', parent_message_id: 'm1' });
    p.rows.channel.leaf = row({ space_id: 's', kind: 'thread', name: 'deep', parent_message_id: 'm2' });
    p.rows.message.m1 = row({ channel_id: 'parent', text: 'a', occurred_at: 1 });
    p.rows.message.m2 = row({ channel_id: 'mid', text: 'b', occurred_at: 2 });
    p.rows.pref = {
      [`${ACCOUNT}||${CHAT_EXCLUDE}parent`]: row({ value: ['a'] }),
      [`${ACCOUNT}||${CHAT_EXCLUDE}mid`]: row({ value: ['b'] }),
    };
    expect(inheritedExclusions(p, ACCOUNT, 'leaf', null)).toEqual({ parentName: 'night', names: ['Ash', 'Kai'] });
    expect(inheritedExclusions(p, ACCOUNT, 'parent', null)).toBeNull();
  });

  it('gates writer actions on mayWriteCapability, never acknowledgement alone, with action-time recheck', () => {
    expect(canWriteExclusions({})).toBe(false);
    // acknowledgement is server support only, never permission
    expect(canWriteExclusions({ acknowledges: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'offline', acknowledges: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'signed-out', mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'no-device', mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', readOnly: true, mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', readOnly: 'suspended', mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', signedOut: { at: null }, mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', device: { signed_out: { at: null } }, mayWriteCapability: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', mayWriteCapability: () => false, acknowledges: () => true })).toBe(false);
    expect(canWriteExclusions({ status: 'live', mayWriteCapability: () => true, acknowledges: () => false })).toBe(true);
    expect(canWriteExclusions({ status: 'offline', mayWriteCapability: () => true })).toBe(true);

    // Even a previously writable snapshot cannot replace the current client gate.
    const stale = { status: 'offline', device: { account_id: ACCOUNT }, capabilityState: coherentSnapshot };
    expect(canWriteExclusions(stale)).toBe(false);
    expect(canWriteExclusions({ status: 'live', readOnly: 'suspended', acknowledges: () => true })).toBe(false);

    let allowed = false;
    const create = vi.fn();
    const target = {
      accountScope: 'account:acct',
      acknowledges: () => true,
      mayWriteCapability: () => allowed,
      create,
    } satisfies PrefWriter;
    expect(saveExclusions(target, 'ch', ['a'])).toBe(false);
    expect(create).not.toHaveBeenCalled();
    allowed = true;
    expect(saveExclusions(target, 'ch', ['a'])).toBe(true);
    expect(create).toHaveBeenLastCalledWith('pref.set', 'account:acct', null, { device: '', key: 'chat_exclude:ch', value: ['a'] });
    expect(saveExclusions(target, 'ch', [])).toBe(true);
    expect(create).toHaveBeenLastCalledWith('pref.set', 'account:acct', null, { device: '', key: 'chat_exclude:ch', value: null });
    allowed = false; // suspended or read-only welcome since the user opened the editor: action-time recheck refuses
    expect(saveExclusions(target, 'ch', ['b'])).toBe(false);
    expect(create).toHaveBeenCalledTimes(2);
    expect(saveExclusions(target, '', ['a'])).toBe(false);

    const snapCreate = vi.fn();
    const snapTarget = { ...stale, accountScope: 'account:acct', create: snapCreate } satisfies PrefWriter;
    expect(saveExclusions(snapTarget, 'ch', ['a'])).toBe(false);
    expect(snapCreate).not.toHaveBeenCalled();
  });

  it('renders Chat info > Advanced > Exclude members with quiet disabled/ack states', () => {
    const cap = sync as unknown as Record<string, unknown>;
    const saved = {
      acknowledges: Object.getOwnPropertyDescriptor(cap, 'acknowledges'),
      mayWriteCapability: Object.getOwnPropertyDescriptor(cap, 'mayWriteCapability'),
      device: Object.getOwnPropertyDescriptor(cap, 'device'),
      status: sync.status,
    };
    const restore = (key: string, desc?: PropertyDescriptor) => {
      if (desc) Object.defineProperty(cap, key, desc);
      else delete cap[key];
    };
    try {
      Object.assign(sync, { device: { account_id: ACCOUNT }, status: 'offline' });
      const setWriter = (allowed: boolean) => {
        Object.defineProperty(cap, 'mayWriteCapability', { configurable: true, writable: true, value: () => allowed });
        // Even a true server acknowledgement must not enable presentation on its own.
        Object.defineProperty(cap, 'acknowledges', { configurable: true, writable: true, value: () => true });
      };
      const p = baseProjection({ ch: ['b'] });
      const channel = { id: 'ch', space_id: 's', kind: 'text' as const, name: 'general', archived: false };
      setWriter(false);
      const off = render(ChatExclusions, { props: { projection: p, channel, space: { id: 's', kind: 'internal' as const, name: 'Home' } } }).body;
      expect(off).toContain('Advanced');
      expect(off).toContain('Exclude members');
      expect(off).toContain(EXCLUSION_COPY.internal);
      expect(off).toMatch(/<input[^>]*\bdisabled\b/);
      expect(off).toContain('Kai');
      setWriter(true);
      const on = render(ChatExclusions, { props: { projection: p, channel, space: { id: 's', kind: 'internal' as const, name: 'Home' } } }).body;
      expect(on).not.toMatch(/<input[^>]*\bdisabled\b/);
      const dm = render(ChatExclusions, { props: { projection: p, channel, space: { id: 's', kind: 'dm' as const, name: 'Home' } } }).body;
      expect(dm).toContain(EXCLUSION_COPY.dmShared);
    } finally {
      restore('acknowledges', saved.acknowledges);
      restore('mayWriteCapability', saved.mayWriteCapability);
      restore('device', saved.device);
      sync.status = saved.status;
    }
  });
});
