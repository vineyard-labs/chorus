import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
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

function closedProjection(memberIds: string[], opts: { reversed?: boolean; hideMembers?: boolean } = {}): Projection {
  const entries: Record<string, ReturnType<typeof row>> = {};
  const membersSide: Record<string, ReturnType<typeof row>> = {};
  memberIds.forEach((id, i) => {
    entries[`r_end|e${i}`] = row({ remap_id: 'r_end', entry_id: `e${i}`, position: i, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' });
    membersSide[`r_end|e${i}|f0`] = row({ remap_id: 'r_end', entry_id: `e${i}`, side: 'from', member_id: id, position: 0 });
  });
  return {
    opaque: 1,
    fronts: {
      [ACCOUNT]: {
        current: [{ subject_type: 'member', subject_id: memberIds[0], level: 'front', is_primary: true }],
        switches: [],
        intervals: [],
      },
    },
    sets: {
      space_member: { [`dm1|${JSON.stringify({ account_id: ACCOUNT })}`]: true, [`dm1|${JSON.stringify({ account_id: 'other_acct' })}`]: true },
    },
    rows: {
      system: { [ACCOUNT]: row({ id: ACCOUNT, name: 'Test System' }) },
      member: {
        gone: row({ id: 'gone', account_id: ACCOUNT, name: 'Gone', color: '#C0694E', sigils: [], created_by_account_id: ACCOUNT }),
        ash: row({ id: 'ash', account_id: ACCOUNT, name: 'Ash', color: '#4E7EC0', sigils: [], created_by_account_id: ACCOUNT }),
        other: row({ id: 'other', account_id: 'other_acct', name: 'Robin', color: '#4E9A6F', sigils: [], created_by_account_id: 'other_acct' }),
      },
      space: { dm1: row({ id: 'dm1', kind: 'dm', name: 'Robin' }) },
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
        r_end: row({
          id: 'r_end', account_id: ACCOUNT, effective_at: 100, until_at: null,
          scope: 'partial', root_id: null, maintainer_id: null,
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
  it('shows centred derived notice without live region, Chat info line without leaked tabs, and quiet composer', () => {
    const body = render(Chat as never, { props: { projection: closedProjection(['gone']), dark: false, channelId: 'ch1' } } as never).body;
    expect(body).toMatch(/<div class="service closure[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r_end"[^>]*>Gone is no longer present<\/a>/);
    expect(body).not.toContain('This chat is private');
    expect(body).not.toContain('secret past text');
    expect(body).toMatch(/<p class="composer-closed[^"]*">Nobody can speak here — Gone is no longer present\.<\/p>/);
    expect(body).not.toMatch(/<div class="composer\b/);
    expect(body).toContain('aria-label="Chat info"');
    expect(body).toMatch(/<p class="info-kind info-closed[^"]*">(?:<!--[^>]*-->)*<a href="#\/members\/remap\/r_end"[^>]*>Gone is no longer present<\/a>/);
    expect(body).not.toMatch(/class="info-tabs\b/);
    expect(body).not.toMatch(/class="service closure[^"]*"[^>]*role="status"|class="service closure[^"]*"[^>]*aria-live/);
    expect(body).not.toMatch(/class="composer-closed[^"]*"[^>]*role="status"|class="composer-closed[^"]*"[^>]*aria-live/);
  });

  it('uses plural phrasing when multiple kept members are no longer present', () => {
    const body = render(Chat as never, { props: { projection: closedProjection(['gone', 'ash']), dark: false, channelId: 'ch1' } } as never).body;
    expect(body).toContain('>Gone and Ash are no longer present</a>');
    expect(body).toContain('Nobody can speak here — Gone and Ash are no longer present.');
  });

  it('reopens chat and removes notice when ending remap is reversed', () => {
    const body = render(Chat as never, { props: { projection: closedProjection(['gone'], { reversed: true }), dark: false, channelId: 'ch1' } } as never).body;
    expect(body).not.toContain('is no longer present');
    expect(body).not.toContain('composer-closed');
    expect(body).toContain('secret past text');
    expect(body).toMatch(/<div class="composer\b/);
  });
});
