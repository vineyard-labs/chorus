import { readFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { latestMessage } from './data';
import { activeViewers, filterOlderMessages, memberVisible } from './hidden';
import { Lineage } from './lineage';
import { searchView } from './search-view';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

describe('soft member message view', () => {
  const restricted = { visibility: { mode: 'members', member_ids: ['alex'] } };
  it('uses front/co-con or explicit viewing-as, excluding merely present members', () => {
    const front = [
      { subject_type: 'member', subject_id: 'alex', level: 'present' },
      { subject_type: 'member', subject_id: 'sam', level: 'front' },
    ];
    expect(memberVisible(restricted, 'internal', activeViewers(front), null)).toBe(false);
    expect(memberVisible(restricted, 'internal', activeViewers(front), 'alex')).toBe(true);
    front[0].level = 'cocon';
    expect(memberVisible(restricted, 'internal', activeViewers(front), null)).toBe(true);
  });

  it('leaves ordinary messages visible and does not treat shared asides as member filters', () => {
    expect(memberVisible({}, 'internal', [], null)).toBe(true);
    expect(memberVisible(restricted, 'shared', [], null)).toBe(true);
  });

  it('resolves members audience through Current lineage across ended, replaced, and swapped remaps and filters latestMessage previews & search', () => {
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields, clocks: {} });
    const p = {
      opaque: 1,
      fronts: { acct: { current: [{ subject_type: 'member', subject_id: 'wren', level: 'front', is_primary: true }] } },
      sets: { space_member: { 'home|{"account_id":"acct"}': true } },
      rows: {
        space: { home: row({ id: 'home', kind: 'internal', owner_account_id: 'acct' }) },
        channel: { ch: row({ id: 'ch', space_id: 'home', kind: 'text', name: 'open', member_ids: [] }) },
        member: Object.fromEntries(['wren', 'ember', 'gone', 'swA', 'swB', 'other'].map((id) =>
          [id, row({ id, account_id: 'acct', name: id, deleted_at: null, archived_at: null })])),
        message: {
          m1: row({ id: 'm1', channel_id: 'ch', account_id: 'acct', authors: ['other'], text: 'public needle', entities: [], segments: [], occurred_at: 100 }),
          m2: row({ id: 'm2', channel_id: 'ch', account_id: 'acct', authors: ['other'], text: 'gone secret needle', entities: [], segments: [], occurred_at: 200, visibility: { mode: 'members', member_ids: ['gone'] } }),
        },
        remap: { r1: row({ id: 'r1', account_id: 'acct', effective_at: 50, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000001-0000-00000001' }) },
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
    const lineage = new Lineage(p, 'acct', 250);
    const own = (id: string) => ['wren', 'ember', 'gone', 'swA', 'swB', 'other'].includes(id);

    // Ended audience (`gone -> []`) must be visible to nobody, even when Read as `gone` or another member fronts
    const endedMsg = { visibility: { mode: 'members', member_ids: ['gone'] } };
    expect(memberVisible(endedMsg, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], lineage), 'gone', lineage, own)).toBe(false);
    expect(memberVisible(endedMsg, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], lineage), null, lineage, own)).toBe(false);

    // Replaced (`wren -> ember`): ember fronts -> sees `[wren]`, `Read as wren` -> does not
    const wrenMsg = { visibility: { mode: 'members', member_ids: ['wren'] } };
    expect(memberVisible(wrenMsg, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], lineage), null, lineage, own)).toBe(true);
    expect(memberVisible(wrenMsg, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'other', level: 'front' }], lineage), 'wren', lineage, own)).toBe(false);
    expect(memberVisible(wrenMsg, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'other', level: 'front' }], lineage), 'ember', lineage, own)).toBe(true);

    // Swapped (`swA <-> swB`), unrelated C (`other`) fronts: Read as `swB` sees `[swA]`, Read as `swA` does not
    const swAMsg = { visibility: { mode: 'members', member_ids: ['swA'] } };
    const frontC = activeViewers([{ subject_type: 'member', subject_id: 'other', level: 'front' }], lineage);
    expect(memberVisible(swAMsg, 'internal', frontC, 'swB', lineage, own)).toBe(true);
    expect(memberVisible(swAMsg, 'internal', frontC, 'swA', lineage, own)).toBe(false);

    // Preview skips `m2` (restricted to ended `gone`) and falls back to `m1`
    const preview = latestMessage(p, 'ch', (m) => memberVisible(m, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], lineage), 'gone', lineage, own));
    expect(preview?.id).toBe('m1');

    // Search view hides `m2` when `gone` is ended
    const search = searchView(p, 'acct');
    expect(search({ id: 'm2', channel_id: 'ch', account_id: 'acct', authors: ['other'], text: 'gone secret needle', entities: [], segments: [], occurred_at: 200, attachments: [], deleted: false, edited: false, pinned: false, sent_offline: false, visibility: { mode: 'members', member_ids: ['gone'] } })).toBe(false);
  });

  it('filters loaded older history pages reactively across replacement, ending, and reversal while keeping raw pagination', () => {
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields, clocks: {} });
    const baseProj = (mode: 'replaced' | 'ended', reversed: boolean) => ({
      opaque: 1,
      fronts: { acct: { current: [{ subject_type: 'member', subject_id: 'ember', level: 'front', is_primary: true }] } },
      rows: {
        member: {
          a: row({ id: 'a', account_id: 'acct', name: 'A', deleted_at: null, archived_at: null }),
          ember: row({ id: 'ember', account_id: 'acct', name: 'Ember', deleted_at: null, archived_at: null }),
        },
        remap: {
          r1: row({ id: 'r1', account_id: 'acct', effective_at: 50, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: reversed ? 300 : null, hlc: '000000000001-0000-00000001' }),
        },
        remap_entry: {
          'r1|e1': row({ remap_id: 'r1', entry_id: 'e1', position: 0, mode, past: 'keep', counts: 'merged', handles: 'keep' }),
        },
        remap_member: mode === 'replaced'
          ? {
              'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: 'a', position: 0 }),
              'r1|e1|t0': row({ remap_id: 'r1', entry_id: 'e1', side: 'to', member_id: 'ember', position: 0 }),
            }
          : { 'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: 'a', position: 0 }) },
      },
    } as unknown as Projection);
    const loadedPage = [
      { id: 'old1', occurred_at: 10, visibility: { mode: 'members', member_ids: ['a'] } },
      { id: 'old2', occurred_at: 20, visibility: { mode: 'all' } },
    ];
    const own = (id: string) => id === 'a' || id === 'ember';
    // Replaced (`a -> ember`): ember fronts -> sees old1 and old2
    const linReplaced = new Lineage(baseProj('replaced', false), 'acct', 200);
    expect(filterOlderMessages(loadedPage, false, (m) => memberVisible(m, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], linReplaced), null, linReplaced, own)).map((m) => m.id)).toEqual(['old1', 'old2']);
    // Ended (`a -> []`): even with ember fronting or Read as a, old1 is hidden while loadedPage[0].occurred_at stays 10
    const linEnded = new Lineage(baseProj('ended', false), 'acct', 200);
    expect(filterOlderMessages(loadedPage, false, (m) => memberVisible(m, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'ember', level: 'front' }], linEnded), 'a', linEnded, own)).map((m) => m.id)).toEqual(['old2']);
    expect(loadedPage[0].occurred_at).toBe(10);
    // Reversed remap: a fronts again -> old1 reappears on the already-loaded page
    const linReversed = new Lineage(baseProj('ended', true), 'acct', 400);
    expect(filterOlderMessages(loadedPage, false, (m) => memberVisible(m, 'internal', activeViewers([{ subject_type: 'member', subject_id: 'a', level: 'front' }], linReversed), null, linReversed, own)).map((m) => m.id)).toEqual(['old1', 'old2']);
  });
});
