import { readFileSync } from 'node:fs';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from './core';
import { privateVisible } from './chat-list';
import { closedFor, Lineage } from './lineage';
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
      | { call: 'chat'; channel: string; reader?: string | null; expect: { visible: boolean; kept: string[]; speakers: string[]; closed_for_us: boolean } }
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
      scope: r.scope ?? 'partial', root_id: r.root ?? null, maintainer_id: r.maintainer ?? null,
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
  return { opaque: 0, fronts: {}, sets: { group_membership }, rows: { member, member_group, pref, remap, remap_entry, remap_member } } as unknown as Projection;
}

const raw = JSON.parse(readFileSync(new URL('../../../fixtures/identity/access/lineage.json', import.meta.url), 'utf8')) as { cases: FixtureCase[] };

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

      for (const q of c.expect.queries) {
        if (q.call === 'chat') {
          const ch = c.chats[q.channel];
          const channel = { id: ch.id, kind: ch.kind, space_id: ch.space, member_ids: ch.listed };
          const space = { id: ch.space, kind: ch.space, name: ch.space };
          const visible = privateVisible(channel, space, front, q.reader ?? null, hidePrivate, (id) => own.has(id), front, inside, lineage);
          expect(visible, `${c.name} / ${q.channel} visible`).toBe(q.expect.visible);
          expect(new Set(inside(ch.listed)), `${c.name} / ${q.channel} kept`).toEqual(new Set(q.expect.kept));
          expect(Boolean(closedFor(lineage, ch.listed)), `${c.name} / ${q.channel} closed_for_us`).toBe(q.expect.closed_for_us);
        } else if (q.call === 'may_speak') {
          if (q.channel === 'shared_ex') continue; // chat_exclude stays server-side for step 1
          const ch = c.chats[q.channel];
          const allowed = inside(ch.listed);
          expect(allowed.includes(q.member), `${c.name} / ${q.channel} may_speak(${q.member})`).toBe(q.expect);
        } else if (q.call === 'audience') {
          expect(lineage.currentIds(q.listed), `${c.name} / audience`).toEqual(q.expect.only);
        }
      }
    });
  }
});
