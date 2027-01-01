// A chat this account can't view any more (D-453), drawn by the real screens: its row in the chat list, the chat
// opened, and the count of what is unread. What happens on a press is in `lost-mounted.test.ts`.
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
import { chatTime } from '../chat-list';
import { unread as inboxUnread, type InboxItem } from '../inbox';
import { lostLine, opened, withLost, withoutLost } from '../lost-chats';
import { lost } from '../lost-state.svelte';
import type { LostChats, Projection } from '../sync/client';
import { ACCOUNT, signedIn, signedOut } from '../testing/status-line-fixture';
import Chat from './Chat.svelte';

vi.hoisted(() => Object.assign(globalThis, {
  location: { hash: '#/chat/den' },
  addEventListener: () => {},
  removeEventListener: () => {},
  document: { hidden: false, addEventListener: () => {}, removeEventListener: () => {} },
  window: { innerWidth: 1400, matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) },
  sessionStorage: { getItem: () => null, setItem: () => {} },
}));

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const SINCE = Date.now() - 2 * 86_400_000;
const LINE = `No longer available since ${chatTime(SINCE)}`;
const channel = (name: string, extra: Record<string, unknown> = {}) => row({ space_id: 'home', kind: 'text', name, ...extra });
const message = (id: string, chat: string, at: number) => [id, row({ channel_id: chat, account_id: 'them', authors: [], text: `words in ${chat}`, entities: [], segments: [], attachments: [], occurred_at: at })] as const;
const pref = (key: string, value: unknown) => [`${ACCOUNT}||${key}`, row({ value })] as const;

/** Two chats in our space; while `den` is lost, core has taken its rows and words out. */
function account(isLost: boolean, prefs: (readonly [string, unknown])[] = [], den: Record<string, unknown> = {}): Projection {
  return {
    opaque: 0, sets: {}, fronts: { [ACCOUNT]: { current: [], switches: [], intervals: [] } },
    rows: {
      system: { [ACCOUNT]: row({ name: 'Test System' }) },
      member: { kai: row({ name: 'Kai', color: '#C0694E', sigils: [], created_by_account_id: ACCOUNT }) },
      space: { home: row({ kind: 'internal', name: 'Home' }) },
      channel: { hall: channel('hall'), ...(isLost ? {} : { den: channel('den', den) }) },
      message: Object.fromEntries([message('m1', 'hall', 50), ...(isLost ? [] : [message('m2', 'den', 100)])]),
      pref: Object.fromEntries(prefs.map(([k, v]) => pref(k, v))),
    },
  } as unknown as Projection;
}
const gone = (den: Record<string, unknown> = {}, removed = {}): LostChats =>
  ({ since: { den: SINCE }, last: { den: 100 }, rows: { channel: { den: channel('den', den) }, space: {} }, removed });
const none: LostChats = { since: {}, last: {}, rows: { channel: {}, space: {} }, removed: {} };

function draw(p: Projection, view: LostChats, channelId?: string): string {
  lost.view = view;
  return render(Chat as never, { props: { projection: p, dark: false, channelId } } as never).body.replace(/<!--.*?-->/g, '');
}
/** Every row of the list: its title, its second line, its unread count, whether it is greyed. */
const rows = (body: string) => [...body.matchAll(/<a class="(row[^"]*)".*?<\/a>/gs)].map(([html, cls]) => ({
  title: /class="title[^"]*">([^<]*)/.exec(html)![1], text: /class="text[^"]*">([^<]*)/.exec(html)![1],
  badge: /class="badge[^"]*">([^<]*)/.exec(html)?.[1], grey: /\blost\b/.test(cls),
}));

beforeAll(async () => loadCore(readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
beforeEach(() => {
  signedIn();
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
});
afterEach(() => {
  lost.view = none;
  signedOut();
  vi.unstubAllGlobals();
});

describe('in the chat list', () => {
  it('stays in its place, greyed, and says since when; its badge goes', () => {
    const before = rows(draw(account(false), none, 'hall'));
    expect(before).toEqual([{ title: 'den', text: 'words in den', badge: '1', grey: false }, { title: 'hall', text: 'words in hall', badge: undefined, grey: false }]);
    expect(rows(draw(account(true), gone(), 'hall'))).toEqual([{ title: 'den', text: LINE, badge: undefined, grey: true }, before[1]]);
  });

  it('removed, it is not listed; given back, it is listed as it was', () => {
    expect(rows(draw(account(true), gone({}, { den: SINCE }), 'hall')).map((r) => r.title)).toEqual(['hall']);
    // removed for an earlier loss only
    expect(rows(draw(account(true), gone({}, { den: SINCE - 1 }), 'hall')).map((r) => r.title)).toEqual(['den', 'hall']);
    expect(rows(draw(account(false), { ...none, removed: { den: SINCE } }, 'hall'))[0]).toEqual({ title: 'den', text: 'words in den', badge: '1', grey: false });
  });

  it('follows the rules of any other chat: pinned, archived, cleared, private', () => {
    const titles = (prefs: [string, unknown][], den = {}) => rows(draw(account(true, prefs), gone(den), 'hall')).map((r) => r.title);
    expect(titles([['chat_pins', ['hall']]])).toEqual(['hall', 'den']);
    expect(titles([['chat_archived:den', 100]])).toEqual(['hall']);
    expect(titles([['chat_archived:den', 99]])).toEqual(['den', 'hall']); // something came after it was archived
    expect(titles([['chat_hidden:den', 100]])).toEqual(['hall']);
    // Kai's own, while Kai is not here (D-097)
    expect(titles([], { member_ids: ['kai'] })).toEqual(['hall']);
    expect(titles([['chat.hide_private', false]], { member_ids: ['kai'] })).toEqual(['den', 'hall']);
  });

  it('a chat this device cannot name, and a thread, have no row', () => {
    expect(rows(draw(account(true), { ...gone(), rows: none.rows }, 'hall')).map((r) => r.title)).toEqual(['hall']);
    expect(rows(draw(account(true), gone({ kind: 'thread' }), 'hall')).map((r) => r.title)).toEqual(['hall']);
  });
});

describe('opened', () => {
  const room = (body: string) => body.slice(body.indexOf('<section class="lost'));
  it('says since when, and has no message, composer, search or info', () => {
    // the same screen has all of them while the chat is ours
    const open = draw(account(false), none, 'den');
    for (const part of ['<textarea', 'class="composer', 'words in den', 'aria-label="Chat info"', 'aria-label="Send"']) expect(open).toContain(part);
    const body = draw(account(true), gone(), 'den');
    expect(room(body)).toContain(`<p role="status"`);
    expect(room(body)).toContain(LINE);
    expect(room(body)).toMatch(/<h1[^>]*># den<\/h1>/);
    for (const part of ['<textarea', 'class="composer', 'contenteditable', 'aria-label="Chat info"', 'aria-label="Send"', 'aria-label="Attach"', 'aria-label="Search this chat"']) expect(body).not.toContain(part);
    expect(room(body)).not.toContain('words in');
    // its row is the open one
    expect(body).toMatch(/<a class="row[^"]*\bon\b[^"]*"[^>]*href="#\/chat\/den"/);
  });

  it('a space opened by its id whose chats are all lost is its lost chat, never another space\'s', () => {
    const view = gone({ space_id: 'club' });
    view.rows.space = { club: row({ kind: 'shared', name: 'Club' }) } as never;
    const body = draw(account(true), view, 'space:club');
    expect(room(body)).toContain(LINE);
    expect(body).not.toContain('<textarea');
  });

  it('is headed as its row: by the space\'s name where it is the only chat there', () => {
    const club = (chats: Record<string, string>): LostChats => ({
      ...gone(), since: Object.fromEntries(Object.keys(chats).map((id) => [id, SINCE])),
      rows: { channel: Object.fromEntries(Object.entries(chats).map(([id, name]) => [id, channel(name, { space_id: 'club' })])), space: { club: row({ kind: 'shared', name: 'Club' }) } } as never,
    });
    const head = (view: LostChats) => /<h1[^>]*>([^<]*)<\/h1>/.exec(room(draw(account(true), view, 'den')))![1];
    expect(head(club({ den: 'general' }))).toBe('Club');
    expect(head(club({ den: 'general', art: 'art' }))).toBe('# general');
  });

  it('one this device cannot name says so too, and no other chat opens in its place', () => {
    const body = draw(account(true), { ...gone(), rows: none.rows }, 'den');
    expect(room(body)).toMatch(/<h1[^>]*>Chat<\/h1>/);
    expect(room(body)).toContain(LINE);
    for (const part of ['<textarea', 'class="composer', 'aria-label="Send"', 'Remove from list', 'aria-label="Chat info"']) expect(body).not.toContain(part);
    expect(body).not.toMatch(/<a class="row[^"]*\bon\b/);
  });

  it('given back, it is held until it is here, named or not', () => {
    for (const view of [gone(), { ...gone(), rows: none.rows }]) {
      const was = opened(account(true), view, 'den')!;
      expect([was.id, was.since, was.channel?.name]).toEqual(['den', SINCE, Object.keys(view.rows.channel).length ? 'den' : undefined]);
      const held = opened(account(true), none, 'den', was)!;
      expect(held).toEqual({ ...was, back: true });
      expect(opened(account(true), none, 'den', held)).toEqual(held);
      expect(opened(account(false), none, 'den', held)).toBeUndefined();
      expect(opened(account(true), none, 'hall', held)).toBeUndefined(); // somebody opened another one
      expect(opened(account(true), none, undefined, held)).toBeUndefined();
    }
    const club = gone({ space_id: 'club' });
    const whole = opened(account(true), club, 'space:club')!;
    expect([whole.id, opened(account(true), none, 'space:club', whole)]).toEqual(['den', { ...whole, back: true }]);
    expect(opened(account(true), gone(), 'space:home')).toBeUndefined(); // it opens the chat that is left
  });

  it('offers to take it off the list only while it is on it', () => {
    expect(room(draw(account(true), gone(), 'den'))).toContain('Remove from list');
    const off = room(draw(account(true), gone({}, { den: SINCE }), 'den'));
    expect(off).toContain(LINE);
    expect(off).not.toContain('Remove from list');
    expect(room(draw(account(true), gone({ kind: 'thread' }), 'den'))).not.toContain('Remove from list');
  });

  it("keeps the name of a member's private chat to itself while they are away", () => {
    const body = draw(account(true), gone({ member_ids: ['kai'] }), 'den');
    expect(body).toContain('Private chat');
    expect(body).not.toMatch(/>(# )?den</);
  });
});

it('what the server told of it before is neither listed nor counted', () => {
  const item = (id: string, channelId: string | null): InboxItem => ({ id, kind: 'mention', category: 'mentions', shows: 'mentions', at: 10, actor: null, title: id, channelId });
  const items = [item('a', 'den'), item('b', 'hall'), item('c', null)];
  const count = (view: LostChats) => inboxUnread(withoutLost(items, view), { until: 0, ids: [] }, {});
  expect([count(none), count(gone()), count({ ...gone(), rows: none.rows })]).toEqual([3, 2, 2]);
});

it('the lists read one merged projection for as long as nothing changes', () => {
  const p = account(true), view = gone();
  expect(withLost(p, none)).toBe(p);
  expect(withLost(p, view)).toBe(withLost(p, view));
  const next = { ...p };
  expect(withLost(next, view).rows.channel).toBe(withLost(p, view).rows.channel);
  expect(lostLine(SINCE, SINCE)).toMatch(/^No longer available since \d/);
});
