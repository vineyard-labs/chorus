import { readFileSync } from 'node:fs';
import { expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { dualOps, dualRow, front, rowId, typeOps } from './testing/dual-fixture';
import { ME, NOW, who } from './testing/lineage-fixture';
import { chatShown, deviceChatGuard } from './chat-visible';
import { searchView } from './search-view';
import type { MessageRow } from './data';
import type { Projection } from './sync/client';

it('resolves a changed Dual account chat list in one wasm call', async () => {
  await loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url)));
  const replica = new WebReplica('fixture', 1);
  const spy = vi.spyOn(core, 'identityResolve');
  try {
    const members = Array.from({ length: 500 }, (_, i) => rowId(1000 + i));
    members[0] = who.wren;
    replica.absorb(dualOps([...typeOps(), ...members.slice(0, 300).map((id, i) =>
      dualRow(i, [id, members[(i + 250) % 500]])), front(who.wren)]), '[]');
    const p = JSON.parse(replica.projection()) as Projection;
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
    p.rows.member = Object.fromEntries(members.map(id => [id, row({ name: id, account_id: ME })]));
    p.rows.space = { s: row({ kind: 'internal', owner_account_id: ME }) };
    const channels = members.slice(0, 200).map(id => ({
      id: 'c' + id, name: id, archived: false, kind: 'text' as const, space_id: 's', member_ids: [],
    }));
    p.rows.channel = Object.fromEntries(channels.map(c => [c.id, row(c)]));
    vi.spyOn(Date, 'now').mockReturnValue(NOW);
    const start = performance.now();
    const visible = channels.filter(chatShown(p, ME));
    console.log('Dual list pass (ms)', performance.now() - start);
    expect(visible).toHaveLength(200);
    expect(spy).toHaveBeenCalledTimes(1);
    const search = searchView(p, ME);
    const results = channels.filter(c => search({ id: c.id, account_id: ME, channel_id: c.id,
      visibility: { mode: 'all' } } as MessageRow));
    const guard = deviceChatGuard(p, ME);
    const speakers = members.filter(id => guard.maySpeak(channels[0], id));
    console.log('List, search and active composer pass (ms)', performance.now() - start);
    expect(results).toHaveLength(200);
    expect(speakers).toHaveLength(500);
    expect(spy.mock.calls.length).toBeLessThanOrEqual(3);
  } finally { replica.free(); vi.restoreAllMocks(); }
}, 60000);
