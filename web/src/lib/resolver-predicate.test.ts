import { readFileSync } from 'node:fs';
import { beforeAll, expect, it } from 'vitest';
import { loadCore } from './core';
import { useResolver } from './duals';
import { deviceChatGuard } from './chat-visible';
import { activeViewers } from './hidden';
import { frontingIds } from './member-directory';
import { frontingIds as picks } from './many-members';
import { roomSpeakers, readSetting } from './room-speakers';
import type { Projection } from './sync/client';

beforeAll(() => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const current = ['front', 'cocon', 'present'].map(level => ({ subject_type: 'member', subject_id: level, level, is_primary: false }));
function projection(layers?: string[]): Projection {
  return {
    rows: { member: Object.fromEntries(current.map(e => [e.level, row({ name: e.level })])),
      pref: layers ? { 'me||identity.fronting_layers': row({ value: layers }) } : {} },
    fronts: { me: { current, switches: [], intervals: [] } }, sets: {}, opaque: 0,
  } as Projection;
}

it('selects an own live maintainer, respects pending resets and ignores unrelated prefs', () => {
  const p = projection(['present']);
  p.rows.pref['||identity.fronting_layers'] = row({ value: null });
  expect(useResolver(p, 'me')).toBe(false);
  p.rows.remap_entry = { e: row({ remap_id: 'r', entry_id: 'e', mode: 'ended' }) };
  p.rows.remap_member = { m: row({ remap_id: 'r', entry_id: 'e', side: 'from', member_id: 'ended' }) };
  p.rows.remap = { r: row({ account_id: 'me', maintainer_id: 'm' }) };
  expect(useResolver(p, 'me')).toBe(true);
  expect(useResolver(p, 'other')).toBe(false);
  p.rows.remap = { r: row({ ...p.rows.remap.r.fields, reversed_at: 5 }) };
  expect(useResolver(p, 'me')).toBe(false);
  p.rows.relationship = { r: row({}) };
  p.rows.relationship_type = { t: row({}) };
  expect(useResolver(p, 'me')).toBe(true);
});

it.each([
  ['member counts', frontingIds], ['Fronting pick', picks],
  ['active viewers', (p: Projection, a: string) => activeViewers(current, null, p, a)],
] as const)('%s follows the layers alone and defaults to front and co-conscious', (_, read) => {
  expect([...read(projection(), 'me')]).toEqual(['front', 'cocon']);
  expect([...read(projection(['present']), 'me')]).toEqual(['present']);
});

it('routes chats through core without relationship tables and uses already resolved room authors once', () => {
  expect(deviceChatGuard(projection(['present']), 'me').acting).toBe(true);
  expect(roomSpeakers(readSetting(null), { fronting: [], lastAuthors: [], writable: () => true,
    authors: [{ member: 'a' }], resolve: () => ['wrong'] })).toEqual(['a']);
});

it('keeps each screen on the shared resolver decision, including with only layers set', () => {
  const source = (file: string) => readFileSync(new URL(file, import.meta.url), 'utf8');
  const callers = [
    'duals.ts', 'identity-device.ts', 'subsystems.ts', 'chat-visible.ts', 'chat-exclusions.ts',
    'channel-front.ts', 'hidden.ts', 'ui/Chat.svelte',
  ];
  for (const file of callers) expect(source(file), file).toMatch(/useResolver\((p|projection), /);
  for (const file of ['ui/Chat.svelte', 'ui/ChatList.svelte', 'ui/HomeDashboard.svelte', 'ui/Stage.svelte', 'search-view.ts']) {
    expect(source(file), file).toMatch(/activeViewers\(.*lineage, (projection|p), /);
  }
  for (const file of ['many-members.ts', 'member-directory.ts']) expect(source(file), file).toContain('countedFronting');
});
