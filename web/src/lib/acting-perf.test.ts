import { readFileSync } from 'node:fs';
import { expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { dualOps, dualRow, front, rowId, typeOps } from './testing/dual-fixture';
import { ME, NOW, who } from './testing/lineage-fixture';
import { chatShown, deviceChatGuard } from './chat-visible';
import { applyDelta } from './sync/delta';
import { deviceIdentity } from './identity-device';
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
    // Search forces private membership even when the list preference is off.
    p.rows.pref = { '||chat.hide_private': row({ value: false }) };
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
    spy.mockClear();
    const sent = performance.now();
    const next = applyDelta(p, { rows: { message: { sent: row({ channel_id: channels[0].id, body: 'hi' }) } },
      sets: {}, fronts: {}, reviews: {}, opaque: 0, full: false });
    const list = channels.filter(chatShown(next, ME));
    const find = searchView(next, ME);
    const hits = channels.filter(c => find({ id: c.id, account_id: ME, channel_id: c.id,
      visibility: { mode: 'all' } } as MessageRow));
    const active = deviceChatGuard(next, ME);
    const allowed = members.filter(id => active.maySpeak(channels[0], id));
    const elapsed = performance.now() - sent;
    console.log('Message delta and warm readers (ms)', elapsed);
    expect([list.length, hits.length, allowed.length]).toEqual([200, 200, 500]);
    expect(spy).not.toHaveBeenCalled();
    if (process.env.PERF) expect(elapsed).toBeLessThan(50);
    const threaded = { ...next, rows: { ...next.rows, channel: { ...next.rows.channel,
      t: row({ kind: 'thread', space_id: 's', parent_message_id: 'sent' }) } } };
    const before = deviceIdentity(threaded, ME);
    const removed = applyDelta(threaded, { rows: { message: { sent: null } },
      sets: {}, fronts: {}, reviews: {}, opaque: 0, full: false });
    expect(deviceIdentity(removed, ME)).not.toBe(before);
  } finally { replica.free(); vi.restoreAllMocks(); }
}, 60000);
