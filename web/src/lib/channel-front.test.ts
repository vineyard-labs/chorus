import { readFileSync } from 'node:fs';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { Lineage } from './lineage';
import { channelFrontChoices, channelFrontId, channelReaders, channelSpeaker } from './channel-front';
import type { Projection } from './sync/client';

const fixture = () => JSON.parse(readFileSync(new URL('../../../fixtures/front_runtime/channel_pools.json', import.meta.url), 'utf8')).expect as Projection;
const account = '0192f8c2-0000-7000-8000-0000000000a1';
const other = '0192f8c2-0000-7000-8000-0000000000a2';
const quiet = '0192f8c2-0000-7000-8000-0000000000b1';
function load() {
  const p = fixture();
  p.rows.member = { [quiet]: { exists: true, fields: { account_id: account } } };
  return p;
}
function recorded(id: string, level: 'front' | 'cocon' = 'front'): Projection['fronts'] {
  return { [account]: { current: [{ subject_type: 'member', subject_id: id, level, is_primary: level === 'front' }], switches: [], intervals: [] } };
}
const pref = (value: unknown) => ({ exists: true, fields: { value }, clocks: {} });

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

it('selects the channel front from its own pref and lists only live fronts, Body first', () => {
  const p = load();
  expect(channelFrontId(p, account, 'c')).toBe(account);
  p.rows.pref = { [`||authorship_front:c`]: pref(other) } as never;
  expect(channelFrontId(p, account, 'c')).toBe(other);
  expect(channelFrontId(p, account, 'd')).toBe(account);
  expect(channelFrontChoices(p, account).map((f) => f.id)).toEqual([account, other]);
  expect(channelFrontChoices({ ...p, front_systems: undefined }, account)).toEqual([]);
});

it('uses the channel front pools for the default speaker and per-member reads', () => {
  const p = load();
  const context = { mode: 'front' as const, members: [quiet] };
  expect(channelSpeaker(p, account, 'c', context)).toEqual([quiet]);
  p.rows.pref = { [`||authorship_front:c`]: pref(other) } as never;
  expect(channelSpeaker(p, account, 'c', context)).toEqual([]); // The other front has no authorship candidates.
  // reading pools are empty in both fronts: only the account marks, never a display fronter
  expect(channelReaders(p, account, 'c', true, [{ member_id: quiet, is_primary: true, level: 'front' }], [quiet])).toEqual(['']);
  p.front_systems![account].resolved[other].purpose_candidates.reading = [{ subject_type: 'member', subject_id: quiet, layer_id: 'quiet', is_primary: false }];
  expect(channelReaders(p, account, 'c', true, [], [quiet])).toEqual(['', quiet]);
  expect(channelReaders(p, account, 'c', true, [], [])).toEqual(['']); // Only own members acquire read marks.
});

it('uses counted co-conscious authorship even without relationships or a supplied fronting list', () => {
  const p = { ...load(), front_systems: undefined };
  p.fronts = recorded(quiet, 'cocon');
  expect(channelSpeaker(p, account, 'c', { mode: 'front', members: [quiet, other] })).toEqual([quiet]);
});

it('keeps legacy defaults for an unconfigured account', () => {
  const p = { ...load(), front_systems: undefined };
  p.fronts = recorded('kai');
  p.rows.member = { kai: { exists: true, fields: { account_id: account } } };
  const fronting = [{ member_id: 'kai', is_primary: false, level: 'front' }];
  expect(channelSpeaker(p, account, 'c', { mode: 'front', fronting, members: ['kai'] })).toEqual(['kai']);
  expect(channelReaders(p, account, 'c', true, fronting, ['kai'])).toEqual(['', 'kai']);
});

it('resolves Current lineage for channelSpeaker across configured fronts, splits, swaps, and endings', () => {
  const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
  const base = load();
  const wren = quiet;
  const ember = '0192f8c2-0000-7000-8000-0000000000b2';
  const moss = '0192f8c2-0000-7000-8000-0000000000b3';
  const fern = '0192f8c2-0000-7000-8000-0000000000b4';
  const ivy = '0192f8c2-0000-7000-8000-0000000000b5';
  const gone = '0192f8c2-0000-7000-8000-0000000000b6';
  const swapA = '0192f8c2-0000-7000-8000-0000000000b7';
  const swapB = '0192f8c2-0000-7000-8000-0000000000b8';
  const live = [ember, fern, ivy, swapA, swapB];
  const p: Projection = {
    ...base,
    rows: {
      ...base.rows,
      member: Object.fromEntries([...live, wren, moss, gone].map(id => [id, row({ account_id: account })])),
      remap: { r1: row({ id: 'r1', account_id: account, companion_ids: [], effective_at: 100, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000001-0000-00000001' }) },
      remap_entry: {
        'r1|e1': row({ remap_id: 'r1', entry_id: 'e1', position: 0, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e2': row({ remap_id: 'r1', entry_id: 'e2', position: 1, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e3': row({ remap_id: 'r1', entry_id: 'e3', position: 2, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e4': row({ remap_id: 'r1', entry_id: 'e4', position: 3, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
        'r1|e5': row({ remap_id: 'r1', entry_id: 'e5', position: 4, mode: 'replaced', past: 'keep', counts: 'merged', handles: 'keep' }),
      },
      remap_member: {
        'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: wren, position: 0 }),
        'r1|e1|t0': row({ remap_id: 'r1', entry_id: 'e1', side: 'to', member_id: ember, position: 0 }),
        'r1|e2|f0': row({ remap_id: 'r1', entry_id: 'e2', side: 'from', member_id: moss, position: 0 }),
        'r1|e2|t0': row({ remap_id: 'r1', entry_id: 'e2', side: 'to', member_id: fern, position: 0 }),
        'r1|e2|t1': row({ remap_id: 'r1', entry_id: 'e2', side: 'to', member_id: ivy, position: 1 }),
        'r1|e3|f0': row({ remap_id: 'r1', entry_id: 'e3', side: 'from', member_id: gone, position: 0 }),
        'r1|e4|f0': row({ remap_id: 'r1', entry_id: 'e4', side: 'from', member_id: swapA, position: 0 }),
        'r1|e4|t0': row({ remap_id: 'r1', entry_id: 'e4', side: 'to', member_id: swapB, position: 0 }),
        'r1|e5|f0': row({ remap_id: 'r1', entry_id: 'e5', side: 'from', member_id: swapB, position: 0 }),
        'r1|e5|t0': row({ remap_id: 'r1', entry_id: 'e5', side: 'to', member_id: swapA, position: 0 }),
      },
    },
  };
  const lineage = new Lineage(p, account, 150);

  // Configured account: front_systems has wren (`quiet`) in authorship pool -> must resolve to ember
  expect(channelSpeaker(p, account, 'c', { mode: 'front', members: live }, lineage)).toEqual([ember]);
  // Split sticky/choices: picks ONLY the first heir (`fern`), never `[fern, ivy]`
  expect(channelSpeaker(p, account, 'c', { mode: 'member', member: moss, members: live }, lineage)).toEqual([fern]);
  expect(channelSpeaker(p, account, 'c', { mode: 'front', members: live }, lineage, [gone, moss])).toEqual([fern]);
  // Ended sticky falls back to front (`ember`)
  expect(channelSpeaker(p, account, 'c', { mode: 'member', member: gone, members: live }, lineage)).toEqual([ember]);
  // Swap on legacy account resolves once (`swapA -> swapB`)
  const legacy = { ...p, front_systems: undefined, fronts: recorded(swapA) };
  expect(channelSpeaker(legacy, account, 'c', { mode: 'front', fronting: [{ member_id: swapA, is_primary: true, level: 'front' }], members: live }, lineage)).toEqual([swapB]);

  // Missing channel front on configured account still picks choices / self / sticky member (Fox M1)
  const missingFront = {
    ...p,
    rows: { ...p.rows, pref: { ...p.rows.pref, [`${account}||authorship_front:missing`]: row({ value: 'unknown_front' }) } },
  };
  expect(channelSpeaker(missingFront, account, 'missing', { mode: 'front', members: live }, lineage, [moss])).toEqual([fern]);
  expect(channelSpeaker(missingFront, account, 'missing', { mode: 'member', member: wren, members: live }, lineage)).toEqual([ember]);
  expect(channelSpeaker(missingFront, account, 'missing', { mode: 'front', self_member: ember, members: live }, lineage)).toEqual([ember]);
});
