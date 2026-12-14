import { readFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { canEditSpace, canInvite, channelChanges, channelCreate, draftOf, draftProblem, existingMemberDm, existingPrivate, privateSides, roleIn } from './chat-manage';
import { canSendNow } from './chat-visible';
import { executeStagedSend, type SendSnapshot } from './chat-send';
import type { ChannelRow } from './data';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const ch = (id: string, kind: ChannelRow['kind'], member_ids?: string[], space_id = 's'): ChannelRow =>
  ({ id, space_id, kind, name: id, member_ids, archived: false });

describe('chat management', () => {
  it('allows one-member private DMs while internal member chats still need two', () => {
    const draft = { ...draftOf(undefined), name: 'Private', member_ids: ['kai'] };
    expect(draftProblem(draft, 'member_dm', 'dm')).toBeNull();
    expect(draftProblem(draft, 'member_dm', 'internal')).toBe('A members’ chat needs at least two members.');
    expect(draftProblem({ ...draft, member_ids: [] }, 'member_dm', 'dm')).toBeTruthy();
  });
  it('says whose a private chat is on each side', () => {
    const own = (id: string) => id.startsWith('ours:');
    expect(privateSides({ member_ids: ['ours:kai', 'robin'] }, { kind: 'dm' }, own)).toEqual({ mine: ['ours:kai'], theirs: ['robin'] });
    expect(privateSides({ member_ids: ['ours:kai'] }, { kind: 'internal' }, own)).toBeNull();
    // D-098 is for DM spaces only (D-155): kept to a member in a shared space is an ordinary channel
    expect(privateSides({ member_ids: ['ours:kai', 'robin'] }, { kind: 'shared' }, own)).toBeNull();
    expect(privateSides({}, { kind: 'dm' }, own)).toBeNull();
  });
  it('finds an existing private chat or members’ chat instead of making another', () => {
    const own = (id: string) => ['kai', 'june'].includes(id);
    const list = [ch('dm', 'text'), ch('p1', 'member_dm', ['kai', 'robin']), ch('p2', 'member_dm', ['kai', 'june'])];
    expect(existingPrivate(list, 's', 'kai', own)?.id).toBe('p1');
    expect(existingPrivate(list, 's', 'june', own)).toBeUndefined();
    expect(existingMemberDm([ch('b', 'member_dm', ['june', 'kai']), ch('a', 'member_dm', ['kai', 'june'])], 's', ['kai', 'june'])?.id).toBe('a');
    expect(existingMemberDm(list, 's', ['kai'])).toBeUndefined();
  });
  it('writes only what changed, and keeps a channel’s name as written', () => {
    const before = draftOf({ ...ch('c', 'text'), name: 'plans', topic: 'trips', member_ids: ['kai'] });
    expect(channelChanges(before, { ...before })).toEqual({});
    expect(channelChanges(before, { ...before, name: 'Big Plans ', member_ids: [] })).toEqual({ name: 'Big Plans', member_ids: null });
    expect(channelChanges(before, { ...before, topic: ' ', icon: '🌙', color: '#86BFA5' })).toEqual({ topic: null, icon: '🌙', color: '#86BFA5' });
    expect(channelChanges(before, { ...before, member_ids: ['june', 'kai', 'kai'] })).toEqual({ member_ids: ['june', 'kai'] });
    expect(channelChanges(before, { ...before, name: ' Café: plans & ideas!' })).toEqual({ name: 'Café: plans & ideas!' });
  });
  it('makes a new channel or members’ chat without empty fields', () => {
    const d = { ...draftOf(undefined), name: 'Movie night' };
    expect(channelCreate('home', d, 'text')).toEqual({ space_id: 'home', kind: 'text', name: 'Movie night' });
    expect(channelCreate('home', { ...d, name: 'Kai & June', member_ids: ['kai', 'june'] }, 'member_dm'))
      .toEqual({ space_id: 'home', kind: 'member_dm', name: 'Kai & June', member_ids: ['june', 'kai'] });
    expect(draftProblem({ ...d, name: '' }, 'text')).toMatch(/name/);
    expect(draftProblem({ ...d, member_ids: ['kai'] }, 'member_dm')).toMatch(/two members/);
    expect(draftProblem(d, 'text')).toBeNull();
  });
  it('knows who may change a space', () => {
    const info = { owner_account_id: 'o', accounts: [{ id: 'o' }, { id: 'a' }, { id: 'm' }] };
    const rows = { 's|a': { fields: { role: 'admin' } } };
    expect(roleIn(rows, 's', info, 'o')).toBe('owner');
    expect(roleIn(rows, 's', info, 'a')).toBe('admin');
    expect(roleIn(rows, 's', info, 'm')).toBe('member');
    expect(roleIn(rows, 's', { ...info, guest: true }, 'x')).toBeNull();
    expect(canEditSpace('shared', 'admin')).toBe(true);
    expect(canEditSpace('dm', 'owner')).toBe(false);
    expect(canInvite('shared', 'admin')).toBe(false);
    expect(canInvite('shared', 'owner')).toBe(true);
  });

  it('guards every send path through canSendNow across closed_for_us, attachment re-check, ended authors, and missing thread ancestry', () => {
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields, clocks: {} });
    const proj = (opts: { ended?: boolean; withParentMsg?: boolean } = {}): Projection => ({
      opaque: 1,
      fronts: { acct: { current: [{ subject_type: 'member', subject_id: 'wren', level: 'front', is_primary: true }] } },
      sets: { space_member: { 'dm1|{"account_id":"acct"}': true } },
      rows: {
        member: {
          wren: row({ id: 'wren', account_id: 'acct', name: 'Wren', deleted_at: null, archived_at: null }),
          other: row({ id: 'other', account_id: 'acct', name: 'Other', deleted_at: null, archived_at: null }),
        },
        space: { dm1: row({ id: 'dm1', kind: 'dm', name: 'Robin' }) },
        channel: {
          ch1: row({ id: 'ch1', space_id: 'dm1', kind: 'member_dm', name: 'Private', member_ids: ['wren'] }),
          th1: row({ id: 'th1', space_id: 'dm1', kind: 'thread', name: 'Thread', parent_message_id: 'pm1' }),
        },
        message: opts.withParentMsg === false ? {} : {
          pm1: row({ id: 'pm1', channel_id: 'ch1', account_id: 'acct', authors: ['wren'], text: 'root', entities: [], segments: [], occurred_at: 10 }),
        },
        remap: opts.ended ? { r1: row({ id: 'r1', account_id: 'acct', effective_at: 100, until_at: null, scope: 'partial', root_id: null, maintainer_id: null, reversed_at: null, hlc: '000000000001-0000-00000001' }) } : {},
        remap_entry: opts.ended ? { 'r1|e1': row({ remap_id: 'r1', entry_id: 'e1', position: 0, mode: 'ended', past: 'keep', counts: 'merged', handles: 'keep' }) } : {},
        remap_member: opts.ended ? { 'r1|e1|f0': row({ remap_id: 'r1', entry_id: 'e1', side: 'from', member_id: 'wren', position: 0 }) } : {},
      },
    } as unknown as Projection);

    // Before sync closure (e.g. when attachment staging starts), ch1 and th1 are open for wren
    expect(canSendNow(proj(), 'acct', 'ch1', ['wren'], { now: 200 }).ok).toBe(true);
    expect(canSendNow(proj(), 'acct', 'th1', ['wren'], { now: 200 }).ok).toBe(true);
    // Disallowed non-kept speaker fails
    expect(canSendNow(proj(), 'acct', 'ch1', ['other'], { now: 200 }).ok).toBe(false);
    // Missing thread parent ancestry fails closed
    expect(canSendNow(proj({ withParentMsg: false }), 'acct', 'th1', ['wren'], { now: 200 }).ok).toBe(false);
    // Sync delivers ending remap while attachment finishes staging -> latest projection refuses ch1 and th1
    const closed = canSendNow(proj({ ended: true }), 'acct', 'ch1', ['wren'], { now: 200 });
    expect(closed.ok).toBe(false);
    expect(closed.reason).toBe("You can't write here any more.");
    expect(canSendNow(proj({ ended: true }), 'acct', 'th1', ['wren'], { now: 200 }).ok).toBe(false);
  });

  it('aborts staged send when switching channels or changing composer revision while deferred upload is in flight', async () => {
    const row = (fields: Record<string, unknown>) => ({ exists: true, fields, clocks: {} });
    const projection: Projection = {
      opaque: 1,
      fronts: { acct: { current: [{ subject_type: 'member', subject_id: 'wren', level: 'front', is_primary: true }] } },
      sets: { space_member: { 'sp1|{"account_id":"acct"}': true } },
      rows: {
        member: { wren: row({ id: 'wren', account_id: 'acct', name: 'Wren', deleted_at: null, archived_at: null }) },
        space: { sp1: row({ id: 'sp1', kind: 'internal', name: 'Home' }) },
        channel: {
          chA: row({ id: 'chA', space_id: 'sp1', kind: 'text', name: 'a' }),
          chB: row({ id: 'chB', space_id: 'sp1', kind: 'text', name: 'b' }),
        },
        message: {},
      },
    } as unknown as Projection;

    let activeChannel = 'chA';
    let switchSeq = 1;
    const composerByChannel = new Map<string, { text: string; visibilityMode: 'all' | 'system_only' | 'members' }>([
      ['chA', { text: 'photo caption in A', visibilityMode: 'all' }],
      ['chB', { text: 'private draft in B', visibilityMode: 'members' }],
    ]);
    const liveSignature = () => `${activeChannel}|${composerByChannel.get(activeChannel)?.text ?? ''}`;

    let releaseStage!: () => void;
    const deferred = new Promise<void>((resolve) => { releaseStage = resolve; });
    const emitted: { kind: string; scope: string; payload: Record<string, unknown> }[] = [];
    const cleared: string[] = [];

    const snap: SendSnapshot = {
      channelId: 'chA',
      scope: 'space:sp1',
      switchSeq: 1,
      signature: 'chA|photo caption in A',
      authors: ['wren'],
      text: 'photo caption in A',
      entities: [],
      pending: [{ file: new File(['abc'], 'a.png', { type: 'image/png' }), alt: 'alt A', spoiler: false }],
      cw: '',
      visibility: { mode: 'system_only' },
    };

    const run = executeStagedSend(snap, {
      stagePending: async (items) => {
        await deferred;
        return items.map((item) => ({
          blob_hash: 'h_a',
          filename: item.file.name,
          mime: item.file.type,
          size: item.file.size,
          alt_text: item.alt,
          is_spoiler: item.spoiler,
        }));
      },
      isLiveValid: () => activeChannel === snap.channelId && switchSeq === snap.switchSeq && liveSignature() === snap.signature,
      checkNow: () => canSendNow(projection, 'acct', snap.channelId, snap.authors),
      createOp: (kind, scope, _id, payload) => { emitted.push({ kind, scope, payload }); },
      newId: (() => { let n = 0; return () => `id_${++n}`; })(),
      clearSnapDraft: (channelId) => { cleared.push(channelId); composerByChannel.delete(channelId); },
    });

    activeChannel = 'chB';
    switchSeq++;
    releaseStage();
    const resSwitched = await run;
    expect(resSwitched.aborted).toBe(true);
    expect(emitted).toEqual([]);
    expect(cleared).toEqual([]);
    expect(composerByChannel.get('chB')).toEqual({ text: 'private draft in B', visibilityMode: 'members' });
    expect(composerByChannel.get('chA')).toEqual({ text: 'photo caption in A', visibilityMode: 'all' });

    activeChannel = 'chA';
    switchSeq++;
    const snap2: SendSnapshot = { ...snap, switchSeq: 3 };
    const okRes = await executeStagedSend(snap2, {
      stagePending: async (items) => items.map((item) => ({
        blob_hash: 'h_a', filename: item.file.name, mime: item.file.type, size: item.file.size, alt_text: item.alt, is_spoiler: item.spoiler,
      })),
      isLiveValid: () => activeChannel === snap2.channelId && switchSeq === snap2.switchSeq && liveSignature() === snap2.signature,
      checkNow: () => canSendNow(projection, 'acct', snap2.channelId, snap2.authors),
      createOp: (kind, scope, _id, payload) => { emitted.push({ kind, scope, payload }); },
      newId: (() => { let n = 0; return () => `id2_${++n}`; })(),
      clearSnapDraft: (channelId) => { cleared.push(channelId); composerByChannel.delete(channelId); },
    });
    expect(okRes.sent).toBe(true);
    expect(emitted.map((e) => e.kind)).toEqual(['attachment.create', 'message.send']);
    expect(emitted[1].payload.text).toBe('photo caption in A');
    expect(emitted[1].payload.visibility).toEqual({ mode: 'system_only' });
    expect(cleared).toEqual(['chA']);
    expect(composerByChannel.get('chB')).toEqual({ text: 'private draft in B', visibilityMode: 'members' });
  });
});
