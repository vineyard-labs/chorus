import ts from 'typescript';
import { readdirSync, readFileSync } from 'node:fs';
import { beforeAll, expect, it, vi } from 'vitest';
import { loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { dualOps, dualRow, front, rowId, typeOps } from './testing/dual-fixture';
import { ME, NOW, who } from './testing/lineage-fixture';
import { dualsOf } from './duals';
import { Lineage } from './lineage';
import { channelReaders, channelSpeaker } from './channel-front';
import { chatShown, canSendNow } from './chat-visible';
import { profilePostAuthors } from './subsystems';
import { searchView } from './search-view';
import type { MessageRow } from './data';
import type { Projection } from './sync/client';
import { deviceIdentity, shownBody, listedBeside, purposePool, audienceInfo } from './identity-device';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

it('web_acting_effects_and_expiry_refresh', () => {
  vi.useFakeTimers();
  const { wren, ember } = who;
  const replica = new WebReplica('fixture', 1);
  try {
    vi.setSystemTime(NOW);
    replica.absorb(dualOps([...typeOps(), dualRow(1, [wren, ember], {
      until_at: NOW + 50, see_messages: 'both', shown: 'both', listed: 'both', posts: 'both',
      present: { authorship: 'both' }, side: 'both', one_shown: 'off',
    }), front(wren)]), '[]');
    const p = JSON.parse(replica.projection()) as Projection;
    const row = (fields: Record<string, unknown>) => ({ fields, exists: true });
    p.rows.space = { s: row({ kind: 'internal', owner_account_id: ME }) };
    p.rows.channel = { c: row({ space_id: 's', kind: 'member_dm', member_ids: [ember] }) };
    const message = { id: 'msg', channel_id: 'c', account_id: ME, visibility: { mode: 'members', member_ids: [ember] } } as MessageRow;
    const search = searchView(p, ME);
    const strict = searchView({ ...p, rows: { ...p.rows, pref: { ...p.rows.pref,
      [`${ME}||chat.hide_private`]: row({ value: false }),
    } } }, ME);
    const channel = { id: 'c', name: 'test', archived: false, kind: 'member_dm', space_id: 's', member_ids: [ember] } as const;
    for (const live of [true, false]) {
      expect(chatShown(p, ME)({ ...channel, member_ids: [ember] })).toBe(live);
      expect(search(message)).toBe(live);
      expect(strict({ ...message, visibility: { mode: 'all' } })).toBe(live);
      expect(canSendNow(p, ME, 'c', [wren]).ok).toBe(live);
      expect(profilePostAuthors(p, ME, wren).has(ember)).toBe(live);
      expect(deviceIdentity(p, ME).query({ speakers: [wren] }).side?.includes(ember)).toBe(live);
      expect(audienceInfo(p, ME, [ember], [wren]).length > 0).toBe(live);
      expect(listedBeside(p, ME, wren).length > 0).toBe(live);
      expect(shownBody(p, ME).via.get(ember)).toBe(live ? wren : undefined);
      expect(purposePool(p, ME, ME, 'mentions').some(e => e.member === ember)).toBe(live);
      expect(channelReaders(p, ME, 'c', true, [], [wren, ember]).includes(ember)).toBe(live);
      expect(channelSpeaker(p, ME, 'c', { mode: 'front', members: [ember] }).includes(ember)).toBe(live);
      const pool = deviceIdentity(p, ME).query({ authorshipFront: ME }).authorship;
      expect(pool?.fronting?.some(f => f.member_id === ember && f.level === '')).toBe(live);
      vi.advanceTimersByTime(50);
    }
  } finally { replica.free(); vi.useRealTimers(); }
});

it('reads the counted speaker once across a swap, including sticky fallback', () => {
  vi.useFakeTimers();
  vi.setSystemTime(NOW);
  const replica = new WebReplica('fixture', 1);
  try {
    replica.absorb(dualOps([...typeOps(), dualRow(1, [who.kai, who.moss]), front(who.wren)], [{
      changes: [
        { mode: 'replaced', from: ['wren'], to: ['ember'] },
        { mode: 'replaced', from: ['ember'], to: ['wren'] },
      ],
    }]), '[]');
    const p = JSON.parse(replica.projection()) as Projection;
    const lineage = new Lineage(p, ME, NOW);
    const context = { mode: 'front' as const, members: [who.wren, who.ember] };
    for (const choices of [null, [who.kai], [who.wren]]) {
      expect(channelSpeaker(p, ME, 'c', context, lineage, choices)).toEqual([who.ember]);
    }
  } finally { replica.free(); vi.useRealTimers(); }
});

it('marks read-only inferred readers but respects chat exclusions', () => {
  const replica = new WebReplica('fixture', 1);
  const { wren, ember } = who;
  try {
    replica.absorb(dualOps([...typeOps(), dualRow(1, [wren, ember], {
      see: 'both', act: 'off', inseparable: false, present: { reading: 'both' },
    }), front(wren, who.moss)]), '[]');
    const p = JSON.parse(replica.projection()) as Projection;
    const row = (fields: Record<string, unknown>) => ({ fields, exists: true });
    p.rows.space = { s: row({ kind: 'dm', owner_account_id: ME }) };
    p.rows.channel = { c: row({ space_id: 's', kind: 'member_dm', member_ids: [wren] }) };
    expect(canSendNow(p, ME, 'c', [ember]).ok).toBe(false);
    expect(channelReaders(p, ME, 'c', true, [], [wren, ember, who.moss])).toEqual(['', wren, ember]);
    const blocked = { ...p, rows: { ...p.rows, pref: { [`${ME}||chat_exclude:c`]: row({ value: [ember] }) } } };
    expect(channelReaders(blocked, ME, 'c', true, [], [wren, ember])).toEqual(['', wren]);
    expect(readFileSync(new URL('./ui/Chat.svelte', import.meta.url), 'utf8')).toMatch(/channelReaders\([^)]*ownIds/);
  } finally { replica.free(); }
});

it('uses custom one_shown list decisions without inventing a Dual', () => {
  const replica = new WebReplica('fixture', 1);
  try {
    replica.absorb(dualOps([...typeOps(), dualRow(1, [who.wren, who.ember])]), '[]');
    const p = JSON.parse(replica.projection()) as Projection;
    const type = Object.values(p.rows.relationship_type)[0];
    delete type.fields.template;
    p.rows.relationship_type = { [rowId(9000)]: type };
    for (const row of Object.values(p.rows.relationship)) row.fields.type_id = rowId(9000);
    const display = dualsOf(p, ME, NOW)!;
    expect(display.live).toHaveLength(0);
    expect(display.list([{ id: who.wren }, { id: who.ember }])).toEqual([{ id: who.wren }]);
  } finally { replica.free(); }
});

// D-443. Only the thin bridge, and the type editor's form state (lib/type-editor.ts,
// IDENTITY_STEP2 §4), read resolved effect keys. Match optional access,
// bracket literals and destructuring too. The narrow exceptions are unrelated UI state.
function bypass(source: string, file = '') {
  const code = source.replace(/<style[^>]*>[\s\S]*?<\/style>/g, '')
    .replace(/\b(?:ed|this)\.act\(/g, '(');
  const clean = file === 'lib/front.svelte.ts' ? code.replace(/m\.present\b/g, '')
    : file === 'lib/sync/client.ts' ? code.replace(/[bm]\.act\b/g, '')
    : file === 'lib/chat-exclusions.ts' ? code.replace(/(?:opts|counted\?)\.inseparable\b/g, '') : code;
  const unrelated: Record<string, RegExp> = {
    'lib/lineage.ts': /f\.side\b/g,
    'lib/ui/AudienceChip.svelte': /listed\.shown\b/g,
    'lib/handles.ts': /own\.get\(m\.id\)\?\.shown/g,
    'lib/search.ts': /this\.posts\b/g,
    'lib/sync/snapshot.ts': /snapshot\.shown\b/g,
    'lib/ui/Chat.svelte': /query\(\{ speakers: roomIds \}\)\.side/g,
    'lib/ui/Profile.svelte': /get\(id\)\?\.shown/g,
    'lib/ui/HomeDashboard.svelte': /H\.shown\(|get\(self\.id\)\?\.shown/g,
    'lib/friends-feed.ts': /s\.posts\b|\{ account, posts \} of sources/g,
    'lib/ui/stage/StageText.svelte': /shown = \[\], own =/g,
    'lib/ui/JournalFriends.svelte': /s\.posts\b/g,
  };
  const text = unrelated[file] ? clean.replace(unrelated[file], '') : clean;
  const key = 'see_messages|see|act|present|inseparable|shown|listed|side|posts|one_shown';
  if (!new RegExp('\\b(' + key + ')\\b').test(text)) return false;
  if (new RegExp(String.raw`(?:(?<!\.)\.\s*|[\w\])?]\s*(?:\?\.)?\[\s*['"\x60])(?:${key})\b`).test(text)) return true;
  const script = file.endsWith('.svelte') ? Array.from(text.matchAll(/<script[^>]*>([\s\S]*?)<\/script>/g), m => m[1]).join('\n') : text;
  const tree = ts.createSourceFile('scan.ts', script, ts.ScriptTarget.Latest, true);
  const effect = new RegExp('^(' + key + ')$');
  function reads(node: ts.Node): boolean {
    if (ts.isBindingElement(node) && ts.isObjectBindingPattern(node.parent)
      && effect.test((node.propertyName ?? node.name).getText(tree).replace(/['"]/g, ''))) return true;
    return !!ts.forEachChild(node, child => reads(child) || undefined);
  }
  return reads(tree);
}

it('D-443 catches planted relationship reads outside the bridge', () => {
  for (const key of ['see', 'act', 'present', 'see_messages', 'inseparable', 'shown', 'listed', 'side', 'posts', 'one_shown']) {
    for (const read of [`row?.${key}`, `row['${key}']`, `const { ${key} } = row`, `row?.['${key}']`,
      `const { fields: { ${key} } } = row`, `function f({ ${key} }) {}`, `({ ${key} }) => true`]) expect(bypass(read), read).toBe(true);
  }
  const root = new URL('../', import.meta.url);
  expect(bypass('<script module></script><script>function f({ see }) {}</script>', 'two.svelte')).toBe(true);
  // subsystem-switches.ts writes these fields back whole, as fixtures/subsystem_switches says; it answers no access
  const files = readdirSync(root, { recursive: true }).map(f => String(f).replaceAll('\\', '/'))
    .filter(f => /\.(ts|svelte)$/.test(f) && !/\.test\.|\/testing\/|\/pkg\/|^lib\/(?:identity-device|type-editor|subsystem-switches)\.ts$/.test(f));
  expect(files.filter(f => bypass(readFileSync(new URL(f, root), 'utf8'), f))).toEqual([]);
});
