// "Place this change" and Trash's "Set-aside changes": what they show and what they write (IDENTITY §8.5), over the
// fixtures Android runs too. The two pages are pressed through `HeldDesk`, without a screen.
import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { HeldDesk, off, type HeldApp, type HeldAsk } from './held-desk';
import * as place from './held-place';
import type { HeldPicks, HeldPlacing, HeldWrite } from './held-place';
import * as ui from './held-ui';
import type { HeldChange, HeldView } from './sync/client';

interface Press { press: string; op_id: string; ops: HeldWrite[]; confirm?: string[]; unit?: boolean; says?: string; toast?: string; then?: { can_erase: string[] } & Partial<HeldView> }
interface Case {
  name: string; do: 'place' | 'trash';
  input: { view: HeldView; names: Record<string, string>; devices: Record<string, string>; dates: Record<string, string>; status: string; leader: boolean;
    can_erase: string[]; op_id: string; op_ids: string[]; choices: HeldPicks; configured: boolean };
  expect: { kept: string[]; preselected: Record<string, string[]>; problem?: string; primary?: string | null; ops?: HeldWrite[];
    rows: { op_id: string; lines: string[]; restore: boolean; delete_forever: boolean; why_not: string | null; deleting?: boolean }[]; presses: Press[] };
}
const { cases } = JSON.parse(readFileSync(new URL('../../../fixtures/identity/held/place_trash.json', import.meta.url), 'utf8')) as { cases: Case[] };
const input = (name: string) => structuredClone(cases.find((c) => c.name === name)!.input);
const places = cases.filter((c) => c.do === 'place');
const trashed = cases.filter((c) => c.do !== 'place');

const wordsOf = (i: Case['input']): ui.HeldWords => ({ name: (id) => i.names[id], subject: (_, id) => i.names[id], layer: String, front: () => null,
  devices: new Map(Object.entries(i.devices)), me: undefined, date: (at) => i.dates[at], time: String });
const reachOf = (i: Case['input']) => ({ live: i.status === 'live', leader: i.leader });
const aside = (i: Case['input'], view = i.view) => ui.trash(view, wordsOf(i), new Set(i.can_erase), reachOf(i));
const placingOf = (i: Case['input']) => ui.cardsOf(ui.section(i.view, wordsOf(i), new Set(i.can_erase))).find((c) => c.id === i.op_id)!.placing!;
const ids = (list: string[]) => { const left = [...list]; return () => left.shift() ?? 'no id left'; };
it('counts Body and every other answer against core’s unit limit before making ids', () => {
  const core = readFileSync(new URL('../../../crates/chorus-core/src/sync.rs', import.meta.url), 'utf8');
  const limit = Number(/pub const MAX_UNIT: usize = (\d+);/.exec(core)?.[1]);
  expect(limit).toBe(64);
  const p: HeldPlacing = { item: 'held:a', front: null, at: 1, change: { action: 'switch', entries: [] }, ask: [],
    others: Array.from({ length: limit - 2 }, (_, i) => `held:a#${i}`) };
  let made = 0;
  const write = (configured: boolean) => place.placeOps(p, {}, 'acct', configured, () => String(++made));
  expect(() => write(false)).toThrow('This change is too large to place in one go.');
  expect(made).toBe(0);
  expect(write(true)).toHaveLength(limit);
  p.others.pop();
  expect(write(false)).toHaveLength(limit);
});

const placed = (i: Case['input']) => place.placeOps(placingOf(i), i.choices, 'acct', i.configured, ids(i.op_ids));

/** The app as the desk sees it; an answer shows in core's view at once. */
class App implements HeldApp {
  account = 'acct';
  asked: string[] = [];
  batches: HeldWrite[][] = [];
  units: HeldWrite[][] = [];
  has = false;
  next: () => string;
  constructor(public i: Case['input'], public now = i.view, op_ids?: string[]) { let n = 0; this.next = op_ids ? ids(op_ids) : () => `op-${++n}`; }
  reach() { return reachOf(this.i); }
  view() { return structuredClone(this.now); }
  remapTimes() { return []; }
  words() { return wordsOf(this.i); }
  canErase(item: string) { this.asked.push(item); return this.i.can_erase.includes(item); }
  configured() { return this.i.configured; }
  batch(ops: HeldWrite[]) { this.batches.push(ops); this.answer(ops); }
  unit(ops: HeldWrite[]) { this.units.push(ops); this.answer(ops); }
  private answer(ops: HeldWrite[]) {
    this.now = structuredClone(this.now);
    for (const o of ops.filter((x) => x.kind === 'front.review_resolve')) {
      const id = String(o.payload.review_id).replace('held:', '').split('#')[0];
      if (o.payload.resolution === 'erase') this.now.ops[id].erase = { refused: null };
      else this.now.outcomes[id] = { state: ({ hold: 'waiting', replaced: 'replaced', discard: 'trash' } as const)[String(o.payload.resolution) as 'hold'] ?? 'applied' };
    }
  }
  refused() { return []; }
  async taken() { return this.has; }
  newId() { return this.next(); }
}
function on(i: Case['input'], trash: boolean, op_ids?: string[]) {
  const app = new App(i, i.view, op_ids);
  const desk = new HeldDesk(app, trash);
  desk.show(app.view());
  const cards = () => ui.cardsOf(desk.screen.section);
  return { app, desk, cards, again: () => desk.show(app.view()), done: async () => { app.has = true; await desk.follow(); } };
}
const answers = (ops: HeldWrite[]) => ops.map((o) => [o.payload.review_id, o.payload.resolution]);

it('every case of the fixture is one of the two', () => {
  expect(places.length).toBeGreaterThanOrEqual(15);
  expect(trashed.length).toBeGreaterThanOrEqual(12);
});

it.each(places)('web_held_place_trash_fixture_conformance: place, $name', ({ input: i, expect: want }) => {
  const p = placingOf(i);
  expect(place.kept(p).map((k) => k.id)).toEqual(want.kept);
  expect(Object.fromEntries(Object.entries(place.start(p)).map(([m, l]) => [m, l.map((k) => k.member)]))).toEqual(want.preselected);
  expect(place.problem(p, i.choices)).toBe(want.problem ?? null);
  if (!want.ops) return expect(() => placed(i)).toThrow(place.WHO);
  expect(place.primary(p, i.choices)?.id ?? null).toBe(want.primary ?? null);
  expect(placed(i)).toEqual(want.ops);
  // and pressed: one unit, whatever is in it
  const { app, desk, cards } = on(i, false, i.op_ids);
  desk.press(ui.PLACE, cards().find((c) => c.id === i.op_id)!);
  desk.choose({ ...(desk.screen.ask as Extract<HeldAsk, { kind: 'place' }>), picks: i.choices });
  desk.confirm();
  expect([app.units, app.batches]).toEqual([[want.ops], []]);
});

it.each(trashed)('web_held_place_trash_fixture_conformance: Trash, $name', ({ input: i, expect: want }) => {
  const rows = ui.cardsOf(aside(i));
  expect(rows.map((c) => ({ op_id: c.id, lines: c.reasons, restore: ui.actions(c)[0] === ui.RESTORE && !c.disabled, delete_forever: ui.more(c).includes(ui.ERASE) && !c.eraseOff,
    why_not: c.whyNot, deleting: c.deleting }))).toEqual(want.rows.map((r) => ({ deleting: false, ...r })));
  for (const press of want.presses ?? []) {
    const { app, desk, cards } = on(i, true, i.op_ids);
    desk.press(press.press, cards().find((c) => c.id === press.op_id)!);
    if (press.confirm) {
      expect([ui.ERASE_ASK.title, ...ui.ERASE_ASK.lines]).toEqual(press.confirm);
      if (press.then) { app.now = { ...app.now, ...press.then }; app.i.can_erase = press.then.can_erase; }
      desk.confirm();
    }
    expect([...app.batches, ...app.units].flat()).toEqual(press.ops);
    expect(app.units.length).toBe(press.press === ui.ERASE && press.ops.length ? 1 : 0);
    if (press.unit !== undefined) expect(press.ops.length > 1).toBe(press.unit);
    if (press.says) expect(desk.screen.error).toBe(press.says);
    if (press.toast) expect(desk.screen.said).toBe(press.toast);
  }
});

it('web_held_place_restored_plus_lineage_and_body_define', () => {
  // the restored item is confirmed beside it, and no replacement names it
  const restored = placed(input('restored too'));
  expect(restored.map((o) => o.kind)).toEqual(['front.change', 'front.review_resolve', 'front.review_resolve']);
  expect(restored[0].payload.replaces).toEqual(['held:sw-9#lineage']);
  expect(answers(restored.slice(1))).toEqual([['held:sw-9#lineage', 'replaced'], ['held:sw-9#restored', 'apply']]);
  expect(restored[2].payload).not.toHaveProperty('by');
  // Body first, and never in the ledger's `by`; nothing to make it for when nothing takes the change's place
  const body = placed(input('no front system yet'));
  expect([body[0].kind, body[0].entity_id, body[2].payload.by]).toEqual(['front.define', 'acct', [body[1].id]]);
  const gone = { ...input('someone whose lineage ended left out, nobody else'), configured: false };
  expect(placed(gone).map((o) => o.kind)).toEqual(['front.review_resolve']);
});

const one = (change: object, ...ask: HeldPlacing['ask']): HeldPlacing => ({ item: 'held:x#lineage', others: [], front: 'f', at: 9, change: change as HeldChange, ask });
const kit = { member: 'kit', ids: ['kb', 'kc'], ended: false };

it('a switch keeps what is not asked about', () => {
  const entry = (id: string, type = 'member', is_primary = false, layer_id = 'front') => ({ subject_type: type, subject_id: id, layer_id, is_primary, text: `${id}'s` });
  // a subsystem with the id of somebody asked about is no member; what an entry has besides stays
  const p = one({ action: 'switch', note: null, notify: 'silent', based_on: 'z', entries: [entry('kit', 'group'), entry('kit', 'member', true, 'co'), entry('kai')] },
    kit, { member: 'kai', ids: ['kb', 'kd'], ended: false });
  expect(place.kept(p)).toEqual([{ type: 'group', id: 'kit', layer: 'front' }]);
  const start = place.start(p);
  expect(start.kit).toEqual([{ member: 'kb', layer: 'co' }, { member: 'kc', layer: 'co' }]);
  const [change] = place.placeOps(p, start, 'acct', true, ids(['a', 'b']));
  expect([change.entity_id, Object.keys(change.payload).sort()]).toEqual(['f', ['action', 'effective_at', 'entries', 'history_only', 'replaces']]);
  const entries = change.payload.entries as { subject_id: string; is_primary: boolean; text: string }[];
  expect(entries.map((e) => [e.subject_id, e.is_primary])).toEqual([['kit', false], ['kb', true], ['kc', false], ['kd', false]]);
  expect([place.primary(p, start), entries[1].text]).toEqual([{ type: 'member', id: 'kb' }, "kit's"]);
});

it('picking someone else and their layer; who is primary goes by the rows, not by the order of ticking', () => {
  const p = one({ action: 'add', entry: { subject_type: 'member', subject_id: 'kit', layer_id: 'co', is_primary: true } }, kit);
  const rows = ['kb', 'kc', 'moss'];
  const tick = (picks: HeldPicks, ...who: string[]) => who.reduce((now, id) => place.toggle(p, now, 'kit', id, rows), picks);
  const primary = (picks: HeldPicks) => place.primary(p, picks)?.id ?? null;
  const start = place.start(p);
  expect([place.layered(p), primary(tick(start, 'kb'))]).toEqual([true, 'kc']);
  expect(tick(start, 'kb', 'kb')).toEqual(start);
  const nobody = tick(start, 'kb', 'kc');
  expect([primary(nobody), place.problem(p, nobody)]).toEqual([null, 'Pick who this was.']);
  const moss = place.onLayer(tick(nobody, 'moss'), 'kit', 'moss', 'front');
  expect(place.problem(p, moss)).toBeNull();
  expect(place.placeOps(p, moss, 'acct', true, ids(['a', 'b']))[0].payload.entry).toMatchObject({ subject_id: 'moss', layer_id: 'front' });
  expect(place.layered(one({ action: 'remove', subject_type: 'member', subject_id: 'kit' }))).toBe(false);
});

it('placing from the card to the ops, and nothing is written while nobody is picked', async () => {
  const { app, desk, cards, done } = on(input('a switch, both heirs, beside someone'), false);
  desk.press(ui.PLACE, cards()[0]);
  const ask = desk.screen.ask as Extract<HeldAsk, { kind: 'place' }>;
  expect(ask.picks).toEqual(place.start(cards()[0].placing!));
  desk.choose({ ...ask, picks: { kit: [] } });
  desk.confirm();
  expect([desk.screen.ask?.kind, app.units]).toEqual(['place', []]);
  desk.choose({ ...ask, picks: { kit: [{ member: 'kc', layer: 'front' }] } });
  desk.confirm();
  expect([app.units.length, app.batches, cards(), desk.screen.said]).toEqual([1, [], [], 'Saving…']);
  await done();
  expect(desk.screen.said).toBe('Applied.');
});

it('a change corrected while it was being placed is not placed', () => {
  const { app, desk, cards } = on(input('a switch, both heirs, beside someone'), false);
  desk.press(ui.PLACE, cards()[0]);
  app.now = JSON.parse(JSON.stringify(app.now).replaceAll('"fern"', '"kc"'));
  desk.confirm();
  expect([app.units, desk.screen.error]).toEqual([[], ui.CHANGED]);
});

it('web_held_trash_restore_erase_unit_and_follower_tab', async () => {
  const two = () => input('a change held for two reasons');
  const a = on(two(), true);
  expect(a.app.asked).toEqual(['held:sw-9#lineage', 'held:sw-9#unsettled']);
  a.desk.press(ui.ERASE, a.cards()[0]);
  a.desk.confirm();
  expect([a.app.units.map(answers), a.desk.screen.said]).toEqual([[[['held:sw-9#lineage', 'erase'], ['held:sw-9#unsettled', 'erase']]], 'Deleting…']);
  a.desk.press(ui.RESTORE, a.cards()[0]);
  expect([off(a.cards()[0]), a.app.batches]).toEqual([true, []]);
  delete a.app.now.outcomes['sw-9'];
  a.again();
  expect([a.desk.screen.said, a.desk.screen.acted, a.cards()]).toEqual(['Deleted forever.', true, []]);

  const b = on(two(), true);
  b.desk.press(ui.RESTORE, b.cards()[0]);
  expect(answers(b.app.batches[0]).map((x) => x[1])).toEqual(['hold', 'hold']);
  await b.done();
  expect(b.desk.screen.said).toBe('Back in Waiting for you.');

  // only what was set aside goes back; all of it is deleted
  const i = two();
  i.view.items.find((x) => x.item_id.endsWith('#unsettled'))!.resolution = 'apply';
  const [row] = ui.cardsOf(aside(i));
  expect(ui.restoreOps('acct', row, () => 'x').map((o) => o.payload.review_id)).toEqual(['held:sw-9#lineage']);
  expect(row.erase.length).toBe(2);

  // a tab that doesn't sync can restore, and never delete
  const c = on({ ...input('a remap that can be deleted'), leader: false, can_erase: [] }, true);
  expect([ui.more(c.cards()[0]), c.cards()[0].whyNot]).toEqual([[], 'Open Chorus in one tab to delete forever.']);
  c.desk.press(ui.RESTORE, c.cards()[0]);
  expect(c.app.batches.length).toBe(1);
});

it('a deletion shows on both pages, also on one opened later', () => {
  const { app, desk, cards } = on(input('a remap that can be deleted'), true);
  desk.press(ui.ERASE, cards()[0]);
  desk.confirm();
  // restored on another device before the server deleted it
  app.now.outcomes['rm-1'] = { state: 'waiting' };
  const waiting = new HeldDesk(app);
  waiting.show(app.view());
  expect(ui.cardsOf(waiting.screen.section)[0].deleting).toBe(true);
});

it('Trash is said to be empty only when it is', () => {
  const checking = 'Checking held changes. Some may not be listed yet.';
  const view = (more: object) => ({ on: true, checking: false, ...more }) as HeldView;
  expect(ui.trashEmpty(view({ on: false }), false)).toBe('Trash is empty');
  expect(ui.trashEmpty(view({}), false)).toBe('Trash is empty');
  expect(ui.trashEmpty(view({ checking: true }), false)).toBe(checking);
  expect(ui.trashEmpty(view({ checking: true }), true)).toBe('Nothing here');
  expect(ui.trashEmpty(null, false)).toBeNull();
  const words = wordsOf(input('nothing set aside'));
  expect([true, false].map((c) => ui.trash(view({ checking: c }), words, new Set(), { live: true, leader: true }).empty)).toEqual([checking, 'Nothing set aside.']);
});

it('why it cannot be deleted: what lasts first, then the other tab, the connection, checking', () => {
  const why = (name: string, reach: Partial<Case['input']> = {}) => {
    const i = { ...input(name), can_erase: [], status: 'offline', leader: false, ...reach };
    return ui.cardsOf(aside(i, { ...i.view, checking: true }))[0].whyNot;
  };
  expect(why('a remap that created members')).toBe("Can't be deleted forever: it created members.");
  expect(why('a remap whose edits were handled')).toBe("Can't be deleted forever: its edits were already handled.");
  expect(why('a restored switch')).toBeNull();
  expect(why('a remap that can be deleted')).toBe('Open Chorus in one tab to delete forever.');
  expect(why('a remap that can be deleted', { leader: true })).toBe('Connect to your server to delete forever.');
  expect(why('a remap that can be deleted', { leader: true, status: 'live' })).toBe('Checking with your server.');
});

// core can't say `paused` yet: these are made by hand from its answers
it('web_held_place_and_trash_while_paused', () => {
  const i = input('a remap that can be deleted');
  i.view.paused = true;
  const s = aside(i);
  const [row] = ui.cardsOf(s);
  expect(s.banners).toEqual(['Held changes are paused on your server. What you chose here is saved and sent when it goes on.']);
  expect([ui.more(row), row.eraseOff, row.disabled]).toEqual([['Delete forever'], true, false]);
  const t = on(i, true);
  t.desk.press(ui.ERASE, t.cards()[0]);
  expect(t.desk.screen.ask).toBeNull();
  t.desk.press(ui.RESTORE, t.cards()[0]);
  expect([t.app.batches.length, t.desk.screen.said]).toEqual([1, s.banners[0]]);
  const p = input('a switch, both heirs, beside someone');
  p.view.paused = true;
  const w = on(p, false);
  w.desk.press(ui.PLACE, w.cards()[0]);
  w.desk.confirm();
  expect([w.app.units.length, w.desk.screen.said]).toEqual([1, s.banners[0]]);
});

it('the part of Trash that is held changes: only under All, searchable, and never a bare heading', () => {
  const i = input('a remap that can be deleted');
  const s = aside(i);
  expect(ui.asideList(s, false, 'all', '')).toEqual({ rows: ui.cardsOf(s), visible: true, empty: null });
  for (const word of ['remap', 'KIT', ' phone ']) expect(ui.asideList(s, false, 'all', word).rows.length, word).toBe(1);
  expect(ui.asideList(s, false, 'all', 'nothing like it')).toEqual({ rows: [], visible: false, empty: 'Nothing here' });
  expect(ui.asideList(s, true, 'all', 'nothing like it').visible).toBe(true); // after a press, for the focus and what is said
  expect(ui.asideList(s, true, 'messages', '')).toMatchObject({ rows: [], visible: false });
  const none = ui.trash({ on: true, checking: false } as HeldView, wordsOf(i), new Set(), { live: true, leader: true });
  expect([ui.asideList(none, false, 'all', '').visible, ui.asideList(none, true, 'all', '')]).toEqual([false, { rows: [], visible: true, empty: 'Nothing set aside.' }]);
  // with the cap off there is nothing of it, whatever was pressed before
  const off = ui.trash({ on: false } as HeldView, wordsOf(i), new Set(), { live: true, leader: true });
  expect(ui.asideList(off, false, 'all', '')).toMatchObject({ rows: [], visible: false });
  expect(ui.asideList(null, false, 'all', '')).toMatchObject({ rows: [], visible: false });
  // broken evidence: the banner says it, and connecting would not help
  const broken = ui.trash({ ...i.view, quarantined: true }, wordsOf(i), new Set(), { live: false, leader: true });
  expect([broken.banners.length, ui.cardsOf(broken)[0].disabled, ui.cardsOf(broken)[0].whyNot]).toEqual([1, true, null]);
});

it('what the sheet asks, in words', () => {
  const words = { name: (id: string) => ({ kit: 'Kit', kai: 'Kai', fern: 'Fern', kb: 'Kb' })[id] ?? id, subject: (_: string, id: string) => ({ fern: 'Fern' })[id] ?? id, layer: () => 'Fronting' };
  expect([place.asks({ member: 'kit' }, words), place.leaves({ member: 'kai' }, words), place.layerOf('kb', words)]).toEqual(['Who was Kit?', 'Leave Kai out', 'Layer of Kb']);
  const fern = { type: 'member', id: 'fern', layer: 'front' };
  expect([place.stays(fern, null, words), place.stays(fern, { type: 'member', id: 'fern' }, words), place.stays(fern, { type: 'group', id: 'fern' }, words)])
    .toEqual(['Fern (Fronting)', 'Fern (Fronting) · Primary', 'Fern (Fronting)']);
});
