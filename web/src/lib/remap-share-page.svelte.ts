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
/** A write without an answer: the revision it was sent over, and what it was about. */
interface Unresolved { expect: string; item: ShareItem; names: ShareNames }

const SWITCHED_OFF = 'not_on_this_server_yet';
const NO_ANSWER: ShareNotice = { kind: 'no_answer', message: SHARE_COPY.errors.no_answer };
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
  /** Counts every write that starts or ends: a list read across one is older than what we know. */
  private writes = 0;
  private reading = false;
  private again = false;
  private opened = false;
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
  notice(id: string): ShareNotice | null { return this.notices.get(id) ?? (this.isUnresolved(id) ? NO_ANSWER : null); }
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

  /** Asks when the page opens, and again once the server has a remap made, reversed or applied again
   *  here (that counts as opening it anew): until then its answer would be from before the change. */
  observe(remaps: readonly RecordedRemap[], live: boolean): void {
    let due = !this.opened;
    for (const r of remaps) {
      if (r.pending) this.changing.add(r.id);
      else if (this.changing.has(r.id) || (this.opened && this.asked.get(r.id) !== r.reversed)) {
        if (live) due = true;
        else this.changing.add(r.id);
      }
    }
    if (!due) return;
    this.opened = true;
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
      const at = this.writes;
      const res = await fetchRemapSharing(this.deps);
      if (at !== this.writes) this.again = true;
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
    const at = this.writes;
    const res = await fetchRemapSharing(this.deps);
    this.end(id, 'check');
    if (at !== this.writes) return; // a Stop since then knows better
    if (!res.ok) {
      if (res.code === SWITCHED_OFF) this.mode = 'off';
      this.notices = put(this.notices, id, { kind: res.kind, message: res.message });
      return;
    }
    this.accept(res.data);
    this.notices = put(this.notices, id, this.items.has(id) ? null : NO_ANSWER);
  }

  /** The sheet of `id` closes: what it said goes, what nobody answered stays. */
  closed(id: string): void { this.notices = put(this.notices, id, null); }

  private begin(id: string, what: Busy): void { this.working = put(this.working, id, what); }
  private end(id: string, what: Busy): void { if (this.busy(id) === what) this.working = put(this.working, id, null); }

  private accept(list: ShareListResponse): void {
    this.mode = list.mode;
    this.items = new Map(list.items.map((item) => [item.remap_id, item]));
    for (const item of list.items) this.settle(item);
  }

  /** What `item` says ends an unresolved write only when its revision is another one. */
  private settle(item: ShareItem): void {
    const open = this.unresolved.get(item.remap_id);
    if (open && open.expect !== item.expect) this.unresolved = put(this.unresolved, item.remap_id, null);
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
    this.writes++;
    const res = await send(was);
    this.writes++;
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
    if (what === 'stop' && res.status === 404) this.unresolved = put(this.unresolved, id, null);
    if (res.kind === 'no_answer') {
      this.unresolved = put(this.unresolved, id, { expect: now, item: this.item(id) ?? was, names });
    } else this.notices = put(this.notices, id, { kind: res.kind, message: res.message });
    return res;
  }
}
