import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
import { latestEditableMessage } from '../chat-visible';
import { COMPOSER_CLOSED, lineageOf, nextClosedAnnouncement, type ClosedAnnouncementState } from '../lineage';
import { sync } from '../sync/client';
import { ACCOUNT, signedIn, signedOut } from '../testing/status-line-fixture';
import type { Projection } from '../sync/client';
import Chat from './Chat.svelte';

vi.hoisted(() => Object.assign(globalThis, {
  location: { hash: '#/chat/ch1' },
  addEventListener: () => {},
  removeEventListener: () => {},
  document: { hidden: false, addEventListener: () => {}, removeEventListener: () => {} },
  window: { innerWidth: 1400, matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) },
  sessionStorage: { getItem: () => null, setItem: () => {} },
}));

const row = (fields: Record<string, unknown>) => ({ exists: true, fields, clocks: {} });

function closedProjection(memberIds: string[], opts: { reversed?: boolean; hideMembers?: boolean; spaceKind?: 'dm' | 'internal'; remapId?: string; maintainer?: string; here?: string } = {}): Projection {
  const rid = opts.remapId ?? 'r_end';
  const spaceKind = opts.spaceKind ?? 'dm';
  const entries: Record<string, ReturnType<typeof row>> = {};
  const membersSide: Record<string, ReturnType<typeof row>> = {};
  memberIds.forEach((id, i) => {
    entries[`${rid}|e${i}`] = row({ remap_id: rid, entry_id: `e${i}`, position: i, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' });
    membersSide[`${rid}|e${i}|f0`] = row({ remap_id: rid, entry_id: `e${i}`, side: 'from', member_id: id, position: 0 });
  });
  return {
    opaque: 1,
    fronts: {
      [ACCOUNT]: {
        current: [{ subject_type: 'member', subject_id: opts.here ?? memberIds[0], level: 'front', is_primary: true }],
        switches: [],
        intervals: [],
      },
    },
    sets: {
      space_member: { [`dm1|${JSON.stringify({ account_id: ACCOUNT })}`]: true, ...(spaceKind === 'dm' ? { [`dm1|${JSON.stringify({ account_id: 'other_acct' })}`]: true } : {}) },
    },
    rows: {
      system: { [ACCOUNT]: row({ id: ACCOUNT, name: 'Test System' }) },
      member: {
        gone: row({ id: 'gone', account_id: ACCOUNT, name: 'Gone', color: '#C0694E', sigils: [], created_by_account_id: ACCOUNT }),
        ash: row({ id: 'ash', account_id: ACCOUNT, name: 'Ash', color: '#4E7EC0', sigils: [], created_by_account_id: ACCOUNT }),
        other: row({ id: 'other', account_id: 'other_acct', name: 'Robin', color: '#4E9A6F', sigils: [], created_by_account_id: 'other_acct' }),
      },
      space: { dm1: row({ id: 'dm1', kind: spaceKind, name: spaceKind === 'dm' ? 'Robin' : 'Home', owner_account_id: ACCOUNT }) },
      channel: {
        ch1: row({ id: 'ch1', space_id: 'dm1', kind: 'member_dm', name: 'Private', member_ids: memberIds, archived_at: null }),
      },
      message: {
        m1: row({
          id: 'm1', channel_id: 'ch1', account_id: 'other_acct', authors: ['other'],
          text: 'secret past text', entities: [], segments: [], occurred_at: 50,
          attachments: [],
        }),
      },
      pref: opts.hideMembers === false ? {} : {},
      remap: {
        [rid]: row({
          id: rid, account_id: ACCOUNT, effective_at: 100, until_at: null,
          scope: 'partial', root_id: null, maintainer_id: opts.maintainer ?? null, companion_ids: [],
          reversed_at: opts.reversed ? 200 : null, hlc: '000000000001-0000-00000001',
        }),
      },
      remap_entry: entries,
      remap_member: membersSide,
    },
  } as unknown as Projection;
}

beforeAll(async () => loadCore(readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
beforeEach(() => {
  signedIn();
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
});
afterEach(() => {
  signedOut();
  vi.unstubAllGlobals();
});

describe('closed_for_us chat notice, info line, and composer', () => {
  it('shows centred derived notice without live announcement on load, normal header subtitle, Chat info line without leaked tabs, and quiet composer', () => {
    const spy = vi.spyOn(sync, 'syncIssues').mockReturnValue([
      { id: 'i1', kind: 'message.send', message: 'Denied', payload: { channel_id: 'ch1', text: 'failed secret draft' } } as never,
    ]);
    try {
      const body = render(Chat as never, { props: { projection: closedProjection(['gone'], { remapId: 'r/end?1' }), dark: false, channelId: 'ch1' } } as never).body;
      expect(body).toMatch(/<div class="service closure[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r%2Fend%3F1"[^>]*>Gone is no longer present<\/a>/);
      expect(body).not.toContain('This chat is private');
      expect(body).not.toContain('Opens while its member is here');
      expect(body).toMatch(/<span class="sub[^"]*">Private chat · Direct message<\/span>/);
      expect(body).not.toContain('secret past text');
      expect(body).toMatch(/<p class="composer-closed[^"]*">You can(?:&#39;|'|’|&#x27;)t write here any more\.<\/p>/);
      expect(body).not.toContain('Nobody can speak here');
      expect(body).not.toContain('failed secret draft');
      expect(body).not.toMatch(/class="not-sent\b/);
      expect(body).not.toMatch(/<div class="composer\b/);
      expect(body).toContain('aria-label="Chat info"');
      expect(body).toMatch(/<p class="info-kind info-closed[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r%2Fend%3F1"[^>]*>Gone is no longer present<\/a>/);
      expect(body).not.toMatch(/class="info-tabs\b/);
      expect(body).not.toMatch(/class="service closure[^"]*"[^>]*role="status"|class="service closure[^"]*"[^>]*aria-live/);
      expect(body).not.toMatch(/class="composer-closed[^"]*"[^>]*role="status"|class="composer-closed[^"]*"[^>]*aria-live/);
    } finally {
      spy.mockRestore();
    }
  });

  it('uses plural phrasing when multiple kept members are no longer present and shows internal D-097 closed chats in Info only', () => {
    const dmBody = render(Chat as never, { props: { projection: closedProjection(['gone', 'ash']), dark: false, channelId: 'ch1' } } as never).body;
    expect(dmBody).toContain('>Gone and Ash are no longer present</a>');
    expect(dmBody).toMatch(/You can(?:&#39;|'|’|&#x27;)t write here any more\./);

    const internalBody = render(Chat as never, { props: { projection: closedProjection(['gone'], { spaceKind: 'internal' }), dark: false, channelId: 'ch1' } } as never).body;
    expect(internalBody).toContain('This chat is private');
    expect(internalBody).not.toMatch(/class="service closure\b/);
    expect(internalBody).not.toMatch(/class="composer-closed\b/);
    expect(internalBody).toMatch(/<p class="info-kind info-closed[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r_end"[^>]*>Gone is no longer present<\/a>/);
  });

  it('reopens chat and removes notice when ending remap is reversed', () => {
    const body = render(Chat as never, { props: { projection: closedProjection(['gone'], { reversed: true }), dark: false, channelId: 'ch1' } } as never).body;
    expect(body).not.toContain('is no longer present');
    expect(body).not.toContain('composer-closed');
    expect(body).toContain('secret past text');
    expect(body).toMatch(/<div class="composer\b/);
  });

  it('says in Chat info who keeps a chat open, and reads as theirs', () => {
    const draw = (p: Projection) => render(Chat as never, { props: { projection: p, dark: false, channelId: 'ch1' } } as never).body;
    for (const spaceKind of ['dm', 'internal'] as const) {
      const body = draw(closedProjection(['gone'], { maintainer: 'ash', here: 'ash', remapId: 'r/end', spaceKind }));
      expect(body).toMatch(/<p class="info-kind info-kept[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r%2Fend"[^>]*>Kept open by Ash after Gone(?:&#39;|')s remap\.<\/a>/);
      expect(body).toContain('secret past text');
      expect(body).toMatch(/<div class="composer\b/);
      expect(body).not.toContain('no longer present');
      expect(body).not.toContain('composer-closed');
    }
    const dm = draw(closedProjection(['gone'], { maintainer: 'ash', here: 'ash' }));
    expect(dm).toMatch(/<span class="sub[^"]*">Private · Ash<\/span>/);
    expect(dm).toContain('Private to Ash. It shows only');
    // the list of private chats beside it: whoever keeps it; a closed one isn't listed
    const inList = (body: string) => /Private chats<\/h3>.*?<span class="who[^"]*">(?:<!--[^>]*-->)*([^<]*)<\/span>/s.exec(body)?.[1];
    expect(inList(dm)).toBe('As Ash');
    expect(inList(draw(closedProjection(['gone'], { reversed: true })))).toBe('As Gone');
    expect(inList(draw(closedProjection(['gone'])))).toBeUndefined();
    // and the list of all chats
    const inChats = (body: string) => /<span class="whose[^"]*">• ([^<]*)<\/span>/.exec(body)?.[1];
    expect(inChats(dm)).toBe('Ash');
    expect(inChats(draw(closedProjection(['gone'], { reversed: true })))).toBe('Gone');
    // the other side keeps its own name
    const title = (body: string) => /<span class="title[^"]*">([^<]*)<\/span>/.exec(body)?.[1];
    expect(title(dm)).toBeTruthy();
    expect(title(dm)).toBe(title(draw(closedProjection(['gone'], { reversed: true }))));
    // nobody the chat is open for is here: not a word of whose it is
    const away = draw(closedProjection(['gone'], { maintainer: 'ash', here: 'other' }));
    expect(away).toContain('This chat is private');
    expect(away).not.toContain('Kept open by');
    // no maintainer, or one whose remap is reversed: no line
    for (const p of [closedProjection(['gone'], { here: 'ash' }), closedProjection(['ash'], { maintainer: 'gone', reversed: true })]) expect(draw(p)).not.toContain('Kept open by');
  });

  it('announces closed transition once while open, stays silent on initial load, refresh, or rename, and resets on reopen', () => {
    let state: ClosedAnnouncementState = { closedKey: null };
    // Initial load / refresh of an already-closed chat: silent
    const onLoad = nextClosedAnnouncement(state, 'ch1', 'r_end', 'Gone is no longer present');
    expect(onLoad.announce).toBe('');
    state = onLoad.state;
    // Member rename while closed: silent
    const onRenameClosed = nextClosedAnnouncement(state, 'ch1', 'r_end', 'Renamed is no longer present');
    expect(onRenameClosed.announce).toBe('');
    state = onRenameClosed.state;
    // Open chat transitioning to closed: announces once
    const open = nextClosedAnnouncement({ closedKey: null }, 'ch2', null, '');
    state = open.state;
    const transitioned = nextClosedAnnouncement(state, 'ch2', 'r_end', 'Gone is no longer present');
    expect(transitioned.announce).toBe('Gone is no longer present');
    state = transitioned.state;
    // Duplicate / rename after transition: silent
    expect(nextClosedAnnouncement(state, 'ch2', 'r_end', 'Renamed is no longer present').announce).toBe('');
    // Reopen and close again: announces again
    state = nextClosedAnnouncement(state, 'ch2', null, '').state;
    expect(nextClosedAnnouncement(state, 'ch2', 'r_end', 'Gone is no longer present').announce).toBe('Gone is no longer present');
    expect(COMPOSER_CLOSED).toBe("You can't write here any more.");
  });

  it('picks ArrowUp editable message using current writable membership across replacement and reversal', () => {
    const pOpen = closedProjection(['gone'], { reversed: true });
    const pReplaced = {
      ...closedProjection(['gone'], { reversed: true }),
      rows: {
        ...closedProjection(['gone'], { reversed: true }).rows,
        remap: {
          r1: row({ id: 'r1', account_id: ACCOUNT, effective_at: 100, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000002-0000-00000001' }),
        },
        remap_entry: {
          'r1|e0': row({ remap_id: 'r1', entry_id: 'e0', position: 0, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        },
        remap_member: {
          'r1|e0|f0': row({ remap_id: 'r1', entry_id: 'e0', side: 'from', member_id: 'gone', position: 0 }),
          'r1|e0|t0': row({ remap_id: 'r1', entry_id: 'e0', side: 'to', member_id: 'ash', position: 0 }),
        },
      },
    } as unknown as Projection;
    const msgByGone = { id: 'm1', account_id: ACCOUNT, occurred_at: 1, authors: ['gone'], deleted: false };
    const msgByOther = { id: 'm2', account_id: ACCOUNT, occurred_at: 1, authors: ['other'], deleted: false };
    // Active replacement: Ash is writable heir of Gone -> Gone's message reads as Ash and is editable!
    const linReplaced = lineageOf(pReplaced, ACCOUNT, 200);
    expect(latestEditableMessage([msgByOther, msgByGone], ACCOUNT, new Set(['ash']), linReplaced)?.id).toBe('m1');
    // Reversed remap: Gone is back, Ash alone cannot edit Gone's message when Ash is only writable, Gone can.
    const linOpen = lineageOf(pOpen, ACCOUNT, 200);
    expect(latestEditableMessage([msgByOther, msgByGone], ACCOUNT, new Set(['gone']), linOpen)?.id).toBe('m1');
    expect(latestEditableMessage([msgByOther, msgByGone], ACCOUNT, new Set(['ash']), linOpen)).toBeUndefined();
  });
});
