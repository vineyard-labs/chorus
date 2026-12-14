import { readFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { Lineage } from './lineage';
import { ARCHIVED, byActivity, chatPrefs, jumpBack, pushJump, stillArchived, chatTime, dayLabel, folderOf, frontEvents, HIDDEN, HIDE_PRIVATE, hideSpoilers, isPrivate, movePin, orderChats, PINS, previewOf, privateVisible, togglePin, dmFace, groupsInto, isSpaceEntry, withSpaces } from './chat-list';
import type { ChannelRow, MessageRow, SpaceRow } from './data';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const space = (kind: SpaceRow['kind']): SpaceRow => ({ id: kind, kind, name: kind });
const channel = (kind: ChannelRow['kind'] = 'text'): ChannelRow => ({ id: 'c', space_id: 's', kind, name: 'general', archived: false });
const message = (over: Partial<MessageRow> = {}): MessageRow => ({
  id: 'm', channel_id: 'c', authors: ['a'], text: 'hello', entities: [], segments: [], occurred_at: 0,
  sent_offline: false, edited: false, deleted: false, pinned: false, attachments: [], ...over,
});

describe('chat list', () => {
  it('sorts chats into folders like Android', () => {
    expect(folderOf(channel(), space('internal'))).toBe('internal');
    expect(folderOf(channel('member_dm'), space('internal'))).toBe('direct');
    expect(folderOf(channel(), space('dm'))).toBe('direct');
    expect(folderOf(channel(), space('shared'))).toBe('shared');
  });

  it('times read as a clock today, a weekday this week, then a date', () => {
    const now = new Date(2026, 9, 31, 12, 0).getTime();
    expect(chatTime(new Date(2026, 9, 31, 9, 5).getTime(), now, 'en-GB')).toBe('09:05');
    expect(chatTime(new Date(2026, 9, 27, 9, 5).getTime(), now, 'en-GB')).toBe('Tue');
    expect(chatTime(new Date(2026, 9, 3, 9, 5).getTime(), now, 'en-GB')).toBe('3 Oct');
    expect(dayLabel(new Date(2026, 9, 31, 1).getTime(), now, 'en-GB')).toBe('Today');
    expect(dayLabel(new Date(2026, 9, 30, 23).getTime(), now, 'en-GB')).toBe('Yesterday');
    expect(dayLabel(new Date(2025, 0, 2).getTime(), now, 'en-GB')).toBe('2 January 2025');
  });

  it('previews say who wrote last and never give away a warning or spoiler', () => {
    const nameOf = (id: string) => ({ a: 'Amarynthe', n: 'Nairon' })[id] ?? '?';
    expect(previewOf(message({ text: 'Keys are\nby the door.' }), nameOf)).toEqual({ who: 'Amarynthe', text: 'Keys are by the door.' });
    expect(previewOf(message({ cw: 'rough night' }), nameOf).text).toBe('Content warning: rough night');
    expect(previewOf(message({ text: 'a big secret', entities: [{ type: 'spoiler', offset: 2, length: 3 }] }), nameOf).text).toBe('a ••• secret');
    expect(previewOf(message({ text: '', attachments: [{ id: 'x', blob_hash: 'h', filename: 'p.png', mime: 'image/png', size: 1, alt_text: '', is_spoiler: false }] }), nameOf).text).toBe('Photo');
    expect(previewOf(undefined, nameOf)).toEqual({ who: null, text: 'No messages yet' });
    expect(previewOf(message(), nameOf, false).who).toBeNull();
    expect(hideSpoilers('ab cd', [{ type: 'spoiler', offset: 0, length: 5 }])).toBe('•• ••');
  });

  it('newest activity first, quiet chats by title', () => {
    expect(byActivity([{ at: 0, title: 'b' }, { at: 5, title: 'z' }, { at: 0, title: 'a' }]).map((r) => r.title)).toEqual(['z', 'a', 'b']);
  });

  it('front changes inside the shown stretch read as one line per switch', () => {
    const iv = (id: string, level: string, start: number) => ({ subject_type: 'member', subject_id: id, level, is_primary: false, start_at: start, end_at: null });
    const names: Record<string, string> = { f: 'Foxglove', a: 'Amarynthe', n: 'Nairon' };
    const layers: Record<string, string> = { front: 'Fronting', cocon: 'Co-conscious', l1: 'Steering' };
    const events = frontEvents([iv('f', 'front', 50), iv('a', 'front', 50), iv('n', 'cocon', 60), iv('f', 'l1', 70), iv('n', 'front', 5), iv('x', 'front', 80)],
      10, 100, (_, id) => names[id], (l) => layers[l]);
    expect(events).toEqual([
      { at: 50, text: 'Foxglove & Amarynthe started fronting' },
      { at: 60, text: 'Nairon became co-conscious' },
      { at: 70, text: 'Foxglove started steering' },
    ]);
  });
});

describe('the reply jump trail (D-112)', () => {
  it('retraces reply jumps one at a time, then the latest', () => {
    let trail = pushJump([], 'm9', 'm5');
    trail = pushJump(trail, 'm5', 'm2');
    expect(trail).toEqual(['m9', 'm5']);
    const present = (id: string) => ['m2', 'm5', 'm9'].includes(id);
    const first = jumpBack(trail, present)!;
    expect(first.id).toBe('m5');
    const second = jumpBack(first.rest, present)!;
    expect(second.id).toBe('m9');
    expect(jumpBack(second.rest, present)).toBeNull();
    expect(pushJump(['m9', 'm5'], 'm9', 'm1')).toEqual(['m5', 'm9']);
    expect(pushJump(['m9'], undefined, 'm1')).toEqual(['m9']);
    expect(jumpBack(['m9', 'gone'], present)!.id).toBe('m9');
  });
});

describe('pins, private chats and cleared chats (D-097)', () => {
  it('reads the prefs, pending first', () => {
    const p = chatPrefs({
      [`a||${PINS}`]: { fields: { value: ['c1', 'c2'] } },
      [`a||${HIDDEN}c3`]: { fields: { value: 100 } },
      [`||${HIDDEN}c3`]: { fields: { value: 200 } },
      [`||${HIDE_PRIVATE}`]: { fields: { value: false } },
      [`other||${HIDDEN}c4`]: { fields: { value: 5 } },
    }, 'a');
    expect(p.pins).toEqual(['c1', 'c2']);
    expect(p.hidePrivate).toBe(false);
    expect([...p.hidden]).toEqual([['c3', 200]]);
    expect(chatPrefs({}, 'a').hidePrivate).toBe(true);
  });
  it('keeps a chat archived until something newer arrives (D-111)', () => {
    const p = chatPrefs({
      [`a||${ARCHIVED}c1`]: { fields: { value: 100 } },
      [`a||${ARCHIVED}c2`]: { fields: { value: 200 } },
      [`||${ARCHIVED}c2`]: { fields: { value: null } },
    }, 'a');
    expect([...p.archived]).toEqual([['c1', 100]]);
    expect(stillArchived(100, 100)).toBe(true);
    expect(stillArchived(100, undefined)).toBe(true);
    expect(stillArchived(100, 101)).toBe(false);
    expect(stillArchived(undefined, 5)).toBe(false);
  });
  it("shows members' private chats only while one of them is here", () => {
    const home = { kind: 'internal' };
    const dm = { kind: 'member_dm', member_ids: ['kai', 'rin'] };
    const f = (id: string, level = 'front') => [{ subject_type: 'member', subject_id: id, level }];
    expect(privateVisible(dm, home, f('june'), null, true)).toBe(false);
    expect(privateVisible(dm, home, f('rin'), null, true)).toBe(true);
    expect(privateVisible(dm, home, f('kai', 'cocon'), null, true)).toBe(true);
    expect(privateVisible(dm, home, f('kai', 'present'), null, true)).toBe(false);
    expect(privateVisible(dm, home, f('june'), 'kai', true)).toBe(true);
    expect(privateVisible(dm, home, [], null, false)).toBe(true);
    expect(privateVisible({ kind: 'text' }, home, [], null, true)).toBe(true);
    expect(isPrivate({ kind: 'text', member_ids: ['kai'] }, { kind: 'shared' })).toBe(false);
  });
  it('shows a private chat in a DM only while our member in it is here as switched (D-098)', () => {
    const dm = { kind: 'dm' };
    const chat = { kind: 'member_dm', member_ids: ['kai', 'robin'] };
    const own = (id: string) => id === 'kai' || id === 'june';
    const f = (id: string, level = 'front') => [{ subject_type: 'member', subject_id: id, level }];
    expect(privateVisible(chat, dm, f('june'), null, true, own)).toBe(false);
    expect(privateVisible(chat, dm, f('kai'), null, true, own)).toBe(true);
    expect(privateVisible(chat, dm, f('kai', 'cocon'), null, true, own)).toBe(true);
    // not by "Read as", not with hiding turned off, not through a fronting subsystem (display only)
    expect(privateVisible(chat, dm, f('june'), 'kai', true, own)).toBe(false);
    expect(privateVisible(chat, dm, f('june'), null, false, own)).toBe(false);
    expect(privateVisible(chat, dm, f('kai'), null, true, own, f('june'))).toBe(false);
    // the other side (nobody of ours listed) sees it as any DM
    expect(privateVisible(chat, dm, [], null, true, (id) => id === 'robin-self')).toBe(true);
    expect(privateVisible({ kind: 'text' }, dm, [], null, true, own)).toBe(true);
  });
  it('puts pins first in their order, then by activity', () => {
    const rows = [{ id: 'a', at: 10, title: 'a' }, { id: 'b', at: 50, title: 'b' }, { id: 'c', at: 30, title: 'c' }, { id: 'd', at: 40, title: 'd' }];
    expect(orderChats(rows, ['c', 'a']).map((r) => r.id)).toEqual(['c', 'a', 'b', 'd']);
    expect(togglePin(['a'], 'c')).toEqual(['a', 'c']);
    expect(togglePin(['a', 'c'], 'a')).toEqual(['c']);
    expect(movePin(['a', 'b', 'c'], 'c', 'a')).toEqual(['c', 'a', 'b']);
    expect(movePin(['a', 'b', 'c'], 'a', 'c')).toEqual(['b', 'c', 'a']);
  });

  it("shows a DM as the person's own member, else the account's picture, else nothing", () => {
    const card = (id: string, account: string, avatar?: string) =>
      ({ id, account_id: account, name: id, color: '#A09184', sigils: [], proxy_tags: [], avatar_blob: avatar, archived: false, deleted: false });
    const dm = (kind: string, avatar?: string) => ({ accounts: [{ id: 'me', handle: null, display_name: null, kind: 'system' },
      { id: 'them', handle: 'june', display_name: null, kind, avatar_blob: avatar }] });
    expect(dmFace(dm('person'), 'me', [card('x', 'other', 'no'), card('june', 'them', 'pic')])?.avatar_blob).toBe('pic');
    expect(dmFace(dm('system', 'sys'), 'me', [card('kai', 'them', 'kai')])?.avatar_blob).toBe('sys');
    expect(dmFace(dm('system'), 'me', [card('kai', 'them', 'kai')])).toBeUndefined();
    expect(dmFace(dm('person'), 'me', [])).toBeUndefined();
    expect(dmFace(undefined, 'me', [])).toBeUndefined();
  });
});

describe('spaces as one entry, like Telegram forums (owner, 2026-11-06)', () => {
  const row = (id: string, at: number, unread = 0, muted = false, pinned = false) => ({ id, at, title: id, unread, muted, pinned });
  it('folds a shared space with several channels, never our own space or a DM', () => {
    expect(groupsInto({ kind: 'shared' }, 2)).toBe(true);
    expect(groupsInto({ kind: 'shared' }, 1)).toBe(false);
    expect(groupsInto({ kind: 'internal' }, 9)).toBe(false);
    expect(groupsInto({ kind: 'dm' }, 3)).toBe(false);
    expect(groupsInto(undefined, 3)).toBe(false);
  });
  it('sums unread, is muted only when every channel is, and keeps its channels newest first', () => {
    const club = { id: 'club', name: 'Book club' };
    const rows = [row('general', 5), row('a', 10, 2, true), row('b', 30, 1, false, true), row('c', 20, 0, true)];
    const out = withSpaces(rows, (r) => (r.id === 'general' ? null : club));
    expect(out.map((e) => e.id)).toEqual(['general', 'space:club']);
    const e = out[1];
    if (!isSpaceEntry(e)) throw new Error('expected the space');
    expect(e).toMatchObject({ title: 'Book club', at: 30, unread: 3, muted: false, pinned: true, ids: ['a', 'b', 'c'] });
    expect(e.rows.map((r) => r.id)).toEqual(['b', 'c', 'a']);
    expect(isSpaceEntry(out[0])).toBe(false);
    const quiet = withSpaces([row('x', 1, 0, true), row('y', 2, 0, true)], () => club)[0];
    expect(isSpaceEntry(quiet) && quiet.muted).toBe(true);
  });
  it('places a space by its newest chat, or where its first pinned channel is', () => {
    const club = withSpaces([row('a', 50), row('b', 10)], () => ({ id: 'club', name: 'Club' }))[0] as { id: string; at: number; title: string; ids: string[] };
    const rows = [row('x', 40), club, row('y', 60)];
    expect(orderChats(rows, []).map((r) => r.id)).toEqual(['y', 'space:club', 'x']);
    expect(orderChats(rows, ['x', 'b']).map((r) => r.id)).toEqual(['x', 'space:club', 'y']);
  });
  it('resolves Current lineage for kept DMs, ended chats, and swaps', () => {
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
    const proj = {
      opaque: 0, fronts: {},
      rows: {
        remap: {
          r1: row({ id: 'r1', account_id: 'acct', effective_at: 100, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000001-0000-00000001' }),
        },
        remap_entry: {
          'r1|e1': row({ remap_id: 'r1', entry_id: 'e1', position: 0, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
          'r1|e2': row({ remap_id: 'r1', entry_id: 'e2', position: 1, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' }),
          'r1|e3': row({ remap_id: 'r1', entry_id: 'e3', position: 2, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
          'r1|e4': row({ remap_id: 'r1', entry_id: 'e4', position: 3, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        },
        remap_member: {
          'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: 'wren', position: 0 }),
          'r1|e1|t0': row({ remap_id: 'r1', entry_id: 'e1', side: 'to', member_id: 'ember', position: 0 }),
          'r1|e2|f0': row({ remap_id: 'r1', entry_id: 'e2', side: 'from', member_id: 'gone', position: 0 }),
          'r1|e3|f0': row({ remap_id: 'r1', entry_id: 'e3', side: 'from', member_id: 'swA', position: 0 }),
          'r1|e3|t0': row({ remap_id: 'r1', entry_id: 'e3', side: 'to', member_id: 'swB', position: 0 }),
          'r1|e4|f0': row({ remap_id: 'r1', entry_id: 'e4', side: 'from', member_id: 'swB', position: 0 }),
          'r1|e4|t0': row({ remap_id: 'r1', entry_id: 'e4', side: 'to', member_id: 'swA', position: 0 }),
        },
      },
    } as unknown as Projection;
    const lineage = new Lineage(proj, 'acct', 150);
    const dmSpace = space('dm'), homeSpace = space('internal');
    const own = (id: string) => ['wren', 'ember', 'gone', 'swA', 'swB'].includes(id);
    const f = (id: string) => [{ subject_type: 'member', subject_id: id, level: 'front', is_primary: true }];
    const inside = (ids: string[]) => lineage.currentIds(ids);

    expect(privateVisible({ kind: 'member_dm', member_ids: ['wren'] }, dmSpace, f('ember'), null, true, own, f('ember'), inside, lineage)).toBe(true);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['wren'] }, dmSpace, f('wren'), null, true, own, f('wren'), inside, lineage)).toBe(true);
    // Ended chat hides even when hidePrivate is false or reader is set
    expect(privateVisible({ kind: 'member_dm', member_ids: ['gone'] }, dmSpace, f('ember'), 'gone', false, own, f('ember'), inside, lineage)).toBe(false);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['gone'] }, homeSpace, f('ember'), 'gone', false, own, f('ember'), inside, lineage)).toBe(false);
    // Swap (swA -> swB, swB -> swA): each side resolves once without swapping back
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swA'] }, dmSpace, f('swA'), null, true, own, f('swA'), inside, lineage)).toBe(true);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swA'] }, dmSpace, f('swB'), null, true, own, f('swB'), inside, lineage)).toBe(false);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swB'] }, dmSpace, f('swB'), null, true, own, f('swB'), inside, lineage)).toBe(true);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swB'] }, dmSpace, f('swA'), null, true, own, f('swA'), inside, lineage)).toBe(false);

    // Astra H1: Read as compares selected live ID directly without mapping twice on swapped internal chats
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swA'] }, homeSpace, f('ember'), 'swB', true, own, f('ember'), inside, lineage)).toBe(true);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swA'] }, homeSpace, f('ember'), 'swA', true, own, f('ember'), inside, lineage)).toBe(false);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swB'] }, homeSpace, f('ember'), 'swA', true, own, f('ember'), inside, lineage)).toBe(true);
    expect(privateVisible({ kind: 'member_dm', member_ids: ['swB'] }, homeSpace, f('ember'), 'swB', true, own, f('ember'), inside, lineage)).toBe(false);
  });

  it('skips subsystem expansion without remaps when hidePrivate is off and expands at most once per row otherwise', () => {
    const home = { kind: 'internal' };
    const ch = { kind: 'member_dm', member_ids: ['kai'] };
    const front = [{ subject_type: 'member', subject_id: 'moss', level: 'front', is_primary: true }];
    let calls = 0;
    const counted = (ids: string[]) => { calls++; return ids; };
    const rows = Array.from({ length: 100 }, () => ch);

    for (const r of rows) privateVisible(r, home, front, null, false, undefined, front, counted, null);
    expect(calls).toBe(0);

    calls = 0;
    for (const r of rows) privateVisible(r, home, front, null, true, undefined, front, counted, null);
    expect(calls).toBe(100);
  });
});
