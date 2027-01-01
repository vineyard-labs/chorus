// What the Remap page knows about sharing while it is open (I3x A13, M6): one holder for the list, the
// sheet and "Other shared remaps", so closing a sheet forgets nothing. One per page and account.
//
// A write nobody answered stays `unresolved` until a Stop is answered or the server's revision is another
// one: a delayed PUT carries the old revision, so an unchanged "off" says nothing about it
// (crates/chorus-server/src/remap/share.rs).
import type { Audience } from './profile-audience';
import type { RecordedRemap } from './remap-input';
import {
  deleteRemapSharing, fetchRemapSharing, putRemapSharing, SHARE_COPY, type ShareApiDeps, type ShareApiResult, type ShareItem,
  type ShareListResponse,
} from './remap-share';

export interface ShareNotice { kind: 'offline' | 'no_answer' | 'conflict' | 'error'; message: string }
export interface ShareNames { from: string; to: string }
type Busy = 'save' | 'stop' | 'check';
/** A write without an answer: the revision it was sent over, what it was about, and whether Check again has
 *  since found nothing that settles it. */
interface Unresolved { expect: string; item: ShareItem; names: ShareNames; checked?: boolean }

const SWITCHED_OFF = 'not_on_this_server_yet';
const NO_ANSWER: ShareNotice = { kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
const STILL_UNSURE: ShareNotice = { kind: 'no_answer', message: SHARE_COPY.errors.still_unsure };
const NOT_FOUND = 'not_found';
const NOBODY = 'Someone';

function put<V>(map: ReadonlyMap<string, V>, id: string, value: V | null): ReadonlyMap<string, V> {
  const next = new Map(map);
  if (value === null) next.delete(id);
  else next.set(id, value);
  return next;
}

export class RemapSharePage {
  /** `off`: the server says sharing is switched off; null: it could not be asked. Neither offers sharing. */
  mode = $state<'on' | 'off' | null>(null);
  private items = $state.raw<ReadonlyMap<string, ShareItem>>(new Map());
  private unresolved = $state.raw<ReadonlyMap<string, Unresolved>>(new Map());
  private notices = $state.raw<ReadonlyMap<string, ShareNotice>>(new Map());
  private working = $state.raw<ReadonlyMap<string, Busy>>(new Map());
  /** Counts every list taken in and every write that starts or ends. A list asked for before one of them may
   *  be older than what we know, in whatever order the answers come: it is asked for again. */
  private news = 0;
  private reading = false;
  private again = false;
  private opened = false;
  private live = false;
  /** Each remap as it was when the server was last asked, and those with a change not yet taken. */
  private asked = new Map<string, boolean>();
  private changing = new Set<string>();

  constructor(private readonly deps?: ShareApiDeps, initial: ShareListResponse | null = null) {
    if (!initial) return;
    this.opened = true;
    this.accept(initial);
  }

  item(id: string): ShareItem | undefined { return this.items.get(id) ?? this.unresolved.get(id)?.item; }
  isUnresolved(id: string): boolean { return this.unresolved.has(id); }
  busy(id: string): Busy | null { return this.working.get(id) ?? null; }
  notice(id: string): ShareNotice | null {
    const open = this.unresolved.get(id);
    return this.notices.get(id) ?? (open ? (open.checked ? STILL_UNSURE : NO_ANSWER) : null);
  }
  canStop(id: string): boolean { return this.item(id)?.state === 'on' || this.isUnresolved(id); }
  canSave(id: string): boolean { return this.mode !== 'off' && !!this.item(id)?.can_share; }

  /** Shares to list apart: their remap is not in `here`, this device's own list. */
  others(here: ReadonlySet<string>): { item: ShareItem; names: ShareNames }[] {
    const ids = new Set([...this.items.keys(), ...this.unresolved.keys()]);
    return [...ids].filter((id) => !here.has(id)).map((id) => this.item(id)!)
      .filter((item) => (this.mode === 'on' && item.state === 'on') || this.isUnresolved(item.remap_id))
      .map((item) => {
        const known = this.unresolved.get(item.remap_id)?.names;
        return { item, names: { from: item.from_name ?? known?.from ?? NOBODY, to: item.to_name ?? known?.to ?? NOBODY } };
      });
  }

  /** A change of a remap is still on its way, so news of the connection matters. */
  get waiting(): boolean { return this.changing.size > 0; }

  /** Asks when the page opens, when the connection comes up and the server could not be asked before, and
   *  again once the server has a remap made, reversed or applied again here (that counts as opening it
   *  anew): until then its answer would be from before the change. */
  observe(remaps: readonly RecordedRemap[], live: boolean): void {
    let due = !this.opened || (live && !this.live && this.mode === null);
    this.live = live;
    for (const r of remaps) {
      if (r.pending) this.changing.add(r.id);
      else if (this.changing.has(r.id) || (this.opened && this.asked.get(r.id) !== r.reversed)) {
        if (live) due = true;
        else this.changing.add(r.id);
      }
    }
    // one that is gone from here may be gone from the server too, and its names with it
    const here = new Set(remaps.map((r) => r.id));
    const gone = [...new Set([...this.asked.keys(), ...this.changing])].filter((id) => !here.has(id));
    if (gone.length && live) due = true;
    else for (const id of gone) this.changing.add(id);
    if (!due) return;
    this.opened = true;
    for (const id of gone) { this.asked.delete(id); this.changing.delete(id); }
    for (const r of remaps) {
      if (r.pending) continue;
      this.asked.set(r.id, r.reversed);
      this.changing.delete(r.id);
    }
    void this.refresh();
  }

  async refresh(): Promise<void> {
    if (this.reading) { this.again = true; return; }
    this.reading = true;
    do {
      this.again = false;
      const at = this.news;
      const res = await fetchRemapSharing(this.deps);
      if (at !== this.news) this.again = true;
      else if (res.ok) this.accept(res.data);
      else this.mode = res.code === SWITCHED_OFF ? 'off' : null;
    } while (this.again);
    this.reading = false;
  }

  save(id: string, audience: Audience, names: ShareNames): Promise<ShareApiResult<ShareItem> | null> {
    return this.write(id, 'save', names, (was) => putRemapSharing(id, was.expect, audience, this.deps));
  }

  stop(id: string, names: ShareNames): Promise<ShareApiResult<ShareItem> | null> {
    return this.write(id, 'stop', names, () => deleteRemapSharing(id, names.to, this.deps));
  }

  async check(id: string): Promise<void> {
    if (this.busy(id)) return;
    this.begin(id, 'check');
    let at: number;
    let res: ShareApiResult<ShareListResponse>;
    do {
      at = this.news;
      res = await fetchRemapSharing(this.deps);
      if (this.busy(id) !== 'check') return; // a Stop since then knows better
    } while (at !== this.news);
    this.end(id, 'check');
    if (!res.ok) {
      if (res.code === SWITCHED_OFF) this.mode = 'off';
      this.notices = put(this.notices, id, { kind: res.kind, message: res.message });
      return;
    }
    this.accept(res.data);
    const open = this.unresolved.get(id);
    if (open) this.unresolved = put(this.unresolved, id, { ...open, checked: true });
    this.notices = put(this.notices, id, open || this.items.has(id) ? null : NO_ANSWER);
  }

  /** The sheet of `id` closes: what it said goes, what nobody answered stays. */
  closed(id: string): void { this.notices = put(this.notices, id, null); }

  private begin(id: string, what: Busy): void { this.working = put(this.working, id, what); }
  private end(id: string, what: Busy): void { if (this.busy(id) === what) this.working = put(this.working, id, null); }

  private accept(list: ShareListResponse): void {
    this.news++;
    this.mode = list.mode;
    this.items = new Map(list.items.map((item) => [item.remap_id, item]));
    for (const item of list.items) this.settle(item);
    // what the server does not list it has not got: Stop stays for an open write, but nothing it was about
    this.notices = new Map([...this.notices].filter(([id]) => this.items.has(id)));
    this.unresolved = new Map([...this.unresolved].map(([id, open]) => [id, this.items.has(id) ? open : {
      expect: open.expect, checked: open.checked, names: { from: NOBODY, to: NOBODY },
      item: { ...open.item, state: 'off', audience: null, from_name: null, to_name: null, readers: 'none', can_share: false, reason: null },
    }]));
  }

  /** What `item` says ends an unresolved write only when its revision is another one. While it is on, the
   *  names are the server's: none for a member who is gone. */
  private settle(item: ShareItem): void {
    const open = this.unresolved.get(item.remap_id);
    if (!open) return;
    const names = { from: item.from_name ?? NOBODY, to: item.to_name ?? NOBODY };
    if (open.expect !== item.expect) this.unresolved = put(this.unresolved, item.remap_id, null);
    else if (item.state === 'on') this.unresolved = put(this.unresolved, item.remap_id, { ...open, item, names });
  }

  private take(item: ShareItem): void {
    this.items = put(this.items, item.remap_id, item);
    this.settle(item);
  }

  private async write(
    id: string, what: 'save' | 'stop', names: ShareNames, send: (was: ShareItem) => Promise<ShareApiResult<ShareItem>>,
  ): Promise<ShareApiResult<ShareItem> | null> {
    const was = this.item(id);
    // Stop stays possible beside a Save or a check that hangs: it always wins (A3)
    if (!was || this.busy(id) === 'stop' || (what === 'save' && this.busy(id))) return null;
    this.begin(id, what);
    this.notices = put(this.notices, id, null);
    this.news++;
    const res = await send(was);
    this.news++;
    this.end(id, what);
    // a Stop answered meanwhile, or a read that already knows better: only our own success still counts
    const now = this.item(id)?.expect ?? was.expect;
    if (what === 'save' && now !== was.expect && !(res.ok && res.data.expect === now)) return null;
    if (res.ok) {
      if (what === 'stop') this.unresolved = put(this.unresolved, id, null);
      this.take(res.data);
      return res;
    }
    if (res.item) this.take(res.item);
    if (res.code === SWITCHED_OFF) this.mode = 'off';
    // the remap is not there any more: nothing is shared, and a late write finds nothing either
    if (res.code === NOT_FOUND) {
      this.items = put(this.items, id, null);
      this.unresolved = put(this.unresolved, id, null);
    }
    // nor is it open when a list read meanwhile does not have it
    const item = this.item(id);
    if (res.kind === 'no_answer' && item) {
      // a list read meanwhile already shows it stopped
      if (now !== was.expect && item.state === 'off') return res;
      this.unresolved = put(this.unresolved, id, { expect: now, item, names: this.unresolved.get(id)?.names ?? names });
    } else this.notices = put(this.notices, id, { kind: res.kind, message: res.message });
    return res;
  }
}
