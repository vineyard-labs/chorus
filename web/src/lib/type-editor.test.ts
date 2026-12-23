// The custom relationship type editor (IDENTITY_STEP2 row 20, §6.1–§6.3; D-534, D-535, D-540),
// against the real core: what Basic and Advanced write, what they refuse, and the preview core
// returns before a change to a type that is in use.
import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { sync, type Projection } from './sync/client';
import { accountOps, ME, NOW, who, type Op } from './testing/lineage-fixture';
import {
  ADVANCED, BUILT_IN_NOTE, deleteBlock, directionalOf, EFFECT_GROUPS, effectsSummary, formOf, inUse, newForm, opsFor, previewFor,
  CHANGED_ELSEWHERE, CHANGED_OPEN_ADVANCED, confirmApply, planSave, resume, SEE_MESSAGES_WARNING, shapeConflict, starters, SUBTITLE_NEW, withDirectional, withPurpose, withSame, type TypeForm,
} from './type-editor';
import RelationshipTypeEditor from './ui/RelationshipTypeEditor.svelte';
import TypeChangeReview from './ui/TypeChangeReview.svelte';
import RelationshipTypes from './ui/RelationshipTypes.svelte';

vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
let ident4 = true;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] }); vi.setSystemTime(NOW);
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  ident4 = true;
  Object.assign(sync, { opening: false, device: { account_id: ME }, mayWriteCapability: (cap: string) => cap === 'ident4' && ident4 });
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); Object.assign(sync, { replica: null, cached: null, device: null }); });

const GUIDE = '0192f8c2-0000-7000-9000-00000000a001';
const ROW = (n: number) => `0192f8c2-0000-7000-9000-00000000b${n.toString(16).padStart(3, '0')}`;
const CHAT = '0192f8c2-0000-7000-9000-00000000c001';
const SPACE = '0192f8c2-0000-7000-9000-00000000c002';
const V1 = new Set(['name', 'inverse_name', 'is_symmetric', 'color', 'icon']);
/** Ops as a device writes them: a reltype patch with any v2 key is v2, a v2 row too. */
function projected(more: Op[]): Projection {
  const ops = (JSON.parse(accountOps([], more)) as { kind: string; payload: Record<string, unknown>; v: number }[]).map((o) =>
    (o.kind === 'reltype.set' && Object.keys(o.payload).some((k) => !V1.has(k))) || (o.kind === 'relationship.set' && 'form' in o.payload) ? { ...o, v: 2 } : o);
  const r = new WebReplica('fixture', 1);
  try { r.absorb(JSON.stringify(ops), '[]'); return JSON.parse(r.projection()) as Projection; } finally { r.free(); }
}
const guide = (patch: object = {}): Op[] => [
  [NOW - 5000, 'reltype.set', GUIDE, { name: 'Guide', inverse_name: 'Guided by', is_symmetric: false }],
  ...(Object.keys(patch).length ? [[NOW - 4999, 'reltype.set', GUIDE, patch] as Op] : []),
];
const row = (n: number, from: string, to: string): Op => [NOW - 4000 + n, 'relationship.set', ROW(n), {
  form: 'v2', type_id: GUIDE, visibility: { mode: 'private' },
  ends: [{ role: 'from', kind: 'member', id: from }, { role: 'to', kind: 'member', id: to }],
}];
/** Our DM kept to Kai, so the preview has a chat to name. */
const dm = (): Op[] => [
  [NOW - 3000, 'space.create', SPACE, { kind: 'internal', name: 'Us' }],
  [NOW - 2999, 'channel.create', CHAT, { space_id: SPACE, name: 'quiet', kind: 'member_dm', member_ids: [who.kai] }],
];
/** Every op the editor writes, applied through the real core: back as the form it came from. */
function applied(p0: Op[], ops: { kind: string; entity_id: string | null; payload: Record<string, unknown> }[]): Projection {
  return projected([...p0, ...ops.map((o, i): Op => [NOW - 100 + i, o.kind, o.entity_id ?? '', o.payload])]);
}
const html = (c: unknown, props: Record<string, unknown>) => render(c as never, { props: { onclose: () => {}, ...props } } as never).body;
const words = (body: string) => body.replace(/<!--.*?-->/gs, '').replace(/<[^>]+>/g, '\u0001').replace(/\s*\u0001[\s\u0001]*/g, ' ').replace(/\s+/g, ' ').trim();
const named = (f: TypeForm, name: string) => ({ ...f, name });
/** What `ops` need the server to support, by core's one rule (D-536). */
const needs = (ops: { kind: string; scope: string; entity_id: string; payload: Record<string, unknown> }[]) => core.needsForOps([], ops.map((o, i) => ({
  ...o, id: ROW(900 + i), v: Object.keys(o.payload).some((k) => !V1.has(k)) ? 2 : 1, device_at: NOW, tz_offset_min: 0,
  hlc: `${(NOW + i).toString(16).padStart(12, '0')}-0000-00000001`,
})), ['ident4']);

it('warns only lagging peers on the first ident4 edit, including pending local history', () => {
  const replica = new WebReplica('here', 1);
  const devices = [{ id: 'here', name: 'Here' }, { id: 'old', name: 'Phone', caps: [] },
    { id: 'other', name: 'Tablet', caps: ['ident4m'] }, { id: 'new', name: 'Laptop', caps: ['ident4'] }];
  const ops = [{ id: ROW(901), scope: `account:${ME}`, kind: 'reltype.set', entity_id: GUIDE, payload: { see: 'forward' } }];
  const lines = (needs: string[], batch: unknown[] = ops) => JSON.parse(replica.relationshipWarnings(JSON.stringify({
    me: { account: { id: ME }, needs, devices }, ops: batch, snapshot: 'sheet', device: 'here', now: NOW, enabled: ['ident4'],
  })));
  try {
    expect(lines([])).toEqual(['Phone will be read-only until it updates Chorus.', 'Tablet will be read-only until it updates Chorus.']);
    expect(lines(['ident4'])).toEqual([]);
    expect(lines([], [{ ...ops[0], payload: { name: 'Guide' } }])).toEqual([]);
    // A sparse Contains effect still needs the stored type after warming the cache.
    const row = { id: ROW(902), scope: `account:${ME}`, kind: 'relationship.set', entity_id: ROW(903) };
    replica.createBatch(JSON.stringify([{ ...row, payload: {
      form: 'v2', type_id: core.relationTemplates(ME).contains.id,
      ends: [{ role: 'from', kind: 'member', id: who.kai }, { role: 'to', kind: 'group', id: ROW(904) }],
    } }]), JSON.stringify({ now: NOW }));
    expect(lines([])).toHaveLength(2);
    expect(lines([], [{ ...row, id: ROW(905), payload: { form: 'v2', see: 'forward' } }])).toEqual([]);
    replica.createBatch(JSON.stringify(ops), JSON.stringify({ now: NOW }));
    expect(lines([])).toEqual([]);
  } finally { replica.free(); }
});

it('web_type_editor_basic_advanced_and_d535_preview', () => {
  // ── Basic (§6.1, D-534): a name-only type is one v1 patch and sets no capability.
  const basic = withSame(named(newForm(), 'Sibling'), true);
  const created = opsFor(ME, GUIDE, null, basic, null);
  expect(created.map((o) => [o.kind, o.payload])).toEqual([['reltype.set', { name: 'Sibling', inverse_name: 'Sibling', is_symmetric: true }]]);
  expect(needs(created)).toEqual([]);
  const asym = opsFor(ME, GUIDE, null, { ...named(newForm(), 'Mentor'), inverse: 'Apprentice', color: '#C0694E', icon: '🌱' }, null);
  expect(asym.map((o) => o.payload)).toEqual([{ name: 'Mentor', inverse_name: 'Apprentice', is_symmetric: false, color: '#C0694E', icon: '🌱' }]);
  expect(effectsSummary(newForm())).toBe('Off');

  // Delete stays disabled while any non-deleted row uses the type; Dual and Contains are built in.
  const used = projected([...guide(), row(1, who.ember, who.kai), row(2, who.wren, who.kai)]);
  expect(inUse(used, GUIDE)).toBe(2);
  expect(deleteBlock(used, ME, GUIDE)).toBe('In use by 2 relationships. Remove or change those relationships before deleting this type.');
  expect(deleteBlock(projected(guide()), ME, GUIDE)).toBeNull();
  const t = core.relationTemplates(ME);
  expect(deleteBlock(projected(guide()), ME, t.dual.id)).toBe(BUILT_IN_NOTE);
  expect(deleteBlock(projected(guide()), ME, t.contains.id)).toBe(BUILT_IN_NOTE);
  expect(deleteBlock(projected(guide()), ME, t.overseer.id)).toBeNull();
  expect(BUILT_IN_NOTE).toBe("Built-in template. You can change how it works, but it can't be deleted.");

  // ── Advanced (§6.2): the four D-540 starter templates, no Duality.
  const s = starters(projected([]), ME);
  expect(s.map((x) => [x.key, x.name, x.description])).toEqual([
    ['dual', 'Dual', 'Alternates of one another. Only one shows at a time; they share chats, speaking, @front, reads and alerts.'],
    ['contains', 'Contains', "A subsystem and the members inside it. Parts see and speak in the subsystem's chats."],
    ['equivalent', 'Equivalent', 'Treated as the same member everywhere, including chats, @front, reads, alerts and exclusions.'],
    ['overseer', 'Overseer', 'Looks over another member or group. Sees their chats and is listed beside them, without speaking for them.'],
  ]);
  // An untouched template is written as core ships it (no capability); a changed one adds its own patch.
  const overseer = s.find((x) => x.key === 'overseer')!;
  const unchanged = opsFor(ME, overseer.id, null, overseer.form, overseer.template);
  expect(unchanged.map((o) => o.payload)).toEqual(t.overseer.patches);
  expect(needs(opsFor(ME, t.contains.id, null, s.find((x) => x.key === 'contains')!.form, t.contains))).toEqual([]);
  const changedOverseer = opsFor(ME, overseer.id, null, { ...overseer.form, priority: 12 }, overseer.template);
  expect(changedOverseer.map((o) => o.payload)).toEqual([...t.overseer.patches, { priority: 12 }]);
  // The form reads a stored template back exactly as the editor would write it.
  const storedOverseer = applied([], unchanged);
  expect(formOf(storedOverseer, overseer.id)).toEqual(overseer.form);

  // Effects: see_messages carries its warning; the summary names what is on.
  const fx = formOf(projected(guide()), GUIDE)!;
  expect(directionalOf(fx)).toBe(true);
  const on: TypeForm = { ...fx, dirs: { ...fx.dirs, see: 'forward', see_messages: 'forward', act: 'forward' }, priority: 20 };
  expect(SEE_MESSAGES_WARNING).toBe('Opens messages restricted to specific members. Only applies inside your system.');
  expect(effectsSummary(on)).toBe('Sees chats · Speaks · Reads kept messages · Priority 20');
  const fxOps = opsFor(ME, GUIDE, projected(guide()), on, null);
  expect(fxOps.map((o) => o.payload)).toEqual([{ see: 'forward', act: 'forward', see_messages: 'forward', priority: 20 }]);
  expect(needs(fxOps)).toEqual(['ident4']);
  expect(formOf(applied(guide(), fxOps), GUIDE)).toEqual(on);
  // Every effect of §1.4 is offered once, grouped as §6.2 lists them.
  expect(EFFECT_GROUPS.map((g) => [g.title, g.rows.map((r) => r.key)])).toEqual([
    ['Chats & speaking', ['see', 'act', 'see_messages', 'inseparable']],
    ['Fronting & presence', ['present', 'one_shown', 'shown']],
    ['Display', ['side', 'listed', 'posts']],
  ]);

  // Shape validation: a role-only exclusive or reciprocal needs a direction; ends travel with it.
  const shaped = withDirectional({ ...fx, exclusive: 'from', reciprocal: true, ends: { ...fx.ends, to: ['group'] } }, false);
  expect([shaped.exclusive, shaped.reciprocal, shaped.ends.peer]).toEqual(['all', false, ['member', 'group']]);
  const shapeOps = opsFor(ME, GUIDE, projected(guide()), { ...fx, exclusive: 'from', ends: { ...fx.ends, to: ['group'] }, arity: 'group' }, null);
  expect(shapeOps.map((o) => o.payload)).toEqual([{ arity: 'group', directional: true, ends: { from: ['member', 'group'], to: ['group'] }, exclusive: 'from' }]);
  expect(formOf(applied(guide(), shapeOps), GUIDE)?.exclusive).toBe('from');
  // A shape the type's existing rows don't fit is refused by core's preflight, with its rows named.
  const inUseP = projected([...guide(), ...dm(), row(1, who.ember, who.kai)]);
  const used1 = formOf(inUseP, GUIDE)!;
  const groupsOnly = previewFor(inUseP, ME, GUIDE, { ...used1, ends: { ...used1.ends, to: ['group'] } });
  expect(groupsOnly.blocking_rows).toEqual([ROW(1)]);
  expect(shapeConflict(groupsOnly)).toBe("1 relationship doesn't fit this shape. Change or remove it first.");
  expect(shapeConflict(previewFor(inUseP, ME, GUIDE, withDirectional(used1, false)))).toBeNull();

  // ── Preview (§6.3, D-534/D-535): a new type gets core's card, an in-use type core's review.
  const fresh = previewFor(projected([]), ME, GUIDE, named(newForm(), 'Guide'));
  expect(fresh.title).toBe('What this type will do');
  expect(fresh.sentences).toEqual(["Name only. Adding this relationship won't change who sees, speaks or fronts."]);
  expect(fresh.footer).toBe('Effects apply inside your system only. Friends never see private relationships or hidden members.');
  const others = previewFor(projected([]), ME, GUIDE, { ...named(newForm(), 'Guide'), oneShown: ['fronts', 'lists', 'others'] });
  expect(others.footer).toBe('Access and presence effects apply inside your system only. Shared relationships may hide one end from friends at your next normal reveal.');
  const review = previewFor(inUseP, ME, GUIDE, { ...formOf(inUseP, GUIDE)!, dirs: { ...formOf(inUseP, GUIDE)!.dirs, see: 'forward' } });
  expect(review.title).toBe('Review changes to "Guide"');
  expect(review.banner).toEqual(['Applies to 1 relationship.']);
  expect([...review.gains].join('\n')).toContain("Ember will see Kai's private chats");
  expect(review.blocking_rows).toEqual([]);
  expect(ADVANCED).toBe('Effects and rules');
});

describe('the editor on screen', () => {
  it('Basic hides "Effects and rules"; Advanced shows it with its summary', () => {
    const p = projected(guide({ see: 'forward', priority: 20 }));
    const basic = words(html(RelationshipTypeEditor, { projection: p, typeId: GUIDE, advanced: false }));
    expect(basic).toContain('Edit relationship type');
    expect(basic).not.toContain('Effects and rules');
    const adv = words(html(RelationshipTypeEditor, { projection: p, typeId: GUIDE, advanced: true }));
    expect(adv).toContain('Effects and rules');
    expect(adv).toContain('Sees chats · Priority 20');
    const fresh = words(html(RelationshipTypeEditor, { projection: projected([]), typeId: null, advanced: false }));
    expect(fresh).toContain('New relationship type');
    expect(fresh).toContain("Name-only by default. Everyone's chats and fronting stay as they are.");
    expect(fresh).toContain('Create type');
    expect(fresh).toContain('Use different names each way, like Mentor and Apprentice.');
  });

  it('Delete is disabled while rows use the type, with the reason', () => {
    const body = html(RelationshipTypeEditor, { projection: projected([...guide(), row(1, who.ember, who.kai)]), typeId: GUIDE, advanced: false });
    expect(words(body)).toContain('In use by 1 relationship. Remove or change those relationships before deleting this type.');
    expect(body).toMatch(/<button[^>]*disabled[^>]*>\s*(<!---->)?Delete/);
  });

  it('the review sheet shows what core returned, warning included, never a re-derived line', () => {
    const preview = {
      title: 'Review changes to "Guide"', banner: ['Applies to 3 relationships.'], gains: ['While Ember is here, Ember will see Kai\'s private chats.'],
      losses: [], conditional: [], display: [], incomplete: ['r1', 'r2'],
      incomplete_warning: "Some changes weren't fully checked (2 relationships). They may change access.",
      no_access_change: null, footer: 'Effects apply inside your system only. Friends never see private relationships or hidden members.',
      total_rows: 3, blocking_rows: [], sentences: [],
    };
    const text = words(html(TypeChangeReview, { preview, onapply: () => {}, onback: () => {} }));
    expect(text).toContain('Review changes to "Guide"');
    expect(text).toContain("Some changes weren't fully checked (2 relationships). They may change access.");
    expect(text).toContain('Apply to 3 relationships');
    expect(text).toContain('Back');
    expect(text).not.toContain("No member's chat or speaking access changes.");
  });

  it('Members › Advanced › Relationships lists the four starter templates', () => {
    const text = words(html(RelationshipTypes, { projection: projected(guide()) }));
    for (const name of ['Dual', 'Contains', 'Equivalent', 'Overseer', 'Guide']) expect(text).toContain(name);
    expect(text).not.toContain('Duality');
  });

  it('effect editing waits for the server to acknowledge ident4', () => {
    ident4 = false;
    const body = html(RelationshipTypeEditor, { projection: projected(guide()), typeId: GUIDE, advanced: true, open: true });
    expect(body).toMatch(/<fieldset[^>]*disabled/);
  });
});

// Round 2 (Astra review of ccf0fd18): every save is planned against the type as it stands now,
// through core's preview whenever the change alters how the type works.
describe('saving against the current state', () => {
  const TWIN = '0192f8c2-0000-7000-9000-00000000a002';
  const GROUP = '0192f8c2-0000-7000-9000-00000000d001';
  const twin = (): Op[] => [
    [NOW - 5000, 'reltype.set', TWIN, { name: 'Twin', inverse_name: 'Twin', is_symmetric: true }],
    [NOW - 4000, 'relationship.set', ROW(50), { form: 'v2', type_id: TWIN, visibility: { mode: 'private' },
      ends: [{ role: 'peer', kind: 'member', id: who.ember }, { role: 'peer', kind: 'member', id: who.kai }] }],
  ];
  const plan = (p: Projection, opened: TypeForm, form: TypeForm, id = GUIDE, template: Parameters<typeof planSave>[5] = null) =>
    planSave(p, ME, id, opened, form, template, true);

  it('Basic: turning off Same both ways on a type with peer rows goes through core\'s shape check', () => {
    const p = projected(twin());
    const opened = formOf(p, TWIN)!;
    const r = plan(p, opened, withSame(opened, false), TWIN);
    expect(r.kind).toBe('blocked');
    expect(r.kind === 'blocked' && r.message).toBe("1 relationship doesn't fit this shape. Change or remove it first.");
    // a rename alone is still written at once
    expect(plan(p, opened, { ...opened, name: 'Mirror' }, TWIN)).toMatchObject({ kind: 'write', ops: [{ payload: { name: 'Mirror', inverse_name: 'Mirror' } }] });
  });

  it('pref-only Contains links (and a migrated copy, counted once) are reviewed like stored rows', () => {
    const t = core.relationTemplates(ME);
    const subsystem: Op[] = [
      [NOW - 6000, 'group.create', GROUP, { name: 'Garden', kind: 'subsystem' }],
      [NOW - 5999, 'pref.set', ROW(60), { device: '', key: `member_subsystem:${who.wren}`, value: GROUP }],
    ];
    const contains = starters(projected([]), ME).find((x) => x.key === 'contains')!;
    const off: TypeForm = { ...contains.form, dirs: { ...contains.form.dirs, act: 'off' } };
    for (const more of [[], [[NOW - 5998, 'relationship.set', core.containsRowId(ME, who.wren), {
      form: 'v2', type_id: t.contains.id, visibility: { mode: 'private' }, migration_source: ROW(60),
      ends: [{ role: 'from', kind: 'member', id: who.wren }, { role: 'to', kind: 'group', id: GROUP }] }] as Op]]) {
      const p = projected([...subsystem, ...more]);
      const r = plan(p, contains.form, off, t.contains.id, t.contains);
      expect(r.kind, `${more.length} migrated rows`).toBe('review');
      expect(r.kind === 'review' && r.preview.total_rows).toBe(1);
    }
  });

  it('a remote change made while the sheet was open is kept: only what was edited is written', () => {
    const opened = formOf(projected(guide({ see: 'forward' })), GUIDE)!;
    const now = projected([...guide({ see: 'forward' }), [NOW - 10, 'reltype.set', GUIDE, { see: 'off' }]]);
    const r = plan(now, opened, { ...opened, name: 'Mentor' });
    expect(r).toMatchObject({ kind: 'write' });
    expect(r.kind === 'write' && r.ops.map((o) => o.payload)).toEqual([{ name: 'Mentor' }]);
  });

  it('Apply plans again: a row that arrived meanwhile and no longer fits blocks it, a changed result asks again', () => {
    const group = guide({ arity: 'group' });
    const p1 = projected([...group, row(1, who.ember, who.kai)]);
    const opened = formOf(p1, GUIDE)!;
    const pair: TypeForm = { ...opened, arity: 'pair' };
    const first = plan(p1, opened, pair);
    expect(first.kind).toBe('review');
    if (first.kind !== 'review') return;
    expect(confirmApply(p1, ME, GUIDE, opened, pair, null, true, first.preview)).toMatchObject({ kind: 'write' });
    const three: Op = [NOW - 3900, 'relationship.set', ROW(9), { form: 'v2', type_id: GUIDE, visibility: { mode: 'private' }, ends: [
      { role: 'from', kind: 'member', id: who.wren }, { role: 'to', kind: 'member', id: who.ember }, { role: 'to', kind: 'member', id: who.kai }] }];
    expect(confirmApply(projected([...group, row(1, who.ember, who.kai), three]), ME, GUIDE, opened, pair, null, true, first.preview).kind).toBe('blocked');
    const more = confirmApply(projected([...group, row(1, who.ember, who.kai), row(2, who.wren, who.kai)]), ME, GUIDE, opened, pair, null, true, first.preview);
    expect(more.kind).toBe('review');
    expect(more.kind === 'review' && more.preview.banner).toEqual(['Applies to 2 relationships.']);
    expect(confirmApply(p1, ME, GUIDE, opened, pair, null, false, first.preview).kind).toBe('refused');
  });

  it('adding one purpose keeps every other purpose\'s own direction', () => {
    const p = projected(guide({ present: { access: 'forward', reading: 'back' } }));
    const opened = formOf(p, GUIDE)!;
    const r = plan(p, opened, withPurpose(opened, 'chat_alerts', 'both'));
    expect(r.kind === 'write' || r.kind === 'review').toBe(true);
    const ops = r.kind === 'write' || r.kind === 'review' ? r.ops : [];
    expect(ops.map((o) => o.payload)).toEqual([{ present: { access: 'forward', reading: 'back', chat_alerts: 'both' } }]);
    expect(formOf(applied(guide({ present: { access: 'forward', reading: 'back' } }), ops), GUIDE)).toEqual(withPurpose(opened, 'chat_alerts', 'both'));
  });

  it('a starter template does not claim to be name-only', () => {
    const t = core.relationTemplates(ME);
    const body = words(html(RelationshipTypeEditor, { projection: projected([]), typeId: t.overseer.id, template: 'overseer', advanced: true }));
    expect(body).toContain('New relationship type');
    expect(body).not.toContain(SUBTITLE_NEW);
    expect(words(html(RelationshipTypeEditor, { projection: projected([]), typeId: null }))).toContain(SUBTITLE_NEW);
  });

  // Round 3 (Astra r2 items 3 and 5).
  it('a remote shape change that makes an inverse-name edit meaningless is not merged away: the sheet asks again', () => {
    const opened = formOf(projected(guide()), GUIDE)!;
    const edited: TypeForm = { ...opened, inverse: 'Apprentice' };
    const now = projected([...guide(), [NOW - 10, 'reltype.set', GUIDE, { is_symmetric: true, inverse_name: 'Guide' }]]);
    const r = plan(now, opened, edited);
    expect(r).toEqual({ kind: 'changed', message: CHANGED_ELSEWHERE });
    expect(CHANGED_ELSEWHERE).toBe('This type changed on another device. Check your changes and save again.');
    // on retry the owner keeps what they edited; Same both ways comes from the other device, so
    // their inverse name counts once they turn it off again
    const again = resume(now, GUIDE, null, opened, edited);
    expect(again.form.same).toBe(true);
    again.form = withSame(again.form, false);
    expect(again.form.inverse).toBe('Apprentice');
    const second = plan(now, again.opened, again.form);
    expect(second.kind === 'write' || second.kind === 'review').toBe(true);
    expect(second.kind === 'write' || second.kind === 'review' ? second.ops.map((o) => o.payload) : []).toEqual([{ inverse_name: 'Apprentice', is_symmetric: false }]);
  });

  it('a remote switch to peer ends does not drop the owner\'s From restriction', () => {
    const p0 = projected(guide({ directional: true, ends: { from: ['member', 'group'], to: ['member', 'group'] } }));
    const opened = formOf(p0, GUIDE)!;
    const edited: TypeForm = { ...opened, ends: { ...opened.ends, from: ['member'] } };
    const now = projected([...guide({ directional: true, ends: { from: ['member', 'group'], to: ['member', 'group'] } }),
      [NOW - 10, 'reltype.set', GUIDE, { directional: false, ends: { peer: ['member', 'group'] } }]]);
    expect(plan(now, opened, edited)).toEqual({ kind: 'changed', message: CHANGED_ELSEWHERE });
    // an unrelated remote change still merges quietly
    const priority = projected([...guide({ directional: true, ends: { from: ['member', 'group'], to: ['member', 'group'] } }), [NOW - 10, 'reltype.set', GUIDE, { priority: 5 }]]);
    expect(plan(priority, opened, edited).kind).not.toBe('changed');
  });

  it('turning off the only grant writes that purpose alone, never a veto of the others (D-537)', () => {
    const HELPER = '0192f8c2-0000-7000-9000-00000000a003';
    const ops0: Op[] = [...guide({ present: { access: 'forward' } }),
      [NOW - 4800, 'reltype.set', HELPER, { name: 'Helper', inverse_name: 'Helped', is_symmetric: false }],
      [NOW - 4799, 'reltype.set', HELPER, { priority: -10, present: { reading: 'forward' } }],
      row(1, who.ember, who.kai),
      [NOW - 3990, 'relationship.set', ROW(7), { form: 'v2', type_id: HELPER, visibility: { mode: 'private' },
        ends: [{ role: 'from', kind: 'member', id: who.ember }, { role: 'to', kind: 'member', id: who.kai }] }]];
    const p = projected(ops0);
    const opened = formOf(p, GUIDE)!;
    const r = plan(p, opened, withPurpose(opened, 'access', 'off'));
    const ops = r.kind === 'write' || r.kind === 'review' ? r.ops : [];
    expect(ops.map((o) => o.payload)).toEqual([{ present: { access: 'off' } }]);
    const stored = applied(ops0, ops).rows.relationship_type[GUIDE].fields;
    expect(stored.present).toEqual({ access: 'off' });
  });

  // Round 4 (Astra r3): a retry never writes back hidden shape the other device narrowed.
  const both = { directional: true, ends: { from: ['member', 'group'], to: ['member', 'group'] } };
  const narrowed = (): Op[] => [...guide(both), [NOW - 10, 'reltype.set', GUIDE, { directional: true, ends: { from: ['member'], to: ['member', 'group'] } }]];
  const basic = (p: Projection, opened: TypeForm, form: TypeForm) => planSave(p, ME, GUIDE, opened, form, null, true, false);

  it('Basic: an inverse-name edit while another device narrows From warns, and the retry keeps the narrowed From', () => {
    const opened = formOf(projected(guide(both)), GUIDE)!;
    const edited: TypeForm = { ...opened, inverse: 'Apprentice' };
    const now = projected(narrowed());
    expect(basic(now, opened, edited)).toEqual({ kind: 'changed', message: CHANGED_ELSEWHERE });
    const again = resume(now, GUIDE, null, opened, edited);
    expect(again.form.ends.from).toEqual(['member']);
    expect(again.form.inverse).toBe('Apprentice');
    const second = basic(now, again.opened, again.form);
    expect(second).toMatchObject({ kind: 'write' });
    expect(second.kind === 'write' && second.ops.map((o) => o.payload)).toEqual([{ inverse_name: 'Apprentice' }]);
  });

  it('Basic: an edit that moves hidden shape the other device changed is refused until opened in Advanced', () => {
    const opened = formOf(projected(guide(both)), GUIDE)!;
    const edited = withSame(opened, true);
    const now = projected(narrowed());
    const r = basic(now, opened, edited);
    expect(r).toEqual({ kind: 'changed', message: CHANGED_OPEN_ADVANCED, hidden: true });
    expect(CHANGED_OPEN_ADVANCED).toBe('This type changed on another device. Open it in Advanced to check it.');
    // no blind retry: it keeps refusing in Basic
    expect(basic(now, opened, edited)).toEqual(r);
    // Advanced shows every field, so there the ordinary check-and-save-again applies
    expect(planSave(now, ME, GUIDE, opened, edited, null, true, true)).toEqual({ kind: 'changed', message: CHANGED_ELSEWHERE });
  });

  // Round 5 (Helium r4): on a v1 type `directional` is unset, so "Same both ways" moves the
  // effective direction without touching a hidden field; that still counts as a hidden edit.
  it('Basic on a v1 type: switching Same both ways on while another device makes it one way is refused', () => {
    const opened = formOf(projected(guide()), GUIDE)!;
    expect(opened.directional).toBeNull();
    const edited = withSame(opened, true);
    const now = projected([...guide(), [NOW - 10, 'reltype.set', GUIDE, { directional: true, ends: { from: ['member'], to: ['member', 'group'] } }]]);
    expect(basic(now, opened, edited)).toEqual({ kind: 'changed', message: CHANGED_OPEN_ADVANCED, hidden: true });
  });

  it('Basic on a v1 type: switching Same both ways off while another device narrows the peer ends is refused', () => {
    const v1Same = guide({ is_symmetric: true, inverse_name: 'Guide' });
    const opened = formOf(projected(v1Same), GUIDE)!;
    expect(opened.directional).toBeNull();
    const edited = { ...withSame(opened, false), inverse: 'Guided by' };
    const now = projected([...v1Same, [NOW - 10, 'reltype.set', GUIDE, { directional: false, ends: { peer: ['member'] } }]]);
    expect(basic(now, opened, edited)).toEqual({ kind: 'changed', message: CHANGED_OPEN_ADVANCED, hidden: true });
  });

  it('Basic: switching Same both ways on and off again on a one-way type leaves the hidden shape as opened', () => {
    const opened = formOf(projected(guide(both)), GUIDE)!;
    const back = withSame(withSame(opened, true, opened), false, opened);
    expect(back).toEqual(opened);
    expect(basic(projected(narrowed()), opened, back)).toEqual({ kind: 'none' });
  });
});
