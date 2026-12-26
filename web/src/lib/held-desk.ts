// The state of "Waiting for you", or of Trash's "Set-aside changes", and what a press on it does, without a screen
// (IDENTITY §8.5). Android's `HeldDesk` agrees. Core answers and writes at once here, so a press compares and writes in one
// go: nothing can come between. Only whether the server has an answer takes a look at what is stored (`follow`).
import { problem, placeOps, start, type HeldPicks, type HeldWrite } from './held-place';
import * as ui from './held-ui';
import type { HeldCard, HeldQuestion, HeldReach, HeldSection, HeldWords } from './held-ui';
import type { HeldView } from './sync/client';

/** What the two lists need of the app: core's answers, and the ways to write. */
export interface HeldApp {
  readonly account: string;
  reach(): HeldReach;
  /** Core's answer now. */
  view(): HeldView | null;
  remapTimes(): { id: string; effective_at: number }[];
  words(): HeldWords;
  canErase(item: string): boolean;
  /** Whether the account has a front system. */
  configured(): boolean;
  batch(ops: HeldWrite[]): void;
  /** The server takes all of them or none; at most `MAX_UNIT`. */
  unit(ops: HeldWrite[]): void;
  /** The codes of those the server refused. */
  refused(ops: string[]): string[];
  /** Whether the server has every one of them. */
  taken(ops: string[]): Promise<boolean>;
  newId(): string;
}

/** What a press asks before it writes: each about the cards as they were when it was opened. */
export type HeldAsk =
  | { kind: 'aside'; card: HeldCard; question: HeldQuestion; release: boolean }
  | { kind: 'place'; card: HeldCard; /** who each of them was, by the member asked about */ picks: HeldPicks }
  | { kind: 'upTo' | 'erase' | 'more'; card: HeldCard }
  | { kind: 'discardAll'; cards: HeldCard[] };

/** Where the focus goes now: a card, else the heading. `top`: the page goes back to the section first. */
export interface HeldFocus { card: string | null; top: boolean }

export interface HeldScreen {
  section: HeldSection | null;
  ask: HeldAsk | null;
  /** Something was pressed: the heading stays until the page is left, for the focus and for what is said. */
  acted: boolean;
  said: string | null;
  error: string | null;
  /** How often each of the two came anew: the same words said of another press are read out again, and stand as long. */
  turn: { said: number; error: number };
  focus: HeldFocus | null;
}
const START: HeldScreen = { section: null, ask: null, acted: false, said: null, error: null, turn: { said: 0, error: 0 }, focus: null };

/** Its buttons are off: a repair is needed, or it is being deleted. */
export const off = (c: HeldCard): boolean => c.deleting || c.disabled;

/** Why a press wrote nothing, in words of its own. */
class Stop extends Error {}

export class HeldDesk {
  screen: HeldScreen = START;
  /** The last answer handed in, and the newest one: after a press it is read here at once, and until the next is handed
   *  in the last one still has the card in it. */
  private given: HeldView | null = null;
  private newest: HeldView | null = null;
  private read: { view: HeldView; reach: string; erasable: Set<string>; remaps: { id: string; effective_at: number }[] } | null = null;
  private sent: { press: string; ops: string[]; changes: string[]; taken: boolean } | null = null;
  /** The cards before a press, and which of them it was about. */
  private left: { before: string[]; about: string[] } | null = null;
  /** Those seen here as being deleted. */
  private going = new Set<string>();
  private link = 0;
  private arrived = 0;

  /** `holds`: whether the focus is in that card now. */
  constructor(private app: HeldApp, private trash = false, private publish: (s: HeldScreen) => void = () => {}, private holds: (card: string) => boolean = () => false) {}

  private set(patch: Partial<HeldScreen>): void {
    const was = this.screen;
    const next = { ...was, ...patch };
    const anew = (k: 'said' | 'error') => was.turn[k] + Number(next[k] !== null && next[k] !== was[k]);
    this.screen = { ...next, turn: { said: anew('said'), error: anew('error') } };
    this.publish(this.screen);
  }

  /** Core's answer; called again with each new one, and when a name or the connection changed. */
  show(view: HeldView | null): void {
    if (!view) return;
    if (view !== this.given) this.newest = view;
    this.given = view;
    this.render();
  }

  private render(): void {
    // put back by a refusal, core's answer can be word for word the one before the press, and isn't handed in again
    const codes = this.sent ? this.app.refused(this.sent.ops) : [];
    if (codes.length) this.newest = this.app.view() ?? this.newest;
    const view = this.newest;
    if (!view) return;
    const section = this.list(view);
    const cards = ui.cardsOf(section);
    const before = ui.cardsOf(this.screen.section).map((c) => c.id);
    const holder = before.find((id) => this.holds(id)); // asked while the page still shows them
    this.set({ section });
    this.tell(view, codes);
    const { ask } = this.screen;
    const looked = ask?.kind === 'more' && !cards.some((c) => c.id === ask.card.id) ? ask.card.id : null;
    if (looked) {
      this.going.delete(looked); // one sentence for it
      this.set({ ask: null, error: ui.elsewhere(view, looked) });
    }
    for (const id of [...this.going]) {
      const end = ui.goneSince(view, id);
      if (!end) continue;
      this.going.delete(id);
      this.set({ said: null, error: null }); // the one before it can have ended the same way
      this.set(end === 'deleted' ? { said: ui.DELETED, error: null, acted: true } : { said: null, error: ui.NOT_ERASED, acted: true });
    }
    const refused = cards.find((c) => c.problem !== null && this.going.delete(c.id));
    if (refused) {
      this.set({ said: null, error: null });
      this.set({ error: refused.problem });
    }
    for (const c of cards) if (c.deleting) this.going.add(c.id);
    const now = cards.map((c) => c.id);
    if (this.left && !this.left.about.some((id) => now.includes(id))) {
      this.onward(this.left.before, this.left.about, now);
      this.left = null;
    } else if (looked) this.onward(before, [looked], now);
    else if (holder && !now.includes(holder)) this.onward(before, [holder], now); // deleted, or answered elsewhere
    this.arrive();
  }

  /** The focus goes on to the next card, else to the heading, which has to be there for it. */
  private onward(before: string[], gone: string[], now: string[]): void {
    const card = ui.focusAfter(before, gone, now);
    this.set({ focus: { card, top: card === null }, acted: true });
  }

  /** The cards, or the rows of Trash. `compare`: only to see whether they are still what they were. */
  private list(view: HeldView, compare = false): HeldSection {
    if (!view.on) return ui.NONE; // not even the names are made
    const reach = this.app.reach();
    // each is a question to core about the whole log: only of what is listed, only for a new answer or another
    // connection, and not to compare cards
    if (!compare && (this.read?.view !== view || this.read.reach !== JSON.stringify(reach))) {
      const listed = new Set(this.trash ? ui.trashed(view) : ui.waiting(view));
      this.read = {
        view, reach: JSON.stringify(reach),
        erasable: new Set(view.items.filter((i) => listed.has(i.op_id)).map((i) => i.item_id).filter((i) => this.app.canErase(i))),
        remaps: listed.size ? this.app.remapTimes() : [],
      };
    }
    const erasable = compare ? new Set<string>() : this.read!.erasable;
    const remaps = this.read?.remaps ?? [];
    return this.trash ? ui.trash(view, this.app.words(), erasable, reach, remaps) : ui.section(view, this.app.words(), erasable, remaps);
  }

  /** What to say of the last press. The server's answer to it ends it. */
  private tell(view: HeldView, codes: string[]): void {
    const s = this.sent;
    if (!s) return;
    if (codes.length) {
      this.sent = null;
      this.left = null;
      this.set({ said: null, error: view.on && !view.quarantined && codes.includes('already_erased') ? ui.ERASED_ELSEWHERE : this.trash ? ui.STILL_ASIDE : ui.HELD_REFUSED });
    } else if (s.taken) {
      // said again of each newer answer until it was there long enough: what is stored can be ahead of this tab's list
      const words = ui.became(s.press, view, s.changes);
      if (!words) this.sent = null;
      this.set({ said: words });
    } else {
      this.set({ said: ui.said(this.app.reach().live, view.paused) });
      void this.follow();
    }
  }

  /** Whether the server has the last answer by now. The page asks again while it says "Saving…": what is stored changes
   *  a moment after the list does. */
  async follow(): Promise<void> {
    const s = this.sent;
    if (!s || s.taken || !(await this.app.taken(s.ops).catch(() => false)) || this.sent !== s || s.taken) return;
    s.taken = true;
    this.newest = this.app.view() ?? this.newest;
    this.render(); // the stored answer can put cards back before the next projection
  }

  /** A banner or a row in Notifications led here, the `at`th time (0: nothing did). Once for each. */
  linked(at: number): void { this.link = at; this.arrive(); }
  private arrive(): void {
    if (!this.link || this.link === this.arrived || !ui.appears(this.screen.section, true)) return;
    this.arrived = this.link;
    this.set({ focus: { card: null, top: true } });
  }
  focused(): void { this.set({ focus: null }); }

  /** What was said has been there long enough. Why something was not done stays until the next press, or until the page is
   *  left: it stands nowhere else. */
  quiet(): void {
    if (this.screen.said === null || this.screen.said === ui.SAVING) return;
    this.sent = null;
    this.set({ said: null });
  }

  /** The page is left. */
  leave(): void {
    this.sent = null;
    this.left = null;
    this.going.clear();
    this.set({ ...START, section: this.screen.section });
  }

  press(label: string, card: HeldCard | null, cards: HeldCard[] = card ? [card] : []): void {
    // a second click on a card that just went is no question
    const here = (c: HeldCard) => ui.cardsOf(this.screen.section).some((x) => x.id === c.id && !(label === ui.MORE ? x.deleting : off(x)));
    if (card && !here(card)) {
      // but a sheet open over it is not left without an answer: it is being deleted elsewhere, or needs a repair
      if (this.screen.ask) this.set({ focus: this.back(this.screen.ask), ask: null, error: ui.CHANGED, acted: true });
      return;
    }
    const open = cards.filter(here);
    const ask = (a: HeldAsk) => this.set({ ask: a, error: null });
    const { account } = this.app;
    if (label === ui.DISCARD_ALL) { if (open.length) ask({ kind: 'discardAll', cards: open }); }
    else if (!card) this.write(label, open.filter((c) => !c.placing), (l, next) => ui.applyOps(account, l, next));
    else if (label === ui.MORE) ask({ kind: 'more', card });
    else if (label === ui.UP_TO) ask({ kind: 'upTo', card });
    else if (label === ui.ERASE) { if (!card.eraseOff) ask({ kind: 'erase', card }); }
    else if (label === ui.RESTORE) this.write(label, [card], ([c], next) => ui.restoreOps(account, c, next));
    else if (label === ui.PLACE) { if (card.placing) ask({ kind: 'place', card, picks: start(card.placing) }); }
    else if (label !== ui.SET_ASIDE) this.write(label, open.filter((c) => !c.placing), (l, next) => ui.applyOps(account, l, next));
    else if (card.aside) ask({ kind: 'aside', card, question: card.aside, release: false });
    else this.write(label, [card], (l, next) => ui.asideOps(account, l, next));
  }

  choose(ask: HeldAsk): void { this.set({ ask }); }

  /** The question goes, and the focus back to what it was asked about. */
  close(): void { this.set({ focus: this.back(this.screen.ask), ask: null }); }
  private back(ask: HeldAsk | null): HeldFocus {
    const id = ask && 'card' in ask ? ask.card.id : null;
    return { card: ui.cardsOf(this.screen.section).some((c) => c.id === id) ? id : null, top: false };
  }

  confirm(): void {
    const { ask } = this.screen;
    if (!ask || (ask.kind === 'place' && problem(ask.card.placing!, ask.picks))) return;
    const back = this.back(ask);
    const { account } = this.app;
    this.set({ ask: null });
    if (ask.kind === 'aside') this.write(ui.SET_ASIDE, [ask.card], (l, next) => ui.asideOps(account, l, next, ask.release), back);
    else if (ask.kind === 'discardAll') this.write(ui.DISCARD_ALL, ask.cards, (l, next) => ui.asideOps(account, l, next), back);
    else if (ask.kind === 'upTo') this.write(ui.UP_TO, [ask.card], ([c], next) => ui.upToOps(account, c, next), back);
    else if (ask.kind === 'place') this.write(ui.PLACE, [ask.card], ([c], next) => placeOps(c.placing!, ask.picks, account, this.app.configured(), next), back, true);
    else if (ask.kind === 'erase') this.erase(ask.card);
  }

  /** Write the ops of `cards` as they were shown: what came since and doesn't change them doesn't matter. */
  private write(press: string, cards: HeldCard[], ops: (cards: HeldCard[], next: () => string) => HeldWrite[], back?: HeldFocus, unit = false): void {
    if (!cards.length) return;
    this.attempt(back ?? { card: cards.length === 1 ? cards[0].id : null, top: false }, () => {
      const view = this.app.view();
      const now = new Map(view ? ui.cardsOf(this.list(view, true)).map((c) => [c.id, c]) : []);
      if (!cards.every((c) => { const n = now.get(c.id); return n && !n.disabled && !n.deleting && ui.changeOf(n) === ui.changeOf(c); })) throw new Stop(ui.CHANGED);
      const written = ops(cards, () => this.app.newId());
      if (unit && written.length > ui.MAX_UNIT) throw new Stop(ui.TOO_LARGE);
      if (unit) this.app.unit(written);
      else this.app.batch(written);
      const about = cards.map((c) => c.id);
      this.sent = { press, ops: written.map((o) => o.id), changes: about, taken: false };
      this.left = { before: ui.cardsOf(this.screen.section).map((c) => c.id), about };
    });
  }

  /** Asked again at the press: it may have been applied on another device since (M7). */
  private erase(card: HeldCard): void {
    this.attempt({ card: card.id, top: false }, () => {
      const view = this.app.view();
      const now = view && ui.cardsOf(this.list(view, true)).find(c => c.id === card.id);
      const reach = this.app.reach();
      const able = now && !off(now) && !now.eraseOff && reach.live && reach.leader && !view?.checking &&
        ui.changeOf(now) === ui.changeOf(card) && card.erase.length > 0 && card.erase.every((i) => this.app.canErase(i));
      if (!able) throw new Stop(ui.notErased(view, card.id, this.app.reach()) ?? ui.CHANGED);
      this.app.unit(ui.eraseOps(this.app.account, card, () => this.app.newId()));
      this.set({ said: ui.DELETING, focus: { card: card.id, top: false } });
    });
  }

  private attempt(back: HeldFocus, act: () => void): void {
    this.sent = null;
    this.set({ error: null, said: null, acted: true });
    try {
      act();
    } catch (e) {
      this.set({ error: e instanceof Stop ? e.message : `Nothing was changed. ${e instanceof Error ? e.message : String(e)}`.trim(), focus: back });
    }
    // seen here at once, whatever is handed in next
    this.newest = this.app.view() ?? this.newest;
    this.render();
  }
}
