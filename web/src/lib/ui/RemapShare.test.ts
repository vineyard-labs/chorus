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
  type ShareItem,
  type ShareListResponse,
  type ShareApiDeps,
} from '../remap-share';
import { RemapSharePage } from '../remap-share-page.svelte';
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
    expect(fixture.errors.still_unsure).toBe('Still not sure this was saved. You can check again or stop sharing.');
    expect(fixture.errors.check_again).toBe('Check again');
    expect(fixture.companions.archive_note).toBe(
      'If you share {from}’s remap with friends, that stops. Unarchiving {from} doesn’t start it again.',
    );
    expect(fixture.companions.reverse_note).toBe('If you share this remap, sharing stops.');
    expect(fixture.companions.apply_again_note).toBe('It isn’t shared again by itself.');
    expect(fixture.companions.preview_note).toBe('You can share it afterwards on the Remap page.');
  });
});

const names = { from: 'Wren', to: 'Ember' };
const answering = (fetch: () => Promise<Response>, online = true): ShareApiDeps => ({
  fetch: vi.fn(fetch), base: 'https://example.test/api/v1', session: 'tok', online,
});
const lost = () => answering(async () => { throw new TypeError('failed to fetch'); });
const sheetOf = (page: RemapSharePage, remapId: string) =>
  plain(render(RemapShareSheet, { props: { page, remapId, names, buckets: [], ontoast: () => {}, onclose: () => {} } }).body);

// The sequences through the mounted page are in RemapShareMounted.test.ts.
describe('RemapShareSheet', () => {
  it.each([sharedItem, unsharedItem])('keeps Stop sharing and Check again in reach after a Save without an answer ($state)', async (item) => {
    const page = new RemapSharePage(lost(), { mode: 'on', items: [item] });
    await page.save(item.remap_id, { mode: 'friends' }, names);
    const text = sheetOf(page, item.remap_id);
    for (const word of [fixture.errors.no_answer, fixture.errors.check_again, fixture.stop.confirm, fixture.sheet.save_button]) expect(text).toContain(word);
  });

  it('renders the exact five lines and the readers:none warning only when nobody can see it', () => {
    const text = sheetOf(new RemapSharePage(undefined, { mode: 'on', items: [{ ...sharedItem, readers: 'none' }] }), 'remap-1');
    for (const line of shareFiveLines('Wren', 'Ember')) expect(text).toContain(line);
    expect(text).toContain(readersNoneNote('Wren', 'Ember'));
    expect(sheetOf(new RemapSharePage(undefined, { mode: 'on', items: [sharedItem] }), 'remap-1')).not.toContain('Nobody you chose can see it yet.');
  });

  it('offers no Save when the server says it cannot be shared, and says why', () => {
    const reason = 'Sharing is switched off on this server right now.';
    const text = sheetOf(new RemapSharePage(undefined, { mode: 'on', items: [{ ...sharedItem, can_share: false, reason }] }), 'remap-1');
    expect(text).toContain(reason);
    expect(text).toContain(fixture.stop.confirm);
    expect(text).not.toMatch(/\bSave\b/);
  });

  it('renders offline Share and offline Stop copy', async () => {
    const page = new RemapSharePage(answering(async () => new Response(), false), { mode: 'on', items: [sharedItem, unsharedItem] });
    await page.save('remap-2', { mode: 'friends' }, names);
    expect(sheetOf(page, 'remap-2')).toContain('You’re offline. Connect to share this.');
    expect(sheetOf(page, 'remap-2')).not.toContain(fixture.stop.confirm);
    await page.stop('remap-1', names);
    expect(sheetOf(page, 'remap-1')).toContain('You’re offline. They keep seeing Ember until you connect and stop sharing.');
  });
});

describe('RemapSharePage', () => {
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
  const live = { ...sharedItem, remap_id: 'remap-2', expect: 'rev-2' };

  it('a list read across a write is not believed: it is asked for again', async () => {
    let first!: (r: Response) => void;
    const lists: Promise<Response>[] = [new Promise((done) => (first = done)), Promise.resolve(json({ mode: 'on', items: [live] }))];
    const fetch = vi.fn(async (_: string, init?: RequestInit) => (init?.method === 'PUT' ? json(live) : lists.shift()!));
    const page = new RemapSharePage({ fetch, base: '', session: '', online: true }, { mode: 'on', items: [unsharedItem] });
    const reading = page.refresh();
    await page.save('remap-2', { mode: 'friends' }, names);
    first(json({ mode: 'on', items: [unsharedItem] }));
    await reading;
    expect(page.item('remap-2')).toEqual(live);
    expect(lists).toEqual([]);
  });

  /** A page over a server with one share, whose lists are answered by hand and whose writes go as `write` says. */
  function byHand(first: ShareItem[], write: () => Promise<Response> | Response) {
    const lists: ((items: ShareItem[]) => void)[] = [];
    const fetch = vi.fn(async (_: string, init?: RequestInit) => (init?.method !== 'GET' ? write() : new Promise<Response>((done) => {
      lists.push((items) => done(json({ mode: 'on', items })));
    })));
    const page = new RemapSharePage({ fetch, base: '', session: '', online: true }, { mode: 'on', items: first });
    return { page, lists, asked: (n: number) => vi.waitFor(() => expect(lists).toHaveLength(n)) };
  }
  const noAnswer = () => Promise.reject(new TypeError('failed to fetch'));

  it.each(['refresh first', 'check first'])('of two lists that cross, the later answer is asked for again (%s)', async (order) => {
    const { page, lists, asked } = byHand([unsharedItem], noAnswer);
    await page.save('remap-2', { mode: 'friends' }, names);
    const reads = order === 'refresh first' ? [page.refresh(), page.check('remap-2')] : [page.check('remap-2'), page.refresh()];
    lists[1]([live]); // it arrived between the two snapshots
    await vi.waitFor(() => expect(page.isUnresolved('remap-2')).toBe(false));
    lists[0]([unsharedItem]);
    await asked(3);
    expect(page.item('remap-2')).toEqual(live);
    expect(page.canStop('remap-2')).toBe(true);
    lists[2]([live]);
    await Promise.all(reads);
    expect([page.item('remap-2'), page.busy('remap-2'), page.notice('remap-2')]).toEqual([live, null, null]);
  });

  it('forgets who a share was about once the server does not list it, and all of it on a 404', async () => {
    const shared = { ...live, from_name: 'Wren', to_name: 'Ember' };
    let write: () => Promise<Response> | Response = noAnswer;
    const { page, lists, asked } = byHand([shared], () => write());
    await page.stop('remap-2', names);
    const listed = () => page.others(new Set()).map((x) => x.names);
    expect(listed()).toEqual([names]);
    const check = page.check('remap-2');
    await asked(1);
    lists[0]([]);
    await check;
    expect(listed()).toEqual([{ from: 'Someone', to: 'Someone' }]);
    expect(JSON.stringify([page.item('remap-2'), page.notice('remap-2')])).not.toMatch(/Wren|Ember/);
    expect(page.canStop('remap-2')).toBe(true);
    await page.stop('remap-2', names); // an open question still has the old names: they do not come back
    expect(listed()).toEqual([{ from: 'Someone', to: 'Someone' }]);
    write = () => json({ error: { code: 'not_found', message: 'That remap doesn’t exist.' } }, 404);
    await page.stop('remap-2', names);
    expect([listed(), page.item('remap-2'), page.canStop('remap-2')]).toEqual([[], undefined, false]);
  });

  it('a 404 to Stop takes away a share that was listed as on, and a member who is gone has no name', async () => {
    const shared = { ...live, from_name: 'Wren', to_name: 'Ember' };
    const gone = byHand([shared], () => json({ error: { code: 'not_found', message: 'That remap doesn’t exist.' } }, 404)).page;
    await gone.stop('remap-2', names);
    expect([gone.others(new Set()), gone.item('remap-2')]).toEqual([[], undefined]);

    const { page, lists } = byHand([shared], noAnswer);
    await page.stop('remap-2', names);
    const check = page.check('remap-2');
    lists[0]([{ ...shared, to_name: null }]);
    await check;
    expect(page.others(new Set()).map((x) => x.names)).toEqual([{ from: 'Wren', to: 'Someone' }]);
  });

  it('a Stop without an answer is settled by a list read beside it that shows it stopped', async () => {
    let fail!: () => void;
    const { page, lists } = byHand([live], () => new Promise((_, no) => (fail = () => no(new TypeError('lost')))));
    const stopping = page.stop('remap-2', names);
    const reading = page.refresh();
    lists[0]([{ ...unsharedItem, expect: 'rev-3' }]);
    await reading;
    fail();
    await stopping;
    expect([page.isUnresolved('remap-2'), page.canStop('remap-2')]).toEqual([false, false]);
  });

  it('a write without an answer over a remap a list no longer has leaves no names behind', async () => {
    let fail!: () => void;
    const { page, lists } = byHand([{ ...live, from_name: 'Wren', to_name: 'Ember' }],
      () => new Promise((_, no) => (fail = () => no(new TypeError('lost')))));
    const stopping = page.stop('remap-2', names);
    const reading = page.refresh();
    lists[0]([]);
    await reading;
    fail();
    await stopping;
    expect([page.others(new Set()), page.item('remap-2')]).toEqual([[], undefined]);
  });

  it('asks again when a remap is gone from this device', async () => {
    const { page, lists } = byHand([], noAnswer);
    page.observe([makeRemap()], true);
    expect(lists).toHaveLength(1);
    lists[0]([]);
    await new Promise((done) => setTimeout(done)); // taken in
    page.observe([], false);
    expect([lists.length, page.waiting]).toEqual([1, true]);
    page.observe([], true);
    expect(lists).toHaveLength(2);
    page.observe([], true);
    expect(page.waiting).toBe(false);
  });

  it('Stop beside a Save that hangs wins, whatever the Save says later', async () => {
    let late!: (r: Response) => void;
    const stopped = { ...unsharedItem, expect: 'rev-3' };
    const fetch = vi.fn(async (_: string, init?: RequestInit) => (init?.method === 'PUT' ? new Promise<Response>((done) => (late = done)) : json(stopped)));
    const page = new RemapSharePage({ fetch, base: '', session: '', online: true }, { mode: 'on', items: [{ ...live, expect: 'rev-1' }] });
    const saving = page.save('remap-2', { mode: 'followers' }, names);
    await page.stop('remap-2', names);
    late(json(live));
    expect(await saving).toBeNull();
    expect(page.item('remap-2')).toEqual(stopped);
    expect(page.canStop('remap-2')).toBe(false);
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
    const orphan: ShareItem = { ...sharedItem, remap_id: 'remap-orphan', audience: { mode: 'followers' }, from_name: 'Ash', to_name: 'Birch' };
    const spy = vi.spyOn(sync, 'remaps').mockReturnValue([r1, r2]);
    try {
      const sharing: ShareListResponse = { mode: 'on', items: [sharedItem, unsharedItem, orphan] };
      const text = plain(render(RemapList, { props: { projection: emptyProj, initialSharing: sharing } }).body);
      expect(text).toContain('Shared with Friends');
      expect(text).toContain(fixture.list.sharing_button);
      expect(text).toContain(fixture.list.share_button);
      expect(text).toContain(fixture.list.other_heading);
      expect(text).toContain('Ash → Birch Shared with Followers');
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
