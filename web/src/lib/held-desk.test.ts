// What a press on a held change does, without a screen (IDENTITY §8.5). Android's `HeldDeskTest` presses the same.
import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { HeldDesk, off, type HeldApp } from './held-desk';
import * as ui from './held-ui';
import type { HeldWrite } from './held-place';
import type { HeldItem, HeldOp, HeldView } from './sync/client';

type State = 'waiting' | 'trash' | 'applied' | 'replaced' | 'erased';

/** A stand-in for the app: `states` is what core says of each change; an answer shows in it at once. */
class App implements HeldApp {
  account = 'acct';
  states: Record<string, State | undefined> = {};
  devices: Record<string, string> = {};
  /** more reasons than being late, by change */
  more: Record<string, Partial<HeldItem>[]> = {};
  flags: Partial<HeldView> = {};
  live = true;
  leader = true;
  erasable = true;
  cannotSave = '';
  asked: string[] = [];
  issueReads = 0;
  timeReads = 0;
  batches: HeldWrite[][] = [];
  units: HeldWrite[][] = [];
  has = new Set<string>();
  codes = new Map<string, { code: string; message: string }>();
  private erases = new Map<string, string>();
  private n = 0;
  constructor(...ids: string[]) { for (const id of ids) this.states[id] = 'waiting'; }

  reach() { return { live: this.live, leader: this.leader }; }
  view(): HeldView {
    const ids = Object.keys(this.states).filter((id) => this.states[id]);
    const op = (id: string, i: number): HeldOp => {
      const erase = this.erases.get(id);
      return { id, kind: 'front.change', entity_id: 'acct', device_id: this.devices[id] ?? 'phone', at: i + 1, payload: {},
        change: { action: 'remove', subject_type: 'member', subject_id: id }, ...(erase && { erase: { refused: this.codes.get(erase) ?? null } }) } as unknown as HeldOp;
    };
    return structuredClone({
      on: true, checking: false, settling: false, quarantined: false, paused: false, waiting_remaps: 0,
      items: ids.flatMap((id) => (this.more[id] ?? [{ item_id: `held:${id}`, reason: 'unsettled' }]).map((i) => ({ op_id: id, detail: [], resolution: null, ...i }))),
      outcomes: Object.fromEntries(ids.map((id) => [id, { state: this.states[id] }])), ops: Object.fromEntries(ids.map((id, i) => [id, op(id, i)])), ...this.flags,
    }) as unknown as HeldView;
  }
  remapTimes() { this.timeReads++; return []; }
  words(): ui.HeldWords {
    return { name: (id) => id, subject: (_, id) => id, layer: String, front: () => null, devices: new Map([['phone', 'Phone'], ['tablet', 'Tablet']]), me: undefined, date: String, time: (at) => `time ${at}` };
  }
  canErase(item: string) { this.asked.push(item); return this.erasable; }
  configured() { return true; }
  batch(ops: HeldWrite[]) { this.save(ops); this.batches.push(ops); }
  unit(ops: HeldWrite[]) { this.save(ops); this.units.push(ops); }
  private save(ops: HeldWrite[]) {
    if (this.cannotSave) throw new Error(this.cannotSave);
    for (const o of ops) {
      if (o.kind !== 'front.review_resolve') continue;
      const id = String(o.payload.review_id).replace('held:', '').split('#')[0];
      if (o.payload.resolution === 'erase') this.erases.set(id, o.id);
      else this.states[id] = ({ hold: 'waiting', discard: 'trash', replaced: 'replaced' } as Record<string, State>)[String(o.payload.resolution)] ?? 'applied';
    }
  }
  refused(ops: string[]) { this.issueReads++; return ops.flatMap((o) => this.codes.get(o)?.code ?? []); }
  async taken(ops: string[]) { return ops.every((o) => this.has.has(o)); }
  newId() { return `op-${++this.n}`; }
  refuse(op: string, code: string, message = '') { this.codes.set(op, { code, message }); }
}

function open(...ids: string[]) {
  const app = new App(...ids);
  const desk = new HeldDesk(app);
  desk.show(app.view());
  const card = (id: string) => ui.cardsOf(desk.screen.section).find((c) => c.id === id)!;
  return { app, desk, card, again: () => desk.show(app.view()), tap: (label: string, id: string) => desk.press(label, card(id)), ids: () => ui.cardsOf(desk.screen.section).map((c) => c.id) };
}
const answers = (ops: HeldWrite[]) => ops.map((o) => [o.payload.review_id, o.payload.resolution]);

it('a later answer refreshes the cards together with the announcement', async () => {
  const { app, tap, desk, ids } = open('a', 'b');
  tap(ui.APPLY, 'a');
  expect(ids()).toEqual(['b']);
  app.states.a = 'waiting';
  app.has.add('op-1');
  await desk.follow();
  expect(ids()).toEqual(['a', 'b']);
  expect(desk.screen.said).toBeNull();
});

it('a link leads to the heading once, also when core answers late', () => {
  const { desk, again, app } = open('a');
  expect(desk.screen.focus).toBeNull();
  desk.linked(5);
  expect(desk.screen.focus).toEqual({ card: null, top: true });
  desk.focused();
  desk.linked(5); again();
  expect(desk.screen.focus).toBeNull();
  const late = new HeldDesk(app);
  late.linked(7);
  expect(late.screen.focus).toBeNull();
  late.show(app.view());
  expect(late.screen.focus).toEqual({ card: null, top: true });
});

it('a press is written though something else synced meanwhile, and a changed card is not answered', () => {
  const { app, desk, tap, ids } = open('a', 'b');
  app.states.other = 'waiting'; // arrived, and not yet handed in
  tap(ui.APPLY, 'a');
  expect(answers(app.batches[0])).toEqual([['held:a', 'apply']]);
  expect([desk.screen.error, ids()]).toEqual([null, ['b', 'other']]);
  app.devices.b = 'tablet';
  tap(ui.APPLY, 'b');
  expect([app.batches.length, desk.screen.error, desk.screen.focus]).toEqual([1, ui.CHANGED, { card: 'b', top: false }]);
  desk.quiet();
  expect(desk.screen.error).toBe(ui.CHANGED); // it stands nowhere else
  desk.press(ui.DISCARD_ALL, null, ui.cardsOf(desk.screen.section));
  expect(desk.screen.error).toBeNull();
});

it('Discard all takes only what was there when it asked', () => {
  const { app, desk, again, ids } = open('a', 'b');
  desk.press(ui.DISCARD_ALL, null, ui.cardsOf(desk.screen.section));
  app.states.c = 'waiting';
  again();
  expect(ids()).toEqual(['a', 'b', 'c']);
  desk.confirm();
  expect(answers(app.batches[0])).toEqual([['held:a', 'discard'], ['held:b', 'discard']]);
  expect(ids()).toEqual(['c']);
});

it('a second press on a card that just went is no second answer', () => {
  const { app, desk, card } = open('a', 'b');
  const was = card('a');
  const before = app.view();
  desk.show(before);
  desk.press(ui.APPLY, was);
  desk.show(before); // new names came before core's new answer
  desk.press(ui.APPLY, was); desk.press("Apply Phone's", null, [was]);
  expect(app.batches.length).toBe(1);
  expect([desk.screen.error, desk.screen.said]).toEqual([null, ui.SAVING]);
});

it('nothing is said to be done before the server has it', async () => {
  const { app, desk, again, tap, card, ids } = open('a', 'b', 'c');
  tap(ui.APPLY, 'a');
  desk.quiet();
  await desk.follow();
  expect(desk.screen.said).toBe('Saving…');
  app.has.add('op-1');
  await desk.follow();
  expect(desk.screen.said).toBe('Applied.');
  desk.quiet();
  expect(desk.screen.said).toBeNull();

  tap(ui.SET_ASIDE, 'b');
  app.refuse('op-2', 'forbidden'); app.states.b = 'waiting';
  again();
  expect([desk.screen.said, desk.screen.error, ids(), off(card('b'))]).toEqual([null, 'Not saved. Look at it again in Waiting for you.', ['b', 'c'], false]);

  app.live = false;
  tap(ui.APPLY, 'c');
  expect(desk.screen.said).toBe("Saved on this device. Your server checks it when you're online.");
  desk.quiet();
  app.live = true; app.has.add('op-3');
  again();
  await desk.follow();
  expect(desk.screen.said).toBeNull();
});

it('what is said is what became of the change, not what was pressed', async () => {
  for (const [press, state, said] of [
    [ui.APPLY, 'applied', 'Applied.'], [ui.SET_ASIDE, 'trash', 'Set aside in Trash.'],
    [ui.APPLY, undefined, ui.ERASED_ELSEWHERE], [ui.SET_ASIDE, 'erased', ui.ERASED_ELSEWHERE],
    [ui.APPLY, 'waiting', null], [ui.APPLY, 'trash', null], [ui.SET_ASIDE, 'applied', null],
  ] as const) {
    const { app, desk, tap } = open('a', 'b');
    tap(press, 'a');
    app.has.add('op-1'); app.states.a = state;
    await desk.follow();
    expect([press, state, desk.screen.said, desk.screen.error]).toEqual([press, state, said, null]);
  }
  const view = (states: Record<string, State>, more: object = {}) => ({ on: true, outcomes: Object.fromEntries(Object.entries(states).map(([id, state]) => [id, { state }])), ...more }) as unknown as HeldView;
  const both = view({ a: 'applied', b: 'trash' });
  expect([ui.became(ui.APPLY_ALL, both, ['a']), ui.became(ui.APPLY_ALL, both, ['a', 'b']), ui.became(ui.APPLY_ALL, both, ['a', 'gone'])]).toEqual(['Applied.', null, null]);
  const placed = view({ a: 'replaced', b: 'waiting' });
  expect([ui.became(ui.PLACE, placed, ['a']), ui.became(ui.PLACE, placed, ['b']), ui.became(ui.RESTORE, placed, ['b'])]).toEqual(['Applied.', null, 'Back in Waiting for you.']);
});

it('"deleted forever" is said only of a list that is whole: held review on, nothing to repair, not checking', async () => {
  for (const flags of [{ on: false }, { quarantined: true }, { checking: true }] as Partial<HeldView>[]) {
    // pressed, then gone from the list
    const { app, desk, tap } = open('a', 'b');
    tap(ui.APPLY, 'a');
    app.has.add('op-1'); app.states.a = undefined; app.flags = flags;
    await desk.follow();
    expect([flags, desk.screen.said]).toEqual([flags, null]);
    // being deleted, then gone from the list
    const b = open('a');
    b.tap(ui.ERASE, 'a'); b.desk.confirm();
    b.desk.quiet();
    b.app.states.a = undefined; b.app.flags = flags;
    b.again();
    expect([flags, b.desk.screen.said, b.desk.screen.error]).toEqual([flags, null, null]);
    b.app.flags = {};
    b.again();
    expect(b.desk.screen.said).toBe('Deleted forever.');
  }
});

// HeldUi.became at 5b7f30e0. A null state means the change is absent.
const results = JSON.parse(readFileSync(new URL('../../../fixtures/identity/held/became.json', import.meta.url), 'utf8')) as {
  states: (State | null)[]; words: Record<string, (string | null)[]>;
};
it.each(Object.entries(results.words))('what became of a change after %s', (press, words) => {
  const { app } = open('a');
  expect(results.states.map((state) => {
    app.states.a = state ?? undefined;
    return ui.became(press, app.view(), ['a']);
  })).toEqual(words);
  for (const flags of [{ on: false }, { checking: true }, { quarantined: true }]) {
    app.flags = flags;
    app.states.a = undefined;
    expect(ui.became(press, app.view(), ['a'])).toBe(press === ui.MORE ? ui.CHANGED : null);
  }
});

it('absence needs a change to check and no contrary evidence', () => {
  const view = open('a').app.view()!;
  expect(ui.became(ui.APPLY, view, [])).toBeNull();
  expect(ui.became(ui.MORE, { ...view, outcomes: { a: { state: 'unknown' as never } } }, ['a'])).toBe(ui.CHANGED);
});

it('an answer to what was deleted meanwhile says so, until the page is left', () => {
  const { app, desk, again, tap } = open('a');
  tap(ui.APPLY, 'a');
  app.refuse('op-1', 'already_erased'); app.states.a = undefined;
  again();
  expect(desk.screen.error).toBe('This change was deleted forever on another device.');
  desk.quiet();
  expect(desk.screen.error).not.toBeNull();
  desk.leave();
  expect(desk.screen.error).toBeNull();
});

it('a refusal puts the card back though core says word for word what it said before', () => {
  const { app, desk, tap, ids } = open('a');
  const before = app.view();
  desk.show(before);
  tap(ui.APPLY, 'a');
  expect(ids()).toEqual([]);
  app.refuse('op-1', 'forbidden'); app.states.a = 'waiting';
  desk.show(before);
  expect([ids(), desk.screen.error]).toEqual([['a'], ui.HELD_REFUSED]);
});

it('Deleted is said only once it is gone, and nothing can be pressed until then', () => {
  const { app, desk, again, tap, card } = open('a', 'b');
  tap(ui.ERASE, 'a');
  expect(desk.screen.ask?.kind).toBe('erase');
  desk.confirm();
  expect(answers(app.units[0])).toEqual([['held:a', 'erase']]);
  expect([desk.screen.said, card('a').deleting, off(card('a')), desk.screen.focus]).toEqual(['Deleting…', true, true, { card: 'a', top: false }]);
  tap(ui.APPLY, 'a'); tap(ui.ERASE, 'a'); tap(ui.MORE, 'a');
  expect([desk.screen.ask, app.batches.length, app.units.length, desk.screen.section!.bulk]).toEqual([null, 0, 1, null]);
  // another page, or after a reload: core knows where it stands
  const later = new HeldDesk(app);
  later.show(app.view());
  expect(ui.cardsOf(later.screen.section)[0].deleting).toBe(true);
  app.states.a = undefined;
  again();
  expect(desk.screen.said).toBe('Deleted forever.');
  const fresh = new HeldDesk(app);
  fresh.show(app.view());
  expect(fresh.screen.said).toBeNull(); // not news to who wasn't there
});

it('a sentence said again is another one: each answer is read out, and nothing is read twice for one', () => {
  const { app, desk, again, tap } = open('a', 'b', 'c', 'd', 'e');
  app.live = false;
  const turns: number[][] = [];
  const now = () => { turns.push([desk.screen.turn.said, desk.screen.turn.error]); return desk.screen.said ?? desk.screen.error; };
  tap(ui.SET_ASIDE, 'a'); const first = now();
  again(); again(); now(); // a message came
  tap(ui.SET_ASIDE, 'b');
  expect(now()).toBe(first);
  // a press that can't be done, twice
  app.cannotSave = 'The disk is full.';
  tap(ui.APPLY, 'c'); now();
  tap(ui.APPLY, 'c'); now();
  app.cannotSave = '';
  // two deletions that end one after the other
  app.live = true;
  for (const id of ['d', 'e']) { tap(ui.ERASE, id); desk.confirm(); }
  app.states.d = undefined; again(); expect(now()).toBe(ui.DELETED);
  app.states.e = undefined; again(); expect(now()).toBe(ui.DELETED);
  const [a, same, b, x, y, d, e] = turns;
  expect(same).toEqual(a);
  expect(b[0]).toBeGreaterThan(a[0]);
  expect(y[1]).toBeGreaterThan(x[1]);
  expect(e[0]).toBeGreaterThan(d[0]);
});

it('a card that goes by itself gives the focus on, if it has it: deleted here, or answered elsewhere', () => {
  for (const [how, ids, gone, focus] of [
    ['deleted', ['a', 'b', 'c'], 'b', { card: 'c', top: false }], ['deleted', ['a'], 'a', { card: null, top: true }],
    ['elsewhere', ['a', 'b', 'c'], 'b', { card: 'c', top: false }], ['elsewhere', ['a'], 'a', { card: null, top: true }],
  ] as const) {
    for (const there of [true, false]) {
      const app = new App(...ids);
      const desk = new HeldDesk(app, false, undefined, (id) => there && id === gone);
      desk.show(app.view());
      if (how === 'deleted') { desk.press(ui.ERASE, ui.cardsOf(desk.screen.section).find((c) => c.id === gone)!); desk.confirm(); }
      desk.focused();
      desk.show(app.view());
      expect(desk.screen.focus).toBeNull();
      app.states[gone] = how === 'deleted' ? undefined : 'applied';
      desk.show(app.view());
      expect([how, there, desk.screen.focus]).toEqual([how, there, there ? focus : null]);
      expect(ui.appears(desk.screen.section, desk.screen.acted)).toBe(how === 'deleted' || there || ids.length > 1); // the heading is there to get it
    }
  }
});

it('answered elsewhere while "More" is open: the sheet goes, and what became of it is said once', () => {
  for (const [state, says, flags] of [
    ['applied', 'It became part of your history on another device.', {}], ['replaced', 'It became part of your history on another device.', {}],
    ['trash', 'Set aside in Trash.', {}], ['erased', ui.ERASED_ELSEWHERE, {}], [undefined, ui.ERASED_ELSEWHERE, {}],
    [undefined, ui.CHANGED, { checking: true }], // it isn't known what became of it
  ] as const) {
    for (const ids of [['a', 'b'], ['a']]) {
      const { app, desk, again, tap } = open(...ids);
      tap(ui.MORE, 'a');
      app.states.a = state; app.flags = flags;
      again();
      expect([state, desk.screen.ask, desk.screen.error, desk.screen.said]).toEqual([state, null, says, null]);
      expect([desk.screen.focus, desk.screen.acted]).toEqual([ids.length > 1 ? { card: 'b', top: false } : { card: null, top: true }, true]);
      desk.focused();
      const said = desk.screen;
      again();
      expect([desk.screen.error, desk.screen.focus, desk.screen.ask]).toEqual([said.error, null, null]);
    }
  }
  // being deleted on another device first: one sentence, not two
  const { app, desk, again, tap } = open('a', 'b');
  tap(ui.MORE, 'a');
  app.flags = { ops: { ...app.view().ops, a: { ...app.view().ops.a!, erase: { refused: null } } } } as never;
  again();
  tap(ui.ERASE, 'a');
  expect([desk.screen.ask, desk.screen.error, desk.screen.focus, app.units.length]).toEqual([null, ui.CHANGED, { card: 'a', top: false }, 0]); // no dead button
  const b = open('a', 'b');
  b.tap(ui.MORE, 'a');
  b.app.flags = app.flags; b.again();
  b.app.flags = {}; b.app.states.a = undefined; b.again();
  expect([b.desk.screen.error, b.desk.screen.said]).toEqual([ui.ERASED_ELSEWHERE, null]);
});

it('in Trash too: restored elsewhere while "More" is open', () => {
  const app = new App('a');
  app.states.a = 'trash'; app.more.a = [{ item_id: 'held:a', reason: 'unsettled', resolution: 'discard' }];
  const desk = new HeldDesk(app, true);
  desk.show(app.view());
  desk.press(ui.MORE, ui.cardsOf(desk.screen.section)[0]);
  app.states.a = 'waiting';
  desk.show(app.view());
  expect([desk.screen.ask, desk.screen.error]).toEqual([null, 'Back in Waiting for you.']);
});

it('applied or placed elsewhere while it was being deleted', () => {
  for (const state of ['applied', 'replaced'] as const) {
    const { app, desk, again, tap } = open('a', 'b');
    tap(ui.ERASE, 'a'); desk.confirm();
    app.states.a = state;
    again();
    expect([desk.screen.said, desk.screen.error]).toEqual([null, 'It became part of your history on another device.']);
  }
});

it('a refused deletion gives the buttons back with the reason', () => {
  const { app, desk, again, tap, card } = open('a', 'b');
  for (const id of ['a', 'b']) { tap(ui.ERASE, id); desk.confirm(); }
  app.refuse('op-1', 'forbidden', 'Another change leans on this one.'); app.refuse('op-2', 'already_applied');
  again();
  expect([off(card('a')), card('a').problem, card('b').problem, desk.screen.error])
    .toEqual([false, 'Not deleted · another change leans on this one', 'It became part of your history on another device.', card('a').problem]);
  tap(ui.APPLY, 'b');
  expect(app.batches.length).toBe(1);
});

it('a deletion pressed too late, offline or in a tab that does not sync writes nothing and says why', () => {
  const { app, desk, tap, again } = open('a', 'b');
  tap(ui.ERASE, 'a');
  app.states.a = 'applied'; app.erasable = false;
  desk.confirm();
  expect(desk.screen.error).toBe('It became part of your history on another device.');
  app.erasable = true;
  again();
  for (const [set, says] of [
    [() => { app.live = false; }, 'Connect to your server to delete forever.'],
    [() => { app.leader = false; }, 'Open Chorus in one tab to delete forever.'],
    [() => { app.live = app.leader = true; app.flags = { checking: true }; }, 'Checking with your server.'],
    [() => { app.flags = {}; app.cannotSave = 'The disk is full.'; }, 'Nothing was changed. The disk is full.'],
  ] as const) {
    tap(ui.ERASE, 'b');
    set();
    desk.confirm();
    expect(desk.screen.error).toBe(says);
  }
  expect(app.units).toEqual([]);
});

it('core is asked about the log only for what waits, and only for a new answer', () => {
  const app = new App('a', 'b');
  app.states.done = 'applied'; app.states.aside = 'trash';
  const desk = new HeldDesk(app);
  const view = app.view();
  desk.show(view);
  expect(app.asked).toEqual(['held:a', 'held:b']);
  app.asked = [];
  for (let i = 0; i < 3; i++) desk.show(view); // chat messages
  expect([app.asked, app.timeReads]).toEqual([[], 1]);
  desk.press(ui.APPLY_ALL, null, ui.cardsOf(desk.screen.section));
  app.issueReads = 0;
  desk.show(app.view());
  expect(app.issueReads).toBeLessThanOrEqual(2); // the issues once, not once for each op of the press
});

it('a question stays whatever comes, and the focus goes back, then on', () => {
  const { desk, again, tap } = open('a', 'b');
  tap(ui.MORE, 'a');
  again();
  expect(desk.screen.ask?.kind).toBe('more');
  desk.close();
  expect([desk.screen.ask, desk.screen.focus]).toEqual([null, { card: 'a', top: false }]);
  tap(ui.APPLY, 'a');
  expect(desk.screen.focus).toEqual({ card: 'b', top: false });
  tap(ui.APPLY, 'b');
  expect([desk.screen.focus, desk.screen.acted]).toEqual([{ card: null, top: true }, true]);
  desk.leave();
  expect(desk.screen).toEqual({ section: desk.screen.section, ask: null, acted: false, said: null, error: null, focus: null, turn: desk.screen.turn });
});

it('two devices of one name, or of none, are told apart', () => {
  const app = new App('a', 'b', 'c');
  app.devices = { a: 'x', b: 'y', c: 'tablet' };
  expect(ui.section(app.view(), app.words()).groups.map((g) => [g.device, g.apply])).toEqual([
    ['Tablet', "Apply Tablet's"], ['Another device · time 2', "Apply the other device's"], ['Another device · time 1', "Apply the other device's"]]);
});

it('an answer put back is answered whole, and nobody is asked twice who it was', () => {
  const app = new App('x');
  app.more.x = [{ item_id: 'held:x#lineage', reason: 'lineage', resolution: 'replaced' }, { item_id: 'held:x#restored', reason: 'restored' }];
  const [card] = ui.cardsOf(ui.section(app.view(), app.words()));
  expect([ui.actions(card), card.items]).toEqual([['Apply', 'Set aside'], ['held:x#restored']]);
});

it('a placement too large for one unit writes nothing and says so', () => {
  const app = new App('x');
  const ids = Array.from({ length: 64 }, (_, i) => `h${i}`);
  app.more.x = [{ item_id: 'held:x#lineage', reason: 'lineage', at: 1, change: { action: 'add', entry: { subject_type: 'member', subject_id: 'x', layer_id: 'front' } }, heirs: { x: { ids, ended: false } } } as never];
  const desk = new HeldDesk(app);
  desk.show(app.view());
  const press = () => { desk.press(ui.PLACE, ui.cardsOf(desk.screen.section)[0]); return desk.screen.ask as Extract<typeof desk.screen.ask, { kind: 'place' }>; };
  press();
  desk.confirm();
  expect([app.units, app.batches, desk.screen.error, desk.screen.said]).toEqual([[], [], 'This change is too large to place in one go.', null]);
  const ask = press(); // 63 of them and the answer: 64 together
  desk.choose({ ...ask, picks: { x: ask.picks.x.slice(1) } });
  desk.confirm();
  expect([app.units[0].length, app.units[0][0].id, desk.screen.error]).toEqual([64, 'op-1', null]);
});
