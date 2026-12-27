import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { channels } from './data';
import { canSendNow, chatShown, privacyChannel, privateChatState } from './chat-visible';
import type { Projection } from './sync/client';

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
function fixture(): Projection {
  return { rows: { space: { s: row({ kind: 'dm' }) }, member: { kai: row({ name: 'Kai' }) },
    channel: { private: row({ kind: 'member_dm', space_id: 's', member_ids: ['kai'] }) }, message: {} },
    sets: {}, fronts: {}, opaque: 0 } as unknown as Projection;
}
describe('private chat ancestry', () => {
  it('fails closed for missing channels, missing parents and tombstoned private channels', () => {
    const p = fixture();
    p.rows.channel.thread = row({ kind: 'thread', space_id: 's', parent_message_id: 'missing' });
    expect(chatShown(p, 'me')(undefined)).toBe(false);
    expect(chatShown(p, 'me')(channels(p).find((c) => c.id === 'thread'))).toBe(false);
    p.rows.channel.private.fields.deleted_at = 1;
    expect(chatShown(p, 'me')(channels(p).find((c) => c.id === 'private'))).toBe(false);
  });
  it('inherits private speakers and visibility through arbitrarily deep valid ancestry', () => {
    const p = fixture();
    let parent = 'private';
    for (let i = 0; i < 8; i++) {
      p.rows.message[`m${i}`] = row({ channel_id: parent, text: 'x' });
      p.rows.channel[`t${i}`] = row({ kind: 'thread', space_id: 's', parent_message_id: `m${i}` });
      parent = `t${i}`;
    }
    const c = channels(p).find((c) => c.id === parent);
    expect(privacyChannel(p, c)?.member_ids).toEqual(['kai']);
    expect(chatShown(p, 'me')(c)).toBe(false);
    const cyclic = structuredClone(p);
    cyclic.rows.message.m0.fields.channel_id = 't7';
    expect(privacyChannel(cyclic, c)).toBeUndefined();
    expect(chatShown(cyclic, 'me')(c)).toBe(false);
  });
  it('refuses cross-space ancestry', () => {
    const p = fixture();
    p.rows.message.m = row({ channel_id: 'private', text: 'x' });
    p.rows.channel.thread = row({ kind: 'thread', space_id: 'other', parent_message_id: 'm' });
    expect(privacyChannel(p, channels(p).find((c) => c.id === 'thread'))).toBeUndefined();
  });
});

describe('a private chat whose members ended (§4.5)', () => {
  beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  const remap = (id: string, from: string, maintainer: string | null, more: Record<string, unknown> = {}) => ({ id, from, maintainer, more });
  function chat(listed: string[], remaps: ReturnType<typeof remap>[], here = 'mox', kind = 'dm'): Projection {
    const own = Object.fromEntries(['kai', 'june', 'mox', 'ned'].map((id) => [id, row({ id, account_id: 'me', name: id })]));
    return {
      opaque: 0, sets: {}, fronts: { me: { current: [{ subject_type: 'member', subject_id: here, level: 'front', is_primary: true }], switches: [], intervals: [] } },
      rows: {
        member: { ...own, theirs: row({ id: 'theirs', account_id: 'them', created_by_account_id: 'them', name: 'Robin' }) },
        space: { s: row({ id: 's', kind }) },
        channel: { c: row({ id: 'c', kind: 'member_dm', space_id: 's', member_ids: listed }), t: row({ id: 't', kind: 'thread', space_id: 's', parent_message_id: 'm' }) },
        message: { m: row({ id: 'm', channel_id: 'c', text: 'x' }) },
        remap: Object.fromEntries(remaps.map((r, i) => [r.id, row({ id: r.id, account_id: 'me', effective_at: 100 + i, until_at: null, scope: 'partial', maintainer_id: r.maintainer, companion_ids: [], reversed_at: null, hlc: `00000000000${i + 1}-0000-00000001`, ...r.more })])),
        remap_entry: Object.fromEntries(remaps.map((r) => [`${r.id}|e`, row({ remap_id: r.id, entry_id: 'e', position: 0, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' })])),
        remap_member: Object.fromEntries(remaps.map((r) => [`${r.id}|e|f`, row({ remap_id: r.id, entry_id: 'e', side: 'from', member_id: r.from, position: 0 })])),
      },
    } as unknown as Projection;
  }
  const state = (p: Projection, id = 'c') => privateChatState(p, 'me', channels(p).find((c) => c.id === id), 1000);
  const sends = (p: Projection, who: string, id = 'c') => canSendNow(p, 'me', id, [who], { now: 1000 }).ok;

  it('is open, closed, kept, and closed again once the remap that kept it is reversed or over', () => {
    const open = chat(['kai'], []);
    expect(state(open)).toEqual({ closed: null, keptOpen: null, members: ['kai'] });
    expect(sends(open, 'mox')).toBe(false);
    const closed = chat(['kai'], [remap('r1', 'kai', null)]);
    expect(state(closed)).toEqual({ closed: { memberIds: ['kai'], remapId: 'r1' }, keptOpen: null, members: [] });
    expect(canSendNow(closed, 'me', 'c', ['mox'], { now: 1000 }).reason).toBe("You can't write here any more.");
    const kept = chat(['kai'], [remap('r1', 'kai', 'mox')]);
    expect(state(kept)).toEqual({ closed: null, keptOpen: { by: ['mox'], memberIds: ['kai'], remapId: 'r1' }, members: ['mox'] });
    expect(state(kept, 't')).toEqual(state(kept));
    expect([sends(kept, 'mox'), sends(kept, 'mox', 't'), sends(kept, 'ned'), sends(kept, 'kai')]).toEqual([true, true, false, false]);
    // mox ended later and named ned; then that remap is reversed: mox keeps it again
    const on = [remap('r1', 'kai', 'mox'), remap('r2', 'mox', 'ned')];
    expect(state(chat(['kai'], on, 'ned')).keptOpen).toEqual({ by: ['ned'], memberIds: ['kai'], remapId: 'r1' });
    expect(state(chat(['kai'], [on[0], remap('r2', 'mox', 'ned', { reversed_at: 5 })])).keptOpen?.by).toEqual(['mox']);
    // the remap with the maintainer is reversed while another still ends kai: closed
    const back = chat(['kai'], [remap('r1', 'kai', 'mox', { reversed_at: 5 }), remap('r2', 'kai', null)]);
    expect(state(back)).toEqual({ closed: { memberIds: ['kai'], remapId: 'r2' }, keptOpen: null, members: [] });
    expect(sends(back, 'mox')).toBe(false);
    expect(state(chat(['kai'], [remap('r1', 'kai', 'mox', { reversed_at: 5 })])).closed).toBeNull();
  });

  it('names everyone who ended, and each maintainer once', () => {
    const p = chat(['kai', 'june', 'theirs'], [remap('r1', 'kai', 'mox'), remap('r2', 'june', 'ned')]);
    expect(state(p).keptOpen).toEqual({ by: ['mox', 'ned'], memberIds: ['kai', 'june'], remapId: 'r1' });
    expect(state(chat(['kai', 'june'], [remap('r1', 'kai', 'mox'), remap('r2', 'june', 'mox')])).keptOpen?.by).toEqual(['mox']);
  });

  it('leaves no room for the maintainer beside a listed member who is there, or where nobody is listed', () => {
    const p = chat(['kai', 'june'], [remap('r1', 'kai', 'mox')]);
    expect(state(p)).toEqual({ closed: null, keptOpen: null, members: ['june'] });
    expect(sends(p, 'mox')).toBe(false);
    expect(state(chat([], [remap('r1', 'kai', 'mox')]))).toEqual({ closed: null, keptOpen: null, members: [] });
    expect(privateChatState(p, 'me', undefined)).toEqual({ closed: null, keptOpen: null, members: [] });
  });

  it('leaves out who a maintainer became once they are deleted', () => {
    const p = chat(['kai'], [remap('r1', 'kai', 'mox'), remap('r2', 'mox', null)], 'ned');
    p.rows.remap_entry['r2|e'].fields.mode = 'replaced';
    ['june', 'ned'].forEach((id, position) => { p.rows.remap_member[`r2|e|t${position}`] = row({ remap_id: 'r2', entry_id: 'e', side: 'to', member_id: id, position }) as never; });
    expect(state(p).keptOpen?.by).toEqual(['june', 'ned']);
    const gone = structuredClone(p);
    gone.rows.member.june.fields.deleted_at = 1;
    expect(state(gone).keptOpen?.by).toEqual(['ned']);
  });

  it('shows nothing of it to the other side of the chat', () => {
    const p = chat(['kai', 'theirs'], [remap('r1', 'kai', 'mox')]);
    const c = channels(p).find((x) => x.id === 'c');
    expect(state(p).keptOpen?.by).toEqual(['mox']);
    expect(privateChatState(p, 'them', c, 1000)).toEqual({ closed: null, keptOpen: null, members: ['theirs'] });
  });

  it('names only the maintainer, not who sees the chat through them', () => {
    const p = chat(['kai'], [remap('r1', 'kai', 'mox')]);
    p.rows.member_group = { g: row({ id: 'g', account_id: 'me', kind: 'subsystem', name: 'G' }) };
    p.rows.pref = { 'me||member_subsystem:mox': row({ account_id: 'me', key: 'member_subsystem:mox', value: 'g' }) };
    p.sets.group_membership = { [`g|${JSON.stringify({ member_id: 'ned' })}`]: true };
    expect(sends(p, 'ned')).toBe(true);
    expect(state(p).keptOpen?.by).toEqual(['mox']);
    expect(state(p).members).toEqual(['mox']);
  });
});

it('one function says whether a private chat closed for us (D-443)', () => {
  const root = fileURLToPath(new URL('./', import.meta.url));
  const askers: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (statSync(path).isDirectory()) { if (!['core', 'testing'].includes(name)) walk(path); }
      else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name) && /\bclosedFor\(|\bclosed_for_us\b|\bmaintainersOf\(/.test(readFileSync(path, 'utf8').replace(/\/\*[\s\S]*?\*\/|\/\/.*/g, '')))
        askers.push(path.slice(root.length).replaceAll('\\', '/'));
    }
  };
  walk(root);
  expect(askers.sort()).toEqual(['chat-visible.ts', 'lineage.ts']);
});
