// IDENTITY §11.5: the identity call cases (fixtures/identity/*/*.json with a `call`) and resolver
// cases (no `call`) through the actual wasm bridge, the same vectors chorus-core's
// tests/identity.rs and Android's IdentityConformanceTest run. Resolver cases now run through
// `identityResolve` too, using the same fixture-to-wire mapping as Rust conformance.
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import * as wasm from './pkg/chorus_wasm.js';
import { fixtureCore, loadFixtureCore } from '../testing/fixture-core';
import {
  core,
  loadCore,
  type IdentityCfg,
  type IdentityMoment,
  type IdentityQuery,
  type IdentityResolution,
  type Json,
  type LineageReading,
  type RelationTemplates,
} from './index';

interface CallCase { name: string; why: string; call: string; input: Record<string, unknown>; expect: unknown }
it('answers every shared relationship case (fixtures/relationship_picker.json)', () => {
  const cases = JSON.parse(readFileSync(new URL('../../../../fixtures/relationship_picker.json', import.meta.url), 'utf8')) as { name: string; call?: string; input: unknown; output: unknown }[];
  expect(cases.length).toBeGreaterThan(30);
  for (const c of cases) expect(c.call === 'rows' ? core.relationshipRows(c.input) : core.relationshipPicker(c.input), c.name).toEqual(c.output);
});
interface ResolverQuery {
  call: string;
  channel?: string;
  member?: string;
  speakers?: string[];
  reader?: string | null;
  listed?: string[] | null;
  expect: unknown;
}
interface ResolverCase {
  name: string;
  why: string;
  config: Json;
  at?: number;
  presence?: Json;
  chats?: Json;
  reader?: string | null;
  expect: { counted: Record<string, unknown>; closed?: string[][]; queries?: ResolverQuery[] };
}

const root = new URL('../../../../fixtures/identity/', import.meta.url);
const callCases: { file: string; c: CallCase }[] = [];
const resolverCases: { file: string; c: ResolverCase }[] = [];
function collect(dir: URL, prefix: string) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (entry.name === 'held' || entry.name === 'records') continue;
      collect(new URL(`${entry.name}/`, dir), `${prefix}${entry.name}/`);
    } else if (
      entry.name.endsWith('.json') &&
      entry.name !== 'dual_groups.json' &&
      entry.name !== 'release_plan.json' &&
      entry.name !== 'one_shown_external.json'
    ) {
      const file = `${prefix}${entry.name}`;
      const data = JSON.parse(readFileSync(new URL(entry.name, dir), 'utf8')) as {
        cases?: Record<string, unknown>[];
      };
      for (const c of data.cases ?? []) {
        if (typeof c.call === 'string') callCases.push({ file, c: c as unknown as CallCase });
        else if ('config' in c) resolverCases.push({ file, c: c as unknown as ResolverCase });
      }
    }
  }
}
collect(root, '');
const byName = (a: { file: string; c: { name: string } }, b: { file: string; c: { name: string } }) =>
  `${a.file}:${a.c.name}`.localeCompare(`${b.file}:${b.c.name}`);
callCases.sort(byName);
resolverCases.sort(byName);

it('preview bridge matrix', () => {
  const cases = JSON.parse(readFileSync(new URL('../../../../fixtures/identity_preview/cases.json', import.meta.url), 'utf8'));
  for (const c of cases) {
    const call = c.kind === 'type' ? wasm.identityPreviewType : wasm.identityPreviewRelation;
    expect(JSON.parse(call(JSON.stringify(c.cfg), JSON.stringify(c.moment), JSON.stringify(c.change)))).toMatchObject(c.expect);
  }
});

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('./pkg/chorus_wasm_bg.wasm', import.meta.url))));
  await loadFixtureCore();
});

it('matches the device chat vectors through wasm', () => {
  const cases = JSON.parse(readFileSync(new URL('../device_chat/cases.json', root), 'utf8')) as Array<{
    name: string; cfg: IdentityCfg; moment: IdentityMoment; visible: boolean; speak: boolean; recorded?: boolean;
  }>;
  expect(cases.length).toBeGreaterThanOrEqual(26);
  for (const c of cases) {
    const dto = core.identityResolve(c.cfg, c.moment);
    expect(chatOf(dto)?.visible, c.name).toBe(c.visible);
    expect(dto.maySpeak, c.name).toBe(c.speak);
    expect(dto.recordedAllowed, c.name).toBe(c.recorded);
  }
});

describe('identity call cases through the actual wasm bridge', () => {
  it('finds the lineage and remap preview cases', () => {
    expect(callCases.filter(({ c }) => c.call.startsWith('lineage_')).length).toBeGreaterThan(0);
    expect(callCases.filter(({ c }) => c.call === 'remap_preview').length).toBeGreaterThan(0);
  });

  for (const { file, c } of callCases) {
    const input = c.input;
    const run = (): unknown => {
      switch (c.call) {
        case 'lineage_resolve':
          return fixtureCore.lineageResolve(input.rows, input.id as string, (input.written_at as number) ?? 0,
            input.at as number, input.reading as LineageReading);
        case 'lineage_resolve_many':
          return core.lineageResolveMany(input.rows, input.items as { id: string; written_at?: number }[],
            input.at as number, input.reading as LineageReading);
        case 'count_groups':
          return core.countGroups(input.rows, input.chips as [string, number][][], input.at as number);
        case 'remap_preview':
          return core.remapPreview(input);
        default:
          throw new Error(`Unsupported identity call: ${c.call}`);
      }
    };
    it(`${file}: ${c.name}`, () => {
      expect(run()).toEqual(c.expect);
    });
  }
});

// The wrappers let core's error throw, as every other wrapper in index.ts does: a malformed call is
// a bug in the caller, never an empty answer.
describe('identity calls with malformed input throw', () => {
  const rows = { remaps: [], entries: [], members: [] };
  it('lineageResolve: rows that are not a lineage', () => {
    expect(() => fixtureCore.lineageResolve('not rows', 'a', 0, 0, 'current')).toThrow();
  });
  it('lineageResolve: an unknown reading', () => {
    expect(() => fixtureCore.lineageResolve(rows, 'a', 0, 0, 'sideways' as LineageReading)).toThrow();
  });
  it('lineageResolveMany: items that are not a list', () => {
    expect(() => core.lineageResolveMany(rows, { id: 'a' } as unknown as { id: string }[], 0, 'record')).toThrow();
  });
  it('countGroups: chips that are not votes', () => {
    expect(() => core.countGroups(rows, [['a']] as unknown as [string, number][][], 0)).toThrow();
  });
  it('remapPreview: input without a config or a remap', () => {
    expect(() => core.remapPreview({ at: 0 })).toThrow();
  });
});

const DTO_KEYS = [
  'counted', 'chatAccess', 'maySpeak', 'side', 'profilePosts', 'audience', 'listed', 'shown',
  'hiddenLists', 'hiddenFronts', 'dualGroups', 'closedCycles', 'nextExpiryMs',
];

function baseMoment(c: ResolverCase): IdentityMoment {
  return {
    at: c.at ?? 0,
    presence: c.presence ?? { layers: {}, fronts: {} },
    reader: c.reader ?? null,
    chats: c.chats ?? {},
  };
}

function queryMoment(c: ResolverCase, q: ResolverQuery) {
  const moment: IdentityMoment = { ...baseMoment(c) };
  let query: IdentityQuery;
  let outputKey: keyof IdentityResolution;
  let nullKeys: (keyof IdentityResolution)[];
  switch (q.call) {
    case 'chat':
      query = { channel: q.channel ?? null };
      if (q.reader != null) moment.reader = q.reader;
      outputKey = 'chatAccess';
      nullKeys = ['maySpeak', 'side', 'profilePosts', 'audience'];
      break;
    case 'may_speak':
      query = { channel: q.channel ?? null, member: q.member ?? null };
      // channel + member also request chatAccess and profilePosts; side/audience are absent.
      outputKey = 'maySpeak';
      nullKeys = ['side', 'audience'];
      break;
    case 'side':
      query = { speakers: q.speakers ?? [] };
      outputKey = 'side';
      nullKeys = ['chatAccess', 'maySpeak', 'profilePosts', 'audience'];
      break;
    case 'profile_posts':
      query = { member: q.member ?? null };
      outputKey = 'profilePosts';
      nullKeys = ['chatAccess', 'maySpeak', 'side', 'audience'];
      break;
    case 'audience':
      query = { listed: q.listed ?? null };
      outputKey = 'audience';
      nullKeys = ['chatAccess', 'maySpeak', 'side', 'profilePosts'];
      break;
    default:
      throw new Error(`Unsupported identity query: ${q.call}`);
  }
  moment.query = query;
  return { moment, outputKey, nullKeys };
}

describe('wasm_and_ffi_resolver_conformance', () => {
  it('collects the resolver cases for contains, access, relations and effects conditions', () => {
    expect(resolverCases.length).toBeGreaterThanOrEqual(116);
    const files = new Set(resolverCases.map(({ file }) => file));
    expect([...files].some((f) => f.startsWith('contains/'))).toBe(true);
    expect([...files].some((f) => f.startsWith('access/'))).toBe(true);
    expect([...files].some((f) => f.startsWith('relations/'))).toBe(true);
    expect(files.has('effects/conditions.json')).toBe(true);
    const queries = resolverCases.reduce((n, { c }) => n + (c.expect.queries?.length ?? 0), 0);
    expect(queries).toBeGreaterThanOrEqual(302);
  });

  for (const { file, c } of resolverCases) {
    it(`${file}: ${c.name}`, () => {
      const cfg: IdentityCfg = { config: c.config };
      const dto = core.identityResolve(cfg, baseMoment(c));
      expect(Object.keys(dto).sort()).toEqual([...DTO_KEYS].sort());
      const counted = c.expect.counted;
      expect(dto.counted).toEqual(counted);
      expect(dto.closedCycles).toEqual(c.expect.closed ?? []);
      expect(dto.shown).toEqual((counted.shown as unknown[] | undefined) ?? []);
      expect(dto.hiddenLists).toEqual((counted.hidden_lists as string[] | undefined) ?? []);
      expect(dto.hiddenFronts).toEqual((counted.hidden_fronts as Record<string, string[]> | undefined) ?? {});
      const edges = counted.edges as Record<string, unknown> | undefined;
      expect(dto.listed).toEqual((edges?.listed as unknown[] | undefined) ?? []);
      expect(Array.isArray(dto.dualGroups)).toBe(true);
      expect(dto.nextExpiryMs === null || Number.isInteger(dto.nextExpiryMs)).toBe(true);
      expect(dto.chatAccess).toBeNull();
      expect(dto.maySpeak).toBeNull();
      expect(dto.side).toBeNull();
      expect(dto.profilePosts).toBeNull();
      expect(dto.audience).toBeNull();
      for (const q of c.expect.queries ?? []) {
        const { moment, outputKey, nullKeys } = queryMoment(c, q);
        const got = core.identityResolve(cfg, moment) as unknown as Record<string, unknown>;
        expect(got[outputKey]).toEqual(q.expect);
        for (const key of nullKeys) expect(got[key]).toBeNull();
      }
    });
  }
});

function stableId(account: string, name: string): string {
  const bytes = createHash('sha256').update(`chorus.identity:${account}:${name}`).digest().subarray(0, 16);
  bytes[6] = (bytes[6] & 0x0f) | 0x80;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = Buffer.from(bytes).toString('hex');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}
const chatOf = (dto: IdentityResolution) => dto.chatAccess as { visible: boolean } | null;

describe('identityResolve DTO gaps and malformed inputs', () => {
  it('listed is ordered direct edges only and nextExpiryMs is timed_bounds', () => {
    const cfg = {
      account_id: 'acct',
      members: { a: { id: 'a' }, b: { id: 'b' }, c: { id: 'c' } },
      types: {
        overseer: {
          id: 'overseer', arity: 'group', directional: true, is_symmetric: false, transitive: true,
          exclusive: false, priority: 10, template: 'overseer', ends: { from: ['member'], to: ['member', 'group'] },
          effects: { listed: 'forward' },
        },
      },
      relations: [
        { id: 'r1', type_id: 'overseer', ends: [
          { role: 'from', kind: 'member', id: 'a' }, { role: 'to', kind: 'member', id: 'b' },
        ] },
        { id: 'r2', type_id: 'overseer', until_at: 500, ends: [
          { role: 'from', kind: 'member', id: 'b' }, { role: 'to', kind: 'member', id: 'c' },
        ] },
      ],
    };
    const dto = core.identityResolve({ config: cfg }, { at: 100, chats: {} });
    expect(dto.listed).toEqual([
      { from: 'a', to: 'b', relation: 'r1', reltype: 'overseer', kind: 'direct', transitive: true },
      { from: 'b', to: 'c', relation: 'r2', reltype: 'overseer', kind: 'direct', transitive: true },
    ]);
    expect(dto.dualGroups).toEqual([]);
    expect(dto.nextExpiryMs).toBe(500);
    const atBoundary = core.identityResolve({ config: cfg }, { at: 500, chats: {} });
    expect(atBoundary.nextExpiryMs).toBeNull();
  });

  it('nextExpiryMs follows time_rules and relation windows', () => {
    const timed = {
      account_id: 'acct',
      time_rules: { version: 1, tz: 'Etc/UTC', transitions: [[300, 0]], covered_until: 600 },
    };
    for (const [at, want] of [[100, 300], [300, 600], [600, null]] as const) {
      expect(core.identityResolve({ config: timed }, { at, chats: {} }).nextExpiryMs).toBe(want);
    }
    const windowed = {
      account_id: 'acct',
      members: { a: { id: 'a' }, b: { id: 'b' } },
      types: { pal: { id: 'pal', directional: false } },
      relations: [{ id: 'r', type_id: 'pal', since_at: 250, ends: [
        { role: 'peer', kind: 'member', id: 'a' }, { role: 'peer', kind: 'member', id: 'b' },
      ] }],
    };
    expect(core.identityResolve({ config: windowed }, { at: 100, chats: {} }).nextExpiryMs).toBe(250);
  });

  it('dualGroups comes from the same display pass and Counted JSON stays unchanged', () => {
    const dualId = '85098849-e0b1-82f6-b36c-d29de2c3902b';
    const cfg = {
      account_id: 'acct',
      members: { a: { id: 'a' }, b: { id: 'b' } },
      types: {
        [dualId]: {
          id: dualId, arity: 'group', directional: false, is_symmetric: true, exclusive: false, priority: 25,
          template: 'dual', ends: { peer: ['member'] }, effects: { one_shown: { scopes: ['fronts', 'lists', 'others'] } },
        },
      },
      relations: [{
        id: 'r', type_id: dualId,
        ends: [{ role: 'peer', kind: 'member', id: 'a' }, { role: 'peer', kind: 'member', id: 'b' }],
      }],
    };
    const presence = {
      layers: {},
      fronts: {
        acct: {
          id: 'acct', name: 'Body',
          own: [
            { subject_type: 'member', subject_id: 'a', layer_id: 'front', is_primary: false },
            { subject_type: 'member', subject_id: 'b', layer_id: 'front', is_primary: true },
          ],
          authorship_layers: null, notification_layers: null,
        },
      },
    };
    const dto = core.identityResolve({ config: cfg }, { at: 10, presence, chats: {} });
    expect(dto.dualGroups).toEqual([{ rows: ['r'], members: ['a', 'b'] }]);
    expect(dto.hiddenLists).toEqual(['a']);
    expect(dto.hiddenFronts).toEqual({ acct: ['a'] });
    const counted = dto.counted as Record<string, Json>;
    expect(counted.hidden_lists).toEqual(['a']);
    expect(counted.hidden_fronts).toEqual({ acct: ['a'] });
    expect(counted.dualGroups).toBeUndefined();
    expect(counted.dual_groups).toBeUndefined();
    expect(dto.shown).toEqual(counted.shown);
  });

  it('queries distinguish absent, null, empty and fail closed', () => {
    const cfg = { account_id: 'acct', members: { a: { id: 'a' }, b: { id: 'b' } } };
    const chats = {
      open: { id: 'open', kind: 'text', space: 'shared' },
      bad: { id: 'bad', kind: 'text', space: 'internal', listed: null },
    };
    const ask = (query: IdentityQuery) =>
      core.identityResolve({ config: cfg }, { at: 100, chats, query });
    const noQuery = core.identityResolve({ config: cfg }, { at: 100, chats });
    for (const key of ['chatAccess', 'maySpeak', 'side', 'profilePosts', 'audience'] as const) {
      expect(noQuery[key]).toBeNull();
      expect(ask({})[key]).toBeNull();
    }
    const chatOnly = ask({ channel: 'open' });
    expect(chatOf(chatOnly)?.visible).toBe(true);
    expect(chatOnly.maySpeak).toBeNull();
    expect(chatOnly.profilePosts).toBeNull();

    const full = ask({ channel: 'open', member: 'a' });
    expect(chatOf(full)?.visible).toBe(true);
    expect(full.maySpeak).toBe(true);
    expect(full.profilePosts).toEqual(['a']);
    expect(full.side).toBeNull();
    expect(full.audience).toBeNull();

    for (const missing of ['ghost', '']) {
      const r = ask({ channel: 'open', member: missing });
      expect(r.maySpeak).toBe(false);
      expect(r.profilePosts).toEqual([]);
    }
    const bad = ask({ channel: 'bad', member: 'a' });
    expect(chatOf(bad)?.visible).toBe(false);
    expect(bad.maySpeak).toBe(false);

    expect(ask({ speakers: [] }).side).toEqual([]);
    expect(ask({ speakers: ['a', 'ghost'] }).side).toEqual(['a']);
    expect(ask({ listed: null }).audience).toBe('any');
    expect(ask({ listed: [] }).audience).toEqual({ only: [] });
    expect(ask({ listed: ['a'] }).audience).toEqual({ only: ['a'] });
    expect(ask({ listed: ['ghost'] }).audience).toEqual({ only: [] });

    expect(ask({ member: 'a' }).maySpeak).toBeNull();
    expect(ask({ channel: 'open' }).maySpeak).toBeNull();
    expect(() => ask({ listed: 'all' as unknown as string[] })).toThrow();
    expect(() => ask({ speakers: 'a' as unknown as string[] })).toThrow();
    expect(() => ask({ channel: 5 as unknown as string })).toThrow();
  });

  it('malformed and missing cfg or presence fail closed', () => {
    expect(() => core.identityResolve({} as IdentityCfg, {})).toThrow();
    expect(() => core.identityResolve({ config: { account_id: 'acct' }, projection: {} } as IdentityCfg, {})).toThrow();
    expect(() => core.identityResolve({ account_id: 'acct' } as unknown as IdentityCfg, {})).toThrow();
    expect(() => core.identityResolve({ projection: {} } as IdentityCfg, {})).toThrow();
    expect(() => core.identityResolve({ projection: {}, account: '' } as IdentityCfg, {})).toThrow();
    expect(() => core.identityResolve(
      { config: { account_id: 'acct' } },
      { presence: { system: {}, resolved: {} } as Json },
    )).toThrow();
    expect(() => wasm.identityResolve('{', '{}')).toThrow();
    expect(() => wasm.identityResolve('{}', '{}')).toThrow();
    const dto = core.identityResolve({ config: { account_id: 'acct' } }, { at: 0 });
    expect(dto.chatAccess).toBeNull();
    expect(dto.maySpeak).toBeNull();
  });

  it('projection path matches config path and the host extracts front_systems[account].system', () => {
    const config = {
      account_id: 'acct',
      members: { a: { id: 'a' }, b: { id: 'b' } },
      types: {
        overseer: {
          id: 'overseer', arity: 'group', directional: true, is_symmetric: false, reciprocal: false,
          transitive: true, exclusive: false, priority: 10, template: 'overseer',
          ends: { from: ['member'], to: ['member', 'group'] },
          effects: {
            see: 'forward', listed: 'forward', see_messages: 'off', one_shown: 'off', present: 'off',
            inseparable: false, act: 'off', side: 'off', shown: 'off', posts: 'off',
          },
        },
      },
      relations: [{
        id: 'r1', type_id: 'overseer',
        ends: [{ role: 'from', kind: 'member', id: 'a' }, { role: 'to', kind: 'member', id: 'b' }],
      }],
    };
    const system = { layers: {}, fronts: {} };
    const projection = {
      rows: {
        member: { a: { exists: true, fields: {} }, b: { exists: true, fields: {} } },
        relationship_type: {
          overseer: {
            exists: true,
            fields: {
              template: 'overseer', arity: 'group', directional: true, is_symmetric: false, reciprocal: false,
              transitive: true, exclusive: false, priority: 10, ends: { from: ['member'], to: ['member', 'group'] },
              see: 'forward', listed: 'forward', see_messages: 'off', one_shown: 'off', present: 'off',
              inseparable: false, act: 'off', side: 'off', shown: 'off', posts: 'off',
            },
          },
        },
        relationship: {
          r1: {
            exists: true,
            fields: {
              type_id: 'overseer', form: 'v2',
              ends: [{ role: 'from', kind: 'member', id: 'a' }, { role: 'to', kind: 'member', id: 'b' }],
            },
          },
        },
      },
      sets: {},
      fronts: {},
      front_systems: { acct: { system } },
    };
    const hostPresence = (projection.front_systems.acct as { system: Json }).system;
    const fromConfig = core.identityResolve({ config }, { at: 100, presence: system, chats: {} });
    const fromProjection = core.identityResolve(
      { projection, account: 'acct' },
      { at: 100, presence: hostPresence, chats: {} },
    );
    expect(fromProjection).toEqual(fromConfig);
  });
});

describe('relationTemplates exposes four D-540 starter templates', () => {
  it('all four, stable ids, D-540 values, no duality and dualTemplate compatibility', () => {
    const templates = core.relationTemplates('acct');
    expect(Object.keys(templates).sort()).toEqual(['contains', 'dual', 'equivalent', 'overseer']);
    expect((templates as unknown as Record<string, unknown>).duality).toBeUndefined();
    expect(templates.dual).toEqual(core.dualTemplate('acct'));
    for (const name of ['contains', 'dual', 'equivalent', 'overseer'] as const) {
      const priority = { dual: 25, equivalent: 30, overseer: 10, contains: 0 }[name];
      const entry = templates[name];
      expect(entry.id).toBe(stableId('acct', `reltype:${name}`));
      expect(entry.patches).toHaveLength(2);
      expect(entry.patches[1].template).toBe(name);
      expect(entry.patches[1].priority).toBe(priority);
    }
    const dual = templates.dual.patches[1] as Record<string, Json>;
    expect(dual.one_shown).toEqual({ scopes: ['fronts', 'lists', 'others'] });
    expect(dual.present).toEqual({ mentions: 'both', reading: 'both', chat_alerts: 'both', access: 'both', authorship: 'off' });
    expect(dual.see).toBe('both');
    expect(dual.inseparable).toBe(false);
    expect(dual.listed).toBe('off');
    expect(dual.see_messages).toBe('off');
    const equivalent = templates.equivalent.patches[1] as Record<string, Json>;
    expect(equivalent.transitive).toBe(true);
    expect(equivalent.inseparable).toBe(true);
    for (const purpose of ['authorship', 'mentions', 'reading', 'chat_alerts', 'access']) {
      expect((equivalent.present as Record<string, Json>)[purpose]).toBe('both');
    }
    const overseer = templates.overseer.patches[1] as Record<string, Json>;
    expect(overseer.directional).toBe(true);
    expect(overseer.listed).toBe('forward');
    expect(overseer.see).toBe('forward');
    expect(overseer.act).toBe('off');
    const contains = templates.contains.patches[1] as Record<string, Json>;
    expect(contains.arity).toBe('pair');
    expect(contains.directional).toBe(true);
    expect(contains.transitive).toBe(true);
    expect(contains.exclusive).toBe('from');
    expect(contains.see).toBe('back');
    expect(contains.act).toBe('back');
    expect(contains.side).toBe('back');
    expect(contains.posts).toBe('forward');
    const other = core.relationTemplates('other') as RelationTemplates;
    expect(other.dual.id).toBe(stableId('other', 'reltype:dual'));
    expect(other.dual.id).not.toBe(templates.dual.id);
  });
});

describe('needsForOps uses prefix context and explicit enabled caps', () => {
  function fixtures() {
    const account = '0190a000-0000-7000-8000-00000000acc1';
    const containsTy = stableId(account, 'reltype:contains');
    const legacyRow = stableId(account, 'contains:m1');
    const hlc = (t: number) => `${t.toString(16).padStart(12, '0')}-0000-00000001`;
    const op = (id: string, kind: string, entity: string | null, v: number, t: number, payload: Json) => {
      const o: Record<string, Json> = {
        id, kind, v, scope: `account:${account}`, hlc: hlc(t), device_at: t, payload,
      };
      if (entity !== null) o.entity_id = entity;
      return o;
    };
    const all = ['seal1', 'ident1', 'ident2', 'ident4'];
    const create = op(
      '0190a000-0000-7000-8000-000000000001', 'relationship.set', legacyRow, 2, 1000,
      {
        form: 'v2', type_id: containsTy,
        ends: [{ role: 'from', kind: 'member', id: 'm1' }, { role: 'to', kind: 'group', id: 'g1' }],
      },
    );
    const sparse = op(
      '0190a000-0000-7000-8000-000000000002', 'relationship.set', legacyRow, 2, 1010,
      { form: 'v2', see: 'forward' },
    );
    const dual = core.dualTemplate(account);
    const dual1 = op('0190a000-0000-7000-8000-000000000011', 'reltype.set', dual.id, 1, 1060, dual.patches[0]);
    const dual2 = op('0190a000-0000-7000-8000-000000000012', 'reltype.set', dual.id, 2, 1061, dual.patches[1]);
    const limit = op(
      '0190a000-0000-7000-8000-000000000013', 'pref.set', null, 1, 1070,
      { device: '', key: 'identity.limit', value: 4 },
    );
    return { all, create, sparse, dual1, dual2, limit };
  }

  it('prefix context, out-of-order patches, filtered and empty caps agree with core sync::needs_for', () => {
    const { all, create, sparse, dual1, dual2, limit } = fixtures();
    expect(core.needsForOps([create], [sparse], all)).toEqual(['ident1']);
    expect(core.needsForOps([], [sparse], all)).toEqual(['ident4']);
    expect(core.needsForOps([], [sparse, create], all)).toEqual(['ident1']);
    expect(core.needsForOps([create], [sparse], [])).toEqual([]);
    expect(core.needsForOps([], [dual1, dual2], ['ident4'])).toEqual(['ident4']);
    expect(core.needsForOps([], [dual1, dual2], ['seal1', 'ident2'])).toEqual([]);
    const readonlyCaps: readonly string[] = ['ident4'];
    expect(core.needsForOps([], [dual1, dual2], readonlyCaps)).toEqual(['ident4']);
    expect(core.needsForOps([], [limit], ['ident1', 'ident4'])).toEqual(['ident1']);
    expect(core.needsForOps([], [limit], [])).toEqual([]);
    expect(core.needsForOps([], [], all)).toEqual([]);
  });

  it('malformed inputs throw rather than falling back to release caps', () => {
    const { all } = fixtures();
    expect(() => wasm.needsForOps('not json', '[]', '[]')).toThrow();
    expect(() => wasm.needsForOps('[]', 'not json', '[]')).toThrow();
    expect(() => wasm.needsForOps('[]', '[]', '"ident4"')).toThrow();
    expect(() => core.needsForOps({} as unknown as Json[], [], all)).toThrow();
    expect(() => core.needsForOps([], 'ident4' as unknown as Json[], all)).toThrow();
    expect(() => core.needsForOps([], [], 'ident4' as unknown as string[])).toThrow();
  });
});
