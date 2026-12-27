import { readFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { privateVisible } from './chat-list';
import { memberVisible } from './hidden';
import { privateSides } from './chat-manage';
import { members as liveMembers } from './data';
import { canSpeakInChat, chatShown, privateChatState, privateSpeakers, visibleReaders } from './chat-visible';
import { channels } from './data';
import { useResolver } from './duals';
import { Lineage, resolveMemberPool } from './lineage';
import { roomSpeakers } from './room-speakers';
import { chatMembers } from './subsystems';
import type { Projection } from './sync/client';

type Row = { exists: boolean; fields: Record<string, unknown> };
type FixtureEntry = { id: string; from: string[]; to: string[]; mode: string; past?: string; counts?: unknown; handles?: unknown };
type FixtureRemap = { id: string; effective_at: number; until_at?: number | null; scope?: string; root?: string | null; maintainer?: string | null; reversed?: boolean; hlc?: string; entries: FixtureEntry[] };
type FixtureCase = {
  name: string;
  config: {
    account_id: string;
    members: Record<string, { id: string; name?: string; archived?: boolean; deleted?: boolean }>;
    groups?: Record<string, { id: string; kind: string; members: string[] }>;
    prefs?: { hide_private?: boolean; member_subsystem?: Record<string, [string, string]>; chat_exclude?: Record<string, unknown> };
    lineage: { remaps: FixtureRemap[] };
  };
  at: number;
  presence: { fronts: Record<string, { own?: { subject_type: string; subject_id: string; layer_id: string; is_primary: boolean }[] }> };
  chats: Record<string, { id: string; kind: string; space: string; listed: string[] }>;
  expect: {
    queries: (
      | { call: 'chat'; channel: string; reader?: string | null; expect: { visible: boolean; kept: string[]; speakers: string[]; closed_for_us: boolean; why?: Record<string, unknown>[] } }
      | { call: 'may_speak'; channel: string; member: string; expect: boolean }
      | { call: 'audience'; listed: string[]; expect: { only: string[] } }
    )[];
  };
};

const row = (fields: Record<string, unknown>): Row => ({ exists: true, fields });

function buildProjection(c: FixtureCase): Projection {
  const accountId = c.config.account_id;
  const member: Record<string, Row> = {};
  for (const [id, m] of Object.entries(c.config.members)) {
    member[id] = row({ id, account_id: accountId, name: m.name ?? id, archived_at: m.archived ? 1 : null, deleted_at: m.deleted ? 1 : null });
  }
  const member_group: Record<string, Row> = {};
  const group_membership: Record<string, boolean> = {};
  for (const [gid, g] of Object.entries(c.config.groups ?? {})) {
    member_group[gid] = row({ id: gid, account_id: accountId, kind: g.kind });
    for (const mid of g.members) group_membership[`${gid}|${JSON.stringify({ member_id: mid })}`] = true;
  }
  const pref: Record<string, Row> = {};
  for (const [mid, [gid]] of Object.entries(c.config.prefs?.member_subsystem ?? {})) {
    pref[`${accountId}||member_subsystem:${mid}`] = row({ account_id: accountId, key: `member_subsystem:${mid}`, value: gid });
  }
  const remap: Record<string, Row> = {};
  const remap_entry: Record<string, Row> = {};
  const remap_member: Record<string, Row> = {};
  c.config.lineage.remaps.forEach((r, ri) => {
    remap[r.id] = row({
      id: r.id, account_id: accountId, effective_at: r.effective_at, until_at: r.until_at ?? null,
      scope: r.scope ?? 'partial', root_id: r.root ?? null, maintainer_id: r.maintainer ?? null, companion_ids: [],
      reversed_at: r.reversed ? 1 : null, hlc: r.hlc || `${(ri + 1).toString(16).padStart(12, '0')}-0000-00000001`,
    });
    r.entries.forEach((e, ei) => {
      remap_entry[`${r.id}|${e.id}`] = row({
        remap_id: r.id, entry_id: e.id, position: ei, mode: e.mode,
        past: e.past ?? 'keep', counts: typeof e.counts === 'string' ? e.counts : 'merged', handles: typeof e.handles === 'string' ? e.handles : 'keep',
      });
      e.from.forEach((m, i) => {
        remap_member[`${r.id}|${e.id}|from|${i}`] = row({ remap_id: r.id, entry_id: e.id, side: 'from', member_id: m, position: i });
      });
      e.to.forEach((m, i) => {
        remap_member[`${r.id}|${e.id}|to|${i}`] = row({ remap_id: r.id, entry_id: e.id, side: 'to', member_id: m, position: i });
      });
    });
  });
  for (const [chat, ids] of Object.entries(c.config.prefs?.chat_exclude ?? {})) {
    pref[`${accountId}||chat_exclude:${chat}`] = row({ account_id: accountId, key: `chat_exclude:${chat}`, value: ids });
  }
  const space: Record<string, Row> = {};
  const channel: Record<string, Row> = {};
  for (const ch of Object.values(c.chats)) {
    space[ch.space] = row({ id: ch.space, kind: ch.space, name: ch.space });
    channel[ch.id] = row({ id: ch.id, kind: ch.kind, space_id: ch.space, name: ch.id, member_ids: ch.listed });
  }
  const current = (c.presence.fronts[accountId]?.own ?? []).map((e) => ({ ...e, level: e.layer_id }));
  return { opaque: 0, fronts: { [accountId]: { current, switches: [], intervals: [] } }, sets: { group_membership },
    rows: { member, member_group, pref, remap, remap_entry, remap_member, space, channel, message: {} } } as unknown as Projection;
}

const read = (file: string) => JSON.parse(readFileSync(new URL(`../../../fixtures/identity/access/${file}.json`, import.meta.url), 'utf8')) as { cases: FixtureCase[] };
const raw = read('lineage');

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

describe('identity/access/lineage.json conformance on web', () => {
  for (const c of raw.cases) {
    it(c.name, () => {
      const p = buildProjection(c);
      const accountId = c.config.account_id;
      const lineage = new Lineage(p, accountId, c.at);
      const front = (c.presence.fronts[accountId]?.own ?? []).map((e) => ({
        subject_type: e.subject_type, subject_id: e.subject_id, level: e.layer_id, is_primary: e.is_primary,
      }));
      const own = new Set(Object.keys(c.config.members));
      const hidePrivate = c.config.prefs?.hide_private ?? true;
      const inside = chatMembers(p, accountId, lineage);
      const liveTargets = new Set(lineage.currentIds(liveMembers(p).map((m) => m.id)));
      const liveSenders = (ch: { id: string; kind: string; space_id: string; member_ids: string[] }) => {
        const space = { id: ch.space_id, kind: ch.space_id, name: ch.space_id };
        const sides = privateSides(ch as never, space as never, (id) => own.has(id));
        const closed = privateChatState(p, accountId, channels(p).find((x) => x.id === ch.id), c.at).closed !== null;
        if (closed) return { closed, senders: [] as string[] };
        const allowed = sides?.mine.length ? inside(sides.mine) : null;
        const senders = liveMembers(p)
          .filter((m) => !m.archived && !m.deleted && (allowed ? allowed.includes(m.id) : liveTargets.has(m.id)))
          .map((m) => m.id);
        return { closed, senders };
      };

      for (const q of c.expect.queries) {
        if (q.call === 'chat') {
          const ch = c.chats[q.channel];
          const channel = { id: ch.id, kind: ch.kind, space_id: ch.space, member_ids: ch.listed };
          const space = { id: ch.space, kind: ch.space, name: ch.space };
          const visible = privateVisible(channel, space, front, q.reader ?? null, hidePrivate, (id) => own.has(id), front, inside, lineage);
          expect(visible, `${c.name} / ${q.channel} visible`).toBe(q.expect.visible);
          expect(new Set(inside(ch.listed)), `${c.name} / ${q.channel} kept`).toEqual(new Set(q.expect.kept));
          const { closed, senders } = liveSenders(channel);
          expect(closed, `${c.name} / ${q.channel} closed_for_us`).toBe(q.expect.closed_for_us);
          if (ch.space === 'dm' || closed) {
            expect(new Set(senders), `${c.name} / ${q.channel} speakers`).toEqual(new Set(q.expect.speakers));
          }
          const resolvedFront = resolveMemberPool(lineage, front.map((e) => ({ member_id: e.subject_id, is_primary: e.is_primary, level: e.level })));
          const chipIds = roomSpeakers({ mode: 'front', members: [] }, {
            fronting: front.map((e) => ({ member_id: e.subject_id, is_primary: e.is_primary, level: e.level })),
            lastAuthors: [],
            writable: (id) => senders.includes(id),
            resolve: (id) => lineage.current(id),
          });
          for (const id of chipIds) expect(senders).toContain(id);
          if (closed) expect(chipIds).toEqual([]);
          else if (ch.space === 'dm' && resolvedFront.some((f) => senders.includes(f.member_id))) {
            expect(chipIds.length).toBeGreaterThan(0);
          }
        } else if (q.call === 'may_speak') {
          // Deferred step 1 scope: chat_exclude (`shared_ex`) is server-side until I3g/step 2.
          if (q.channel === 'shared_ex') continue;
          const ch = c.chats[q.channel];
          const channel = { id: ch.id, kind: ch.kind, space_id: ch.space, member_ids: ch.listed };
          const { senders } = liveSenders(channel);
          expect(senders.includes(q.member), `${c.name} / ${q.channel} may_speak(${q.member})`).toBe(q.expect);
        } else if (q.call === 'audience') {
          expect(lineage.currentIds(q.listed), `${c.name} / audience`).toEqual(q.expect.only);
          const msg = { visibility: { mode: 'members', member_ids: q.listed } };
          for (const id of own) {
            expect(memberVisible(msg, 'internal', [], id, lineage, (m) => own.has(m)), `${c.name} / audience visible(${id})`).toBe(q.expect.only.includes(id));
          }
        }
      }
    });
  }
});

// §4.5 (I3m): what the app itself asks, with nothing of the maintainer worked out here.
describe('identity/access/maintainer.json conformance on web', () => {
  for (const c of read('maintainer').cases) {
    it(c.name, () => {
      const p = buildProjection(c);
      const me = c.config.account_id;
      const own = Object.keys(c.config.members);
      expect(useResolver(p, me)).toBe(true);
      for (const q of c.expect.queries) {
        if (q.call === 'audience') { expect(new Lineage(p, me, c.at).currentIds(q.listed)).toEqual(q.expect.only); continue; }
        const channel = channels(p).find((x) => x.id === q.channel)!;
        const speaks = (id: string) => canSpeakInChat(p, me, channel.id, id, { now: c.at });
        if (q.call === 'may_speak') { expect(speaks(q.member), `${q.channel} may_speak(${q.member})`).toBe(q.expect); continue; }
        expect(chatShown(p, me, q.reader ?? null)(channel), `${q.channel} visible`).toBe(q.expect.visible);
        if (q.expect.visible) expect(visibleReaders(p, me, channel.id, own), `${q.channel} kept`).toEqual(q.expect.kept);
        expect(privateSpeakers(p, me, channel.id, q.reader ?? null), `${q.channel} speakers`).toEqual(q.expect.speakers);
        if (channel.space_id === 'dm') expect(own.filter(speaks), `${q.channel} who may speak now`).toEqual(q.expect.visible ? q.expect.speakers : []);
        const state = privateChatState(p, me, channel, c.at);
        expect(state.closed !== null, `${q.channel} closed_for_us`).toBe(q.expect.closed_for_us);
        const stands = q.expect.why!.some((w) => 'maintainer' in w);
        expect(state.keptOpen, `${q.channel} kept open`).toEqual(stands ? { by: q.expect.kept, memberIds: channel.member_ids, remapId: expect.any(String) } : null);
        expect(state.members, `${q.channel} members`).toEqual(q.expect.kept);
      }
    });
  }
});
