// Remap sharing screens, API helpers, companion prompts, and shared copy fixture (I3x Round 6).
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { render } from 'svelte/server';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import fixture from '../../../../fixtures/remap_share_copy.json';
import { core, loadCore } from '../core';
import type { Preview, RecordedRemap } from '../remap-input';
import {
  archiveRemapShareNote as archiveNote,
  deleteRemapSharing,
  fetchRemapSharing,
  isOneToOnePreview,
  putRemapSharing,
  readersNoneNote,
  SHARE_COPY,
  sharedWithLine,
  shareFiveLines,
  stopBody,
  stopStillNeeded,
  type ShareItem,
  type ShareListResponse,
} from '../remap-share';
import type { Words } from '../remap-preview';
import { sync, type Projection } from '../sync/client';
import RemapList from './RemapList.svelte';
import RemapPreview from './RemapPreview.svelte';
import RemapShareSheet from './RemapShareSheet.svelte';

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

const plain = (html: string) => html.replace(/<!--.*?-->/g, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();

const sharedItem: ShareItem = {
  remap_id: 'remap-1',
  state: 'on',
  expect: 'rev-1',
  audience: { mode: 'friends' },
  readers: 'some',
  can_share: true,
  reason: null,
};

const unsharedItem: ShareItem = {
  remap_id: 'remap-2',
  state: 'off',
  expect: 'none:branch-1',
  audience: null,
  readers: 'none',
  can_share: true,
  reason: null,
};

const makeRemap = (overrides: Partial<RecordedRemap> = {}): RecordedRemap => ({
  id: 'remap-1',
  scope: 'partial',
  root: null,
  effective_at: 1_700_000_000_000,
  until_at: null,
  reversed: false,
  entries: [
    {
      id: 'e1',
      from: ['wren'],
      to: ['ember'],
      mode: 'replaced',
      past: 'heirs',
      counts: 'merged',
      handles: 'keep',
    },
  ],
  companions: [],
  ...overrides,
});

const emptyProj = { rows: {}, sets: {}, fronts: {}, opaque: 0 } as Projection;

const words: Words = {
  member: (id) => ({ wren: 'Wren', ember: 'Ember', wren2: 'Wren II' })[id] ?? id,
  chat: () => 'Night crew',
  list: () => 'Favourites',
  group: () => 'Garden',
  relation: () => null,
  holder: () => null,
  sticky: () => 'general',
  date: (at) => `day ${at}`,
  remap: () => null,
};

const modes = (
  JSON.parse(readFileSync(new URL('../../../../fixtures/identity/remap_preview/modes.json', import.meta.url), 'utf8')) as {
    cases: { name: string; input: Record<string, unknown> }[];
  }
).cases;
const previewOf = (mode: string) => core.remapPreview(modes.find((c) => c.name.startsWith(mode))!.input) as unknown as Preview;

describe('shared copy fixture conformance (A13)', () => {
  it('matches the exact A13 sentences', () => {
    expect(SHARE_COPY).toEqual(fixture);
    expect(shareFiveLines('Wren', 'Ember')).toEqual([
      'The people you choose see Ember instead of Wren on messages, posts and fronting. Only the name, no picture.',
      'It works for people who can open both profiles and may see Ember fronting.',
      'They all see it at the same time, after the longest of your sharing delays.',
      'They can tell that Wren became Ember. In a group, others may still see Wren.',
      'Archiving Wren or Ember, or reversing the remap, stops sharing.',
    ]);
    expect(sharedWithLine({ mode: 'friends' })).toBe('Shared with Friends');
    expect(sharedWithLine({ mode: 'buckets', bucket_ids: ['b1'] }, new Map([['b1', 'Close circle']]))).toBe(
      'Shared with Close circle',
    );
    expect(readersNoneNote('Wren', 'Ember')).toBe(
      'Nobody you chose can see it yet. Check who can open Wren’s and Ember’s profiles.',
    );
    expect(stopBody('Wren', 'Ember')).toBe(
      'They see Wren again. An app that is open may show Ember until it loads again. Notifications they already got don’t change.',
    );
    expect(fixture.errors.offline_share).toBe('You’re offline. Connect to share this.');
    expect(fixture.errors.no_answer).toBe('The server didn’t answer. This may not have been saved.');
    expect(fixture.errors.check_again).toBe('Check again');
    expect(fixture.companions.archive_note).toBe(
      'If you share {from}’s remap with friends, that stops. Unarchiving {from} doesn’t start it again.',
    );
    expect(fixture.companions.reverse_note).toBe('If you share this remap, sharing stops.');
    expect(fixture.companions.apply_again_note).toBe('It isn’t shared again by itself.');
    expect(fixture.companions.preview_note).toBe('You can share it afterwards on the Remap page.');
  });
});

describe('RemapShareSheet', () => {
  it('keeps Stop sharing in reach when the server did not answer (already shared)', () => {
    const html = render(RemapShareSheet, {
      props: {
        remapId: 'remap-1',
        fromName: 'Wren',
        toName: 'Ember',
        item: sharedItem,
        buckets: [],
        initialError: { kind: 'no_answer', message: fixture.errors.no_answer },
        onupdated: () => {},
        onclose: () => {},
      },
    }).body;
    const text = plain(html);
    expect(text).toContain(fixture.errors.no_answer);
    expect(text).toContain(fixture.errors.check_again);
    expect(text).toContain(fixture.stop.confirm);
    expect(html).not.toMatch(/<button[^>]*disabled[^>]*>[^<]*Stop sharing/);
  });

  it('keeps Stop after an inconclusive retry until an authoritative answer', () => {
    const pending = stopStillNeeded(false, 'no_answer');
    expect(pending).toBe(true);
    expect(stopStillNeeded(pending, 'offline')).toBe(true);
    expect(stopStillNeeded(pending, 'error')).toBe(true);
    expect(stopStillNeeded(pending, 'conflict')).toBe(false);
    expect(stopStillNeeded(pending, null)).toBe(false);
  });

  it('keeps Stop sharing in reach when a Save got no answer on a previously off share', () => {
    const html = render(RemapShareSheet, {
      props: {
        remapId: 'remap-2',
        fromName: 'Wren',
        toName: 'Ember',
        item: unsharedItem,
        buckets: [],
        initialError: { kind: 'no_answer', message: fixture.errors.no_answer },
        onupdated: () => {},
        onclose: () => {},
      },
    }).body;
    const text = plain(html);
    expect(text).toContain(fixture.errors.no_answer);
    expect(text).toContain(fixture.errors.check_again);
    expect(text).toContain(fixture.stop.confirm);
  });

  it('renders the exact five lines, saved notice, and readers:none warning', () => {
    const html = render(RemapShareSheet, {
      props: {
        remapId: 'remap-1',
        fromName: 'Wren',
        toName: 'Ember',
        item: { ...sharedItem, readers: 'none' },
        buckets: [{ id: 'b1', name: 'Friends', icon: 'users', color: '#4488cc', sort_order: 0 } as never],
        initialSaved: true,
        onupdated: () => {},
        onclose: () => {},
      },
    }).body;
    const text = plain(html);
    for (const line of shareFiveLines('Wren', 'Ember')) expect(text).toContain(line);
    expect(text).toContain(fixture.sheet.saved);
    expect(text).toContain(readersNoneNote('Wren', 'Ember'));
  });

  it('hides the readers:none warning when some readers can see it', () => {
    const text = plain(
      render(RemapShareSheet, {
        props: {
          remapId: 'remap-1',
          fromName: 'Wren',
          toName: 'Ember',
          item: sharedItem,
          buckets: [],
          onupdated: () => {},
          onclose: () => {},
        },
      }).body,
    );
    expect(text).not.toContain('Nobody you chose can see it yet.');
  });

  it('renders offline Share and offline Stop copy', () => {
    const shareText = plain(
      render(RemapShareSheet, {
        props: {
          remapId: 'remap-2',
          fromName: 'Wren',
          toName: 'Ember',
          item: unsharedItem,
          buckets: [],
          initialError: { kind: 'offline', message: fixture.errors.offline_share },
          onupdated: () => {},
          onclose: () => {},
        },
      }).body,
    );
    expect(shareText).toContain('You’re offline. Connect to share this.');

    const stopText = plain(
      render(RemapShareSheet, {
        props: {
          remapId: 'remap-1',
          fromName: 'Wren',
          toName: 'Ember',
          item: sharedItem,
          buckets: [],
          initialError: { kind: 'offline', message: 'You’re offline. They keep seeing Ember until you connect and stop sharing.' },
          onupdated: () => {},
          onclose: () => {},
        },
      }).body,
    );
    expect(stopText).toContain('You’re offline. They keep seeing Ember until you connect and stop sharing.');
  });
});

describe('remap sharing API client', () => {
  it('handles GET success, offline, 503, and network failure', async () => {
    const okFetch = vi.fn(async () => new Response(JSON.stringify({ mode: 'on', items: [sharedItem] }), { status: 200 }));
    const ok = await fetchRemapSharing({ fetch: okFetch, base: 'https://example.test/api/v1', session: 'tok', online: true });
    expect(ok).toEqual({ ok: true, data: { mode: 'on', items: [sharedItem] } });
    expect(okFetch).toHaveBeenCalledWith('https://example.test/api/v1/remaps/sharing', expect.objectContaining({ method: 'GET' }));

    const off = await fetchRemapSharing({ fetch: okFetch, base: 'https://example.test/api/v1', session: 'tok', online: false });
    expect(off).toMatchObject({ ok: false, kind: 'offline' });

    const s503 = await fetchRemapSharing({
      fetch: vi.fn(async () => new Response(JSON.stringify({ error: { code: 'not_on_this_server_yet', message: 'off' } }), { status: 503 })),
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: true,
    });
    expect(s503).toMatchObject({ ok: false, kind: 'error', status: 503 });

    const net = await fetchRemapSharing({
      fetch: vi.fn(async () => { throw new TypeError('failed to fetch'); }),
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: true,
    });
    expect(net).toEqual({ ok: false, kind: 'no_answer', message: fixture.errors.no_answer });
  });

  it('PUT sends expect + audience list and handles 409 conflict & offline', async () => {
    const putFetch = vi.fn(async () => new Response(JSON.stringify(sharedItem), { status: 200 }));
    await putRemapSharing('remap-1', 'rev-0', { mode: 'buckets', bucket_ids: ['b1'] }, {
      fetch: putFetch,
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: true,
    });
    expect(putFetch).toHaveBeenCalledWith(
      'https://example.test/api/v1/remaps/remap-1/sharing',
      expect.objectContaining({
        method: 'PUT',
        body: JSON.stringify({ expect: 'rev-0', audience: { mode: 'buckets', bucket_ids: ['b1'] } }),
      }),
    );

    const conflict = await putRemapSharing('remap-1', 'stale', { mode: 'friends' }, {
      fetch: vi.fn(async () => new Response(JSON.stringify({ error: { code: 'sharing_changed', message: 'Changed' }, item: sharedItem }), { status: 409 })),
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: true,
    });
    expect(conflict).toMatchObject({ ok: false, kind: 'conflict', status: 409, item: sharedItem });

    const offline = await putRemapSharing('remap-1', 'rev-0', { mode: 'friends' }, {
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: false,
    });
    expect(offline).toEqual({ ok: false, kind: 'offline', message: fixture.errors.offline_share });
  });

  it('DELETE sends no expect and uses offline Stop copy', async () => {
    const delFetch = vi.fn(async () => new Response(JSON.stringify({ ...sharedItem, state: 'off', audience: null }), { status: 200 }));
    await deleteRemapSharing('remap-1', 'Ember', {
      fetch: delFetch,
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: true,
    });
    const [, init] = delFetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(init.method).toBe('DELETE');
    expect(init.body).toBeUndefined();

    const offline = await deleteRemapSharing('remap-1', 'Ember', {
      base: 'https://example.test/api/v1',
      session: 'tok',
      online: false,
    });
    expect(offline).toEqual({
      ok: false,
      kind: 'offline',
      message: 'You’re offline. They keep seeing Ember until you connect and stop sharing.',
    });
  });
});

describe('RemapList sharing surface', () => {
  it('hides sharing lines and buttons when unavailable or mode is off', () => {
    const spy = vi.spyOn(sync, 'remaps').mockReturnValue([makeRemap()]);
    try {
      const noServer = plain(render(RemapList, { props: { projection: emptyProj, initialSharing: null } }).body);
      expect(noServer).not.toContain(fixture.list.share_button);
      expect(noServer).not.toContain(fixture.list.sharing_button);
      expect(noServer).not.toContain(fixture.list.other_heading);

      const off: ShareListResponse = { mode: 'off', items: [sharedItem] };
      const modeOff = plain(render(RemapList, { props: { projection: emptyProj, initialSharing: off } }).body);
      expect(modeOff).not.toContain(fixture.list.share_button);
      expect(modeOff).not.toContain(fixture.list.sharing_button);
      expect(modeOff).not.toContain(fixture.list.other_heading);
    } finally {
      spy.mockRestore();
    }
  });

  it('shows Shared with / Sharing…, Share…, and Other shared remaps fallback', () => {
    const r1 = makeRemap({ id: 'remap-1' });
    const r2 = makeRemap({ id: 'remap-2' });
    const orphan: ShareItem = { ...sharedItem, remap_id: 'remap-orphan', audience: { mode: 'followers' } };
    const spy = vi.spyOn(sync, 'remaps').mockReturnValue([r1, r2]);
    try {
      const sharing: ShareListResponse = { mode: 'on', items: [sharedItem, unsharedItem, orphan] };
      const text = plain(render(RemapList, { props: { projection: emptyProj, initialSharing: sharing } }).body);
      expect(text).toContain('Shared with Friends');
      expect(text).toContain(fixture.list.sharing_button);
      expect(text).toContain(fixture.list.share_button);
      expect(text).toContain(fixture.list.other_heading);
      expect(text).toContain('Shared with Followers');
      expect(text).toContain(fixture.list.stop_button);
    } finally {
      spy.mockRestore();
    }
  });
});

describe('companion prompts (A13, M4)', () => {
  it('archive note shows only for a one-to-one remap in effect naming the member', () => {
    const now = 1_800_000_000_000;
    const valid = makeRemap({ effective_at: now - 1000 });
    const archiveRemapShareNote = (rows: RecordedRemap[], id: string, name: string, at: number) =>
      archiveNote({ remaps: () => rows }, id, name, at);
    expect(archiveRemapShareNote([valid], 'wren', 'Wren', now)).toBe(
      'If you share Wren’s remap with friends, that stops. Unarchiving Wren doesn’t start it again.',
    );
    expect(archiveRemapShareNote([valid], 'ember', 'Ember', now)).toBe(
      'If you share Ember’s remap with friends, that stops. Unarchiving Ember doesn’t start it again.',
    );
    expect(archiveRemapShareNote([valid], 'kai', 'Kai', now)).toBeNull();
    expect(archiveRemapShareNote([makeRemap({ reversed: true, effective_at: now - 1000 })], 'wren', 'Wren', now)).toBeNull();
    expect(archiveRemapShareNote([makeRemap({ effective_at: now + 10_000 })], 'wren', 'Wren', now)).toBeNull();
    expect(archiveRemapShareNote([makeRemap({ until_at: now + 10_000, effective_at: now - 1000 })], 'wren', 'Wren', now)).toBeNull();
    expect(archiveRemapShareNote([makeRemap({ effective_at: now - 1000, entries: [{ id: 'e1', from: ['wren'], to: ['ember'], mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }] })], 'wren', 'Wren', now)).toBeNull();
  });

  it('preview shows the sharing hint only for one-to-one remaps after the existing line', () => {
    const replaced = previewOf('replaced');
    expect(isOneToOnePreview(replaced)).toBe(true);
    const text = plain(
      render(RemapPreview, {
        props: {
          preview: replaced,
          words,
          from: 200,
          until: null,
          now: 300,
          answers: { archive: {}, groups: [], trash: [] },
          archiveSwapped: false,
          onanswer: () => {},
          oncounts: () => {},
        },
      }).body,
    );
    const existing = 'Friends keep seeing the names as they were recorded.';
    expect(text).toContain(existing);
    expect(text).toContain(fixture.companions.preview_note);
    expect(text.indexOf(existing)).toBeLessThan(text.indexOf(fixture.companions.preview_note));

    const dormant = previewOf('dormant');
    expect(isOneToOnePreview(dormant)).toBe(false);
    const dormantText = plain(
      render(RemapPreview, {
        props: {
          preview: dormant,
          words,
          from: 200,
          until: null,
          now: 300,
          answers: { archive: {}, groups: [], trash: [] },
          archiveSwapped: false,
          onanswer: () => {},
          oncounts: () => {},
        },
      }).body,
    );
    expect(dormantText).not.toContain(fixture.companions.preview_note);
  });
});
