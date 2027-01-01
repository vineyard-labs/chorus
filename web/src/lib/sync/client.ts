// The web sync client: owns the core replica, talks to /api/v1/sync, persists write-behind.
// Durable protocol logic is in chorus-core (WebReplica); ephemeral typing stays in TypeScript.
import { WebReplica, frameKind, legacyJournalOwn, newId } from '../core/pkg/chorus_wasm.js';
import type { SwitchRow } from '../front.svelte';
import { claimGeneration, deviceSetting, fenceHolds, FenceLost, importJournalled, isLegacyRow, isSavedRow, loadCommit, loadHead, loadOps, onBehalf, onStorageWait, readChanges, save, saveDevice, saveDeviceSetting, saveSnapshot, type Changes, type DeviceRecord, type Fence, type Head, type RecordChanges, type SavedRow, type SignedOut, type Snapshot, type StorageWait, type StoredRow } from './persist';
import { forgetJournalled, JOURNAL, journalRows, journalWaiting, keys, LEGACY_JOURNAL, storage, type Entry } from './journal';
import { eraseKeptCopy, erasedHere, forgetErased, forgetTab } from './erase';
import { apiBase, renew } from './device';
import { ONE_TAB_TEXT, slowDown, STORAGE_NEWER_TEXT } from '../notices';
import { applyDelta, type Delta } from './delta';
import { readSnapshot } from './snapshot';
import { FrontHistoryCache, type NamedHistory } from '../front-history';
import { flushUploads, stageBlob } from './uploads';
import { keepStorage, loadBlob } from './blobs';
import { fillFiles, keepEverything } from './keep';
import type { Entity, ReadMark } from '../core';
import { TypingState, TypingThrottle, type TypingEntry, type TypingFrame, type TypingInput } from './typing';
import { ReadReceipts, type ReadFrame, type Receipt } from '../read-receipts';
import { apiFetch } from '../http';
import type { CurrentFrontSystem } from '../core/fronts';
import type { RecordedRemap } from '../remap-input';
import { heartbeat, MOVES, signedOutBy, WELCOME_WITHIN_MS, wipeIn, type Status } from './lifecycle';
import { capabilitySnapshot, sameCapabilityGrant, STATED_BEFORE_IT_WAS_SAID, STATED_CAPS, welcomeGrant, type CapabilityGrant, type CapabilitySnapshot } from './caps';

export type { Status } from './lifecycle';

/** An op the server refused (SYNC §7 "Sync issues"). */
/** A browser tab's message window (DATA_MODEL §5: "keep last N days offline", default 90). */
export const WINDOW_DAYS = 90;

export interface SyncIssue {
  /** Core groups the refused answers and replacements, including Body, by change. */
  held?: string;
  id: string;
  kind: string;
  scope: string;
  entity_id: string | null;
  payload: Record<string, unknown>;
  at: number;
  code: string;
  message: string;
}

/** A switch as it counts (after its corrections), as core gives it: the fields of `front.change`. */
export type HeldChange = Record<string, unknown> & { action: 'switch' | 'add' | 'remove' | 'update' };

/** One reason an op is held (IDENTITY §8.1). On an open `lineage` one, what placing it needs. */
export interface HeldItem {
  item_id: string;
  op_id: string;
  kind: string;
  front_id: string | null;
  reason: 'late' | 'locked' | 'unsettled' | 'lineage' | 'restored';
  detail: string[];
  decided_by: string;
  at_ingest: boolean;
  resolution: 'apply' | 'discard' | 'hold' | 'replaced' | 'erase' | null;
  resolution_op: string | null;
  by: string[];
  at?: number;
  change?: HeldChange;
  heirs?: Record<string, { ids: string[]; ended: boolean }>;
  /** On a `late` one, by the remap or switch it clashed with: whom the two clash over now (nobody: that is over). */
  over?: Record<string, string[]>;
}

/** An op that waits or is in Trash, or one it clashed with. */
export interface HeldOp {
  id: string;
  kind: string;
  entity_id: string | null;
  device_id: string | null;
  at: number;
  payload: Record<string, unknown>;
  change?: HeldChange;
  retracted?: boolean;
  unpacked?: { part: string; outcomes: Record<string, unknown>[] }[];
  /** "Delete forever" was asked for: `refused` is null until the server has answered. */
  erase?: { refused: { code: string; message: string } | null };
}

/** Core's `heldView`: all the held-changes screens show. `checking`: some may not be listed yet, so only without it
 * does an empty list mean that nothing waits. `settling` is for `SyncClient.heldView`; screens don't read it. */
export interface HeldView {
  on: boolean;
  checking: boolean;
  settling: boolean;
  quarantined: boolean;
  paused: boolean;
  waiting_remaps: number;
  items: HeldItem[];
  /** Only of ops with an item: one a held change clashed with has none. */
  outcomes: Record<string, { state: 'waiting' | 'trash' | 'applied' | 'replaced' | 'erased'; by?: string[] } | undefined>;
  ops: Record<string, HeldOp>;
}

/** One version of a message's or post's text (SPEC §5.3 edit history). */
export interface Revision {
  rev: number;
  original: boolean;
  fields: { text?: string; entities?: Entity[]; cw?: string | null; title?: string | null };
  at: number;
}

export interface Projection {
  rows: Record<string, Record<string, { exists: boolean; fields: Record<string, unknown>; edits?: number }>>;
  sets: Record<string, Record<string, boolean>>;
  fronts: Record<string, { current: FrontEntry[]; switches: SwitchRow[]; intervals: Interval[] }>;
  front_systems?: Record<string, CurrentFrontSystem>;
  reviews?: Record<string, { id: string; switch_a: string; switch_b: string }[]>;
  opaque: number;
}
/** The chats this account can't view any more (D-453), as core tells of them, and what this device took off its list. */
export interface LostChats {
  /** every lost chat and thread: since when (server ms) */
  since: Record<string, number>;
  /** when the newest message held of one was written */
  last: Record<string, number>;
  /** the rows of those this device can name, and their spaces, as a projection has them */
  rows: Pick<Projection['rows'], 'channel' | 'space'>;
  /** chat → the `since` it was taken off the list with (D-568): a later loss shows it again */
  removed: Record<string, number>;
}
const LOST_REMOVED = 'lost_chats_removed';
const NONE_LOST: LostChats = { since: {}, last: {}, rows: { channel: {}, space: {} }, removed: {} };

export interface FrontEntry {
  subject_type: 'member' | 'group' | 'state';
  subject_id: string;
  level: 'front' | 'cocon' | 'present';
  is_primary: boolean;
}
export interface Interval {
  subject_type: string;
  subject_id: string;
  level: string;
  is_primary: boolean;
  start_at: number;
  end_at: number | null;
}

/** Between the tabs of one browser (SYNC §6.1): `local`, the record rows a tab wrote itself and saved
 * (its own unsent writes, `local_ids`, in the copy `store`), for the syncing tab to send;
 * `changed` that the syncing tab committed a change of the shared state (the new commit count: the
 * other tabs build again from what is saved, D-481); its `status`, asked for with `hello`. A
 * signed-out browser's copy was `erased`, or the browser was `relinked` (D-152, D-153): every tab
 * starts again. */
type BusMessage =
  | { t: 'typing-send'; frame: TypingInput }
  | { t: 'typing-receive'; frame: TypingFrame; offset: number }
  | { t: 'read-receive'; frame: ReadFrame }
  | { t: 'hello' }
  | { t: 'flush' }
  | { t: 'status'; status: Status }
  | { t: 'local'; v: 2; store: string; rows: SavedRow[] }
  | { t: 'changed'; commit: number }
  | { t: 'ask'; req: string; act: 'dismiss' | 'cancel-held'; id: string }
  | { t: 'answer'; req: string; ok: boolean; refused?: boolean }
  | { t: 'caps'; gen: number; server: string; account: string; caps: string[]; readOnly: string | null; stated?: string[] }
  | { t: 'lost-removed' }
  | { t: 'erased' }
  | { t: 'relinked' };

/** How long a tab that doesn't sync waits for the syncing tab to answer an `ask` (D-468). */
const ASK_WITHIN_MS = 5_000;

/** A browser without Web Locks (a plain-http address): every tab syncs, as before; its writes are
 * fenced by the copy of the database it opened (`store`, set once the head is read). */
const noLocks = (store: string): Fence => ({ open: 'no-web-locks', store });
const isNoLocks = (f: Fence | null): boolean => !!f && 'open' in f && f.open === 'no-web-locks';
/** What a tab that doesn't sync writes: the ops it made, never over a stored copy, and only into the
 * copy of the database it opened (a wipe renews it, D-481). */
const ownOps = (store: string): Fence => ({ open: 'own-ops', store });

/** How a save ended (`changed`): committed, refused by the fence, or failed (storage). */
type Saved = 'saved' | 'fence' | 'failed';

/** The syncing tab could not do what it was asked durably: its fence failed (another tab syncs). */
class Refused extends Error {
  constructor() { super(ONE_TAB_TEXT); }
}

/** A failed save and the packet after it, as one save, in the order they happened: a later copy of
 * a row wins over an earlier one or an earlier removal, a later removal over an earlier copy, and the
 * latest metadata. */
function mergeChanges(a: Changes | null, b: RecordChanges, lost: Changes['lost']): Changes {
  const ops = new Map<string, StoredRow>((a?.ops ?? []).map((o) => [o.id, o]));
  const removed = new Set(a?.removed ?? []);
  for (const o of b.ops) {
    ops.set(o.id, o);
    removed.delete(o.id);
  }
  for (const id of b.removed) {
    ops.delete(id);
    removed.add(id);
  }
  return { ops: [...ops.values()], removed: [...removed], meta_json: b.meta_json ?? a?.meta_json, lost: lost ?? a?.lost, hlc_last: b.hlc_last };
}

/** Saved rows for the core. An older row (no `record_format`) that claims a receipt is damaged (an
 * older Chorus never saved one): it stays on the disk as it is, is reported, and is not handed to the
 * core as evidence (relay design §3). Every other row goes to the core as stored, a wrapper this code
 * doesn't know included: the core refuses the whole open on it, so nothing syncs without that row,
 * and the row stays on the disk (r16 medium; before, it was skipped with the message above). */
function readable(rows: StoredRow[]): StoredRow[] {
  const damaged = (r: StoredRow) => !isSavedRow(r) && !isLegacyRow(r) && !!r && typeof r === 'object' && !Array.isArray(r) && !('record_format' in r);
  const kept = rows.filter((r) => !damaged(r));
  if (kept.length < rows.length) {
    const ids = rows.filter(damaged).map((r) => (r as { id?: unknown }).id);
    console.warn('saved rows in an older form that claim a receipt are kept but not read', ids);
  }
  return kept;
}

type Listener = () => void;
type ProjectionListener = (projection: Projection, delta: Delta) => void;

function nodeOf(shortId: string): number {
  return parseInt(shortId, 16) >>> 0;
}

function randomBytes(): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(10));
}

/** Let the page paint and handle input between slices of opening work. */
function yieldToUi(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

// opening in slices small enough to keep the page responsive (≈ tens of ms each)
const OPS_PER_READ = 5000;
const OPS_PER_INDEX = 2000;
/** a snapshot is rewritten this long after the last change (and whenever the page is hidden) */
const SNAPSHOT_AFTER_MS = 10_000;

export class SyncClient {
  device: DeviceRecord | null = null;
  status: Status = 'offline';
  private replica: WebReplica | null = null;
  private ws: WebSocket | null = null;
  private typingState = new TypingState();
  private typingThrottle = new TypingThrottle();
  private typingTimer: ReturnType<typeof setTimeout> | null = null;
  private typingOffset = 0;
  private readReceipts = new ReadReceipts();
  /** Changes whenever what is held of other accounts' reads does (a cheap thing to watch). */
  receiptsVersion = 0;
  // The connection (lifecycle.ts): `move` is the only place that changes `status` in the syncing
  // tab, and the only one that opens or drops `ws` and sets or clears the two timers below.
  private backoff = 1000;
  /** offline: when to connect again */
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  /** connecting: the welcome deadline; live: the heartbeat */
  private beatTimer: ReturnType<typeof setTimeout> | null = null;
  /** live: when anything last arrived, and when this tab last pinged */
  private heard = 0;
  private pinged: number | null = null;
  /** renewing: the one renewal in flight */
  private renewal: Promise<void> | null = null;
  /** a session renewed since the last welcome: renewing again goes through the backoff */
  private renewed = false;
  private listeners = new Set<Listener>();
  private projectionListeners = new Set<ProjectionListener>();
  private cached: Projection | null = null;
  /** The current server's welcome acknowledgement (D-536), bound to the account it answered for. */
  private capGrant: CapabilityGrant | null = null;
  /** Last bus lock/fence generation whose capability message this tab accepted (D-481, D-536). */
  private capsGen = 0;
  private frontHistories = new FrontHistoryCache();
  private saving: Promise<void> = Promise.resolve();
  /** ops are still being read and indexed (opening from a snapshot); no sync until done */
  private opening = false;
  private openingSnapshot: Snapshot | null = null;
  /** chats taken off this device's list (D-568) */
  private lostRemoved: Record<string, number> = {};
  /** What `lostChats` said last, and of what; gone once the core may say something else. */
  private lostRead?: { text: string; removed: Record<string, number>; view: LostChats };
  private lostOf: unknown = null;
  /** Resolves to the durable commit of the latest projection change, or null if it could not be saved. */
  private snapshotSource: Promise<number | null> = Promise.resolve(null);
  private snapshotTimer: ReturnType<typeof setTimeout> | null = null;
  /** Wakes the replica when the soonest held op may go out (slow mode, D-076). */
  private heldTimer: ReturnType<typeof setTimeout> | null = null;
  /** Held ops by the message (entity) they send: when each goes out (ms). */
  heldUntil: Record<string, { op: string; until: number }> = {};
  private snapshotDirty = false;
  /** told about each `caught` frame while "Sync everything now" runs */
  private caughtWatch: ((scope: string) => void) | null = null;
  private keptFiles = false;
  /** "Keep everything on this device" (keep.ts): off, a browser tab keeps a window (SYNC §6.5). */
  private keepAll = true;
  /** One tab per browser syncs (SYNC §6.1): the one holding the `chorus-sync` Web Lock. The
   * others send it the ops they make and take in what it saves, over `bus`. */
  private leader = false;
  /** This tab holds the lock but isn't the syncing tab yet (opening, or reading what the last one
   * saved): ops other tabs send meanwhile wait here, and go out once it is (D-467). */
  private waitingOps: SavedRow[] | null = null;
  /** Lets go of the lock while this tab holds it. */
  private release: (() => void) | null = null;
  /** The lock generation this tab raised when the lock was granted to it (SYNC §6.5 fencing): every
   * write of the shared state and every send of the syncing tab is checked against it. null: no
   * grant (another tab syncs). */
  private fence: Fence | null = null;
  /** The copy of the database this tab opened (`Head.store`, renewed by a wipe): its own-ops writes
   * carry it, so none queued before a wipe lands after it. Read once, at start. */
  private store = '';
  /** A request for the lock is queued (`follow`): one at a time. */
  private queued = false;
  /** The socket a `connecting` move opens, once its fence check passed: a later move supersedes. */
  private opens = 0;
  /** The rebuilds from what is saved while this tab doesn't sync (`rebuild`), which a takeover
   * waits for. */
  private rebuilt: Promise<void> = Promise.resolve();
  /** A rebuild is running: what is heard meanwhile makes it go round once more (`stale`). */
  private rebuilding = false;
  /** What this replica was built from is older than what is saved: build again. */
  private stale = false;
  /** The newest commit count the syncing tab told of (`changed`), and the one this tab's replica
   * was built from (D-481: a tab that doesn't sync shows only what the one builder makes of the
   * disk; nothing is applied to it from a delta). */
  private heardCommit = 0;
  private builtCommit = 0;
  /** Said once on the connection strip, then gone: an action this tab could not do here. */
  notice: string | null = null;
  private noticeTimer: ReturnType<typeof setTimeout> | null = null;
  /** Asks this tab sent the syncing tab, by request id (D-468: one writer of the shared metadata). */
  private asks = new Map<string, (a: { ok: boolean; refused?: boolean }) => void>();
  private bus: BroadcastChannel | null = null;
  /** Changes a save couldn't write (the browser's storage is full): tried again with the next
   * save, so nothing made here is lost while the tab is open (R29). */
  private unsaved: Changes | null = null;
  /** Frames whose save failed (the disk is full): they go once a save after them commits, on the
   * socket they were made for; never before (SYNC §6.5: no frame without a committed save). */
  private unsentFrames: { ws: WebSocket | null; frames: string[] } | null = null;
  /** Socket writes, one after another (`sendFenced`): each re-checks the fence right before it. */
  private wire: Promise<void> = Promise.resolve();
  /** Rows this device wrote here itself (the core's `local_ids`: creates, imports, a cancel's delete,
   * another tab's handed-over writes) that aren't in IndexedDB yet: journalled to localStorage if the
   * page goes away before they are (a reload right after an offline send lost the message, CI1), and
   * handed to the next replica this tab builds. Never another device's or the server's copy. */
  private notSaved = new Map<string, SavedRow>();
  /** The journal entry of each row in `notSaved`, by id. A row is journalled when it is made, not
   * only when the page goes (r18): a page whose localStorage can't take it is known while the person
   * is still here (`atRisk`), not found out in `pagehide`, where nothing more can be done. The entry
   * goes once IndexedDB holds the row. */
  private journalKeys = new Map<string, Entry>();
  /** Rows of `notSaved` whose latest copy the journal couldn't take (localStorage full or missing):
   * until their save commits, neither store holds them. */
  private unjournalled = new Set<string>();
  /** The server sent a frame the core refused (`onFrameRecords`): until a page is accepted again, a
   * welcome doesn't reset the backoff. */
  private streamRefused = false;
  /** Saving on this device is failing: the app says so. */
  storageFull = false;
  /** A change made here is held by neither IndexedDB nor the page-close journal yet (localStorage
   * couldn't take it, and its save hasn't committed): the app says so, and closing the page asks
   * first (r18). */
  get atRisk(): boolean {
    return this.unjournalled.size > 0;
  }
  /** This tab's storage waits for tabs of an older Chorus to close (`blocked`), or a newer Chorus
   * upgraded it (`newer`: this tab stopped syncing and must reload). The app says so. */
  storageWait: StorageWait = null;
  /** start() opened the replica (a signed-out start doesn't): enrolling again reloads the page */
  private started = false;
  /** this browser's signed-out copy is gone: nothing more is journalled from this tab */
  private erased = false;
  private wipeTimer: ReturnType<typeof setTimeout> | null = null;
  /** The page before erased a signed-out copy (onboarding says it was signed out). */
  wasErased = false;

  /** Signed out from another device (D-152, D-153): when, and when what is kept here is erased. */
  get signedOut(): SignedOut | null {
    return this.device?.signed_out ?? null;
  }

  /** Snapshot to copy into component state on `subscribe` (D-536, SYNC §6.2): exact server
   * acknowledgement, writable state, active server/account and the client's stated caps. */
  get capabilityState(): CapabilitySnapshot {
    return capabilitySnapshot(this.capGrant, apiBase(), this.device?.account_id, this.signedOut !== null || this.status === 'signed-out', STATED_CAPS);
  }

  /** Exact server-acknowledged names for the active server/account (support-only; `needsForOps`). */
  get enabledCaps(): readonly string[] {
    return this.capabilityState.caps;
  }

  /** Exact server support acknowledgement (D-536), for `needsForOps`; independent of `read_only`
   * and signed-out state. Never itself a writer enablement. */
  acknowledges(cap: string): boolean {
    return this.capabilityState.acknowledges(cap);
  }

  /** Editor-facing writer gate (D-536): acknowledged name, writable current welcome, stated by this
   * build, active server/account and not signed out. */
  mayWriteCapability(cap: string): boolean {
    return this.capabilityState.mayWrite(cap);
  }

  /** Fetches the code that reads the journals back (recovery.ts, kept out of the opening script). */
  private loadRecovery: () => Promise<typeof import('./recovery')> = () => import('./recovery');

  /**
   * Open this browser's copy. `restoring` is asked when the journals hold something and reading it
   * back failed (its file could not be fetched, or IndexedDB refused it): nothing opens until it is
   * read back (r19). Rows only a journal holds aren't in IndexedDB yet; a replica opened without
   * them would show them missing and take edits and sync that can't be reconciled with them. The
   * start waits for `restoring` (the app's Retry) and tries again; without it, the start fails.
   */
  async start(restoring?: (attempt: number) => Promise<void>): Promise<void> {
    // open-time marks (CLIENTS.md §4.3: a 100k-op device opens in ≤ 2 s); web/perf measures them
    performance.mark('chorus:start');
    this.clearCaps(); // a fresh start has no welcome for this session yet
    onStorageWait((w) => this.waitStorage(w));
    // listening first: a commit the syncing tab tells of from here on is heard, never dropped, and
    // applied once this tab has opened (SYNC §6.5)
    this.listen();
    // the lock and a new generation first, then the disk (D-467, SYNC §6.5 fencing): a tab holding
    // the current generation reads what no other tab can change
    const first = await this.lockFirst();
    const head = await loadHead();
    performance.mark('chorus:loaded');
    this.store = head.store;
    if (isNoLocks(this.fence)) this.fence = noLocks(this.store);
    this.device = head.device;
    this.wasErased = erasedHere();
    if (!this.device) {
      this.letLockGo(); // enrolling starts again, and asks again
      this.status = 'no-device';
      this.emit();
      return;
    }
    // signed out (D-153): onboarding, and nothing of the kept copy is opened; it waits on disk
    // until `wipe_at` or the next enrolment
    if (this.device.signed_out) {
      this.letLockGo();
      this.status = 'signed-out';
      this.watchWipe();
      this.emit();
      return;
    }
    this.started = true;
    if (first && !isNoLocks(first) && this.fence === first) this.waitingOps = [];
    // the replica and outbox are the only copy of offline work: ask not to be evicted
    void keepStorage();
    // what the journals hold, back into IndexedDB before anything is read (recovery.ts, fetched only
    // when there is a journal to read); nothing opens until that is done (r19)
    if (journalWaiting()) await this.readBack(this.device, restoring);
    const device = this.device.device_id;
    // what isn't journalled yet (localStorage was full when it was made): one more try
    addEventListener('pagehide', () => {
      const risk = this.atRisk;
      this.journalAhead([...this.notSaved.values()], device);
      if (risk !== this.atRisk) this.emit(); // the note goes (a page back from the bfcache shows it)
    });
    addEventListener('beforeunload', (e: BeforeUnloadEvent) => {
      if (!this.atRisk) return;
      e.preventDefault();
      e.returnValue = ''; // older browsers ask only with this set
    });
    // Older saved devices predate the admin capability in the enrolment response.
    if (this.device.is_admin === undefined && navigator.onLine) {
      try { this.device = await renew(this.device); } catch { /* reconnect will retry auth later */ }
    }
    await this.readLostRemoved();
    // Open from the last projection shown, at once; read and index the ops behind it in slices
    // (CLIENTS.md §4.3). Without a snapshot (first start) the app waits for the ops, as before.
    // The head the replica is built from is read again now, in one transaction, and the snapshot is
    // checked against the metadata and commit of that read right before it is shown (no await between):
    // a commit after the first read cannot slip past the check (Kimi r11 finding 3).
    const p = await loadHead();
    this.opening = true;
    this.cached = !isNoLocks(first) && this.heardCommit <= p.commit ? readSnapshot(p.snapshot, p) : null;
    this.openingSnapshot = this.cached ? p.snapshot : null;
    if (this.cached) {
      performance.mark('chorus:projected');
    }
    addEventListener('online', () => this.reconnectNow());
    // coming back to the tab: don't wait out a long backoff (e.g. after a server restart); leaving
    // it: keep the snapshot current, since the page may not come back
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) this.reconnectNow();
      else if (this.snapshotDirty) this.writeSnapshot();
    });
    const opened = this.openOps(p, isNoLocks(first) ? this.fence : first).catch((e) => console.error('opening the replica failed', e));
    if (!this.openingSnapshot) await opened;
    this.emit();
  }

  /** Read the journals back into IndexedDB, trying again each time `restoring` resolves, until it
   * succeeds. A failure removes nothing: what was not committed stays in localStorage. */
  private async readBack(dev: DeviceRecord, restoring?: (attempt: number) => Promise<void>): Promise<void> {
    const host = { JOURNAL, LEGACY_JOURNAL, storage, keys, forgetJournalled, isSavedRow, isLegacyRow, importJournalled, legacyJournalOwn };
    for (let attempt = 1; ; attempt++) {
      try {
        const recovery = await this.loadRecovery();
        await recovery.restoreUnsaved(host, this.store, dev.device_id, nodeOf(dev.short_id), ownOps(this.store));
        return;
      } catch (e) {
        console.warn('changes from last time are not read back yet: the app waits until they are', e);
        if (!restoring) throw e;
        await restoring(attempt);
      }
    }
  }

  /** The storage waits for older tabs (the open goes on once they close, nothing else to do), or a
   * newer Chorus upgraded it: nothing more is written or sent from this tab (every read of its handle
   * fails, so does every fence check); it lets go of the lock and its socket at once. */
  private waitStorage(w: StorageWait): void {
    this.storageWait = w;
    if (w === 'newer') {
      if (this.status === 'connecting' || this.status === 'live' || this.status === 'renewing') this.move('offline');
      this.clearCaps();
      this.leader = false;
      this.waitingOps = null;
      this.letLockGo();
    }
    this.emit();
  }

  private listen(): void {
    if (this.bus || typeof BroadcastChannel === 'undefined') return;
    this.bus = new BroadcastChannel('chorus-sync');
    this.bus.onmessage = (e) => this.onBus(e.data as BusMessage);
  }

  /**
   * The one way this tab builds a replica from what is saved (r9 A, SYNC §6.5): the saved metadata
   * (`p`), every saved op read in slices and admitted against it by the core (its tombstones, its
   * scope list, its retry deadlines), then indexed. A cold start and a takeover both come here;
   * nothing of an older replica's memory is added. `begun` gets the replica as soon as it exists (a
   * cold start shows it from the snapshot while the ops are read). Then `adopt(digest)`: true when
   * the snapshot that digest names was taken as is.
   *
   * The head and the slices are separate transactions, so the syncing tab may commit between them:
   * the commit count is read again after the last slice, and `current` is false when it moved. Such a
   * build is of two commits (ops newer than the metadata that admits them: a foreign restore copy
   * committed with the `restoring` entry that hides it would be readable) and every caller discards
   * it before it is installed (CLIENTS §4: a displayed replica is one commit, Kimi r12 finding 1).
   */
  private async openSaved(p: Head, digest: string, begun?: (r: WebReplica) => void): Promise<{ replica: WebReplica; adopted: boolean; current: boolean }> {
    const dev = this.device!;
    const replica = WebReplica.begin(dev.device_id, nodeOf(dev.short_id), p.meta, p.hlc);
    begun?.(replica);
    let after: string | undefined;
    for (;;) {
      const rows = await loadOps(after, OPS_PER_READ);
      if (!rows.length) break;
      // record rows go as stored (`json` a string inside them); an older row is serialised once
      const kept = readable(rows);
      if (kept.length) replica.addRecords(JSON.stringify(kept));
      after = rows[rows.length - 1].id;
      if (rows.length < OPS_PER_READ) break;
      await yieldToUi();
    }
    const current = (await loadCommit()) === p.commit;
    performance.mark('chorus:ops-read');
    while (!replica.indexStep(OPS_PER_INDEX)) await yieldToUi();
    return { replica, adopted: replica.adopt(digest), current };
  }

  private clearOpeningSnapshot(): void {
    this.openingSnapshot = null;
    this.cached = null;
    this.emit();
  }

  /** Index the saved ops, then sync if the grant raised before the read is still this tab's. */
  private async openOps(p: Head, first: Fence | null): Promise<void> {
    let { replica, adopted, current } = await this.openSaved(p, this.openingSnapshot?.digest ?? '', (r) => { this.replica = r; });
    // the syncing tab committed while this tab opened: what was built is from an older disk (its
    // metadata, some of its ops) and is not shown; build again from the newer head, until a build is
    // of one commit and none newer was heard (the disk is read again, whatever the bus says)
    while (!current || this.heardCommit > p.commit) {
      p = await loadHead();
      if (this.openingSnapshot && !readSnapshot(this.openingSnapshot, p)) this.clearOpeningSnapshot();
      const old = replica;
      ({ replica, adopted, current } = await this.openSaved(p, this.openingSnapshot?.digest ?? ''));
      // ops made here while opening that are not on the disk yet: this tab's own
      const unsaved = [...this.notSaved.values()];
      if (unsaved.length) replica.adoptLocalRecords(JSON.stringify(unsaved), Date.now());
      this.replica = replica;
      old.free();
    }
    this.builtCommit = p.commit;
    this.opening = false;
    this.openingSnapshot = null;
    if (adopted) this.refresh(); // ops created while opening
    else {
      this.cached = null; // the snapshot was stale: projection() computes it whole
      this.snapshotDirty = true;
      this.scheduleSnapshot();
    }
    performance.mark('chorus:restored');
    this.keepAll = await keepEverything();
    this.emit();
    if (!(first && this.lead(first))) {
      this.follow();
      this.rebuild(); // what the syncing tab committed meanwhile
    }
  }

  private get locks(): LockManager | undefined {
    return (navigator as Navigator & { locks?: LockManager }).locks;
  }

  /**
   * Take the `chorus-sync` lock if no tab holds it, and raise the lock generation, before anything
   * is read (D-467, SYNC §6.5 fencing). The fence when this tab got both (the lock is held until the
   * tab goes, `letLockGo`, or the browser takes it), `noLocks` when there are no Web Locks (a
   * plain-http address: every tab syncs, as before), null when another tab holds the lock.
   */
  private lockFirst(): Promise<Fence | null> {
    const locks = this.locks;
    if (!locks) return Promise.resolve((this.fence = noLocks(this.store)));
    if (this.release) return Promise.resolve(this.fence);
    return new Promise((resolve) => {
      let mine: (() => void) | null = null;
      locks
        .request('chorus-sync', { ifAvailable: true }, (lock) => {
          if (!lock) {
            resolve(null);
            return undefined;
          }
          return new Promise<void>((done) => {
            this.release = mine = done;
            void this.claim(done).then(resolve);
          });
        })
        .then(() => this.lockGone(mine), (e) => {
          if (!mine) {
            console.warn('asking for the sync lock failed', e);
            resolve(null);
          } else this.lockGone(mine);
        });
    });
  }

  /** The lock was granted (`mine`): raise the generation before anything is read. The fence, or
   * null when the lock went meanwhile (or IndexedDB could not be written). */
  private async claim(mine: () => void): Promise<Fence | null> {
    let fence: Fence;
    try {
      fence = await claimGeneration();
    } catch (e) {
      console.warn('raising the sync lock generation failed', e);
      return null;
    }
    if (this.release !== mine) return null;
    this.fence = fence;
    return this.fence;
  }

  /**
   * The request that held the lock ended. Through `letLockGo` nothing more happens; otherwise the
   * browser took the lock from this tab while it is open (another tab stole it): it steps down.
   */
  private lockGone(mine: (() => void) | null): void {
    if (!mine || this.release !== mine) return;
    this.release = null;
    this.stepDown();
  }

  /** A fenced write or check failed: another tab raised the generation since `fence` was raised. */
  private lostFence(fence: Fence | null): void {
    if (fence && this.fence === fence) this.stepDown();
  }

  /**
   * The one way a tab stops syncing: the browser took its lock, or a fence check found another
   * generation. It forgets its grant at once (`lead` refuses without one, and every write and send
   * of a syncing tab is checked against it), closes its socket, builds its replica again from what
   * is saved (what it held only in memory as the syncing tab was never written: D-468 A) and
   * follows. If the lock comes back it takes over from what is saved, as any tab does (D-469).
   */
  private stepDown(): void {
    const had = this.fence !== null && !isNoLocks(this.fence);
    const led = this.leader;
    const mine = this.release;
    this.clearCaps(); // a handoff never carries the old leader's grant (D-536)
    this.release = null;
    mine?.(); // a lock this tab still thinks it holds is another tab's now
    this.fence = null;
    this.leader = false;
    this.waitingOps = null;
    this.unsaved = null; // a change made while syncing is written under its fence or not at all
    this.unsentFrames = null;
    if (this.status === 'connecting' || this.status === 'live' || this.status === 'renewing') this.move('offline');
    if (!had || !this.started || this.opening) return; // still opening: `openOps` follows at its end
    if (led) this.rebuild(true);
    this.follow();
  }

  private letLockGo(): void {
    this.release?.();
    this.release = null;
    this.fence = null;
  }

  /**
   * Build this tab's replica again from what is saved (`openSaved`, the one builder, D-468), while it
   * doesn't sync: after stepping down (`force`: what it held only in memory as the syncing tab was
   * never written), and whenever the syncing tab told of a commit newer than the one this replica
   * was built from (D-481). One build at a time; what is heard meanwhile makes it go round once
   * more, so a burst of commits costs one or two builds. Until a build is done the tab shows the last
   * one (a commit it has not heard of yet is not shown either).
   */
  private rebuild(force = false): void {
    if (force || this.heardCommit > this.builtCommit) this.stale = true;
    if (this.rebuilding || !this.stale) return;
    this.rebuilding = true;
    this.rebuilt = this.rebuilt
      .then(async () => {
        while (this.stale && !this.leader && this.replica && !this.opening) {
          this.stale = false;
          await this.saving.catch(() => {});
          const old = this.replica;
          if (!old || this.leader) break;
          const p = await loadHead();
          const { replica, current } = await this.openSaved(p, '');
          if (this.leader || this.replica !== old) {
            replica.free();
            continue;
          }
          // of two commits, or older than one heard of: discarded before it is installed (never shown,
          // then marked stale); the tab keeps showing its last build and builds again
          if (!current || this.heardCommit > p.commit) {
            replica.free();
            this.stale = true;
            continue;
          }
          // ops made here that are not on the disk: this tab's own, through the outbox rules
          const unsaved = [...this.notSaved.values()];
          if (unsaved.length) replica.adoptLocalRecords(JSON.stringify(unsaved), Date.now());
          this.replica = replica;
          this.builtCommit = p.commit;
          old.free();
          this.refresh();
          this.changed(); // as a tab that doesn't sync: its own ops to the disk and the syncing tab
        }
      })
      .catch((e) => console.error('rebuilding the replica failed', e))
      .then(() => { this.rebuilding = false; });
  }

  /** Another tab syncs: follow it; when the lock comes here, take over (D-469). */
  private follow(): void {
    this.bus?.postMessage({ t: 'hello' } satisfies BusMessage);
    if (!this.locks || this.queued || this.release) return;
    this.queued = true;
    let mine: (() => void) | null = null;
    void this.locks
      .request('chorus-sync', () => {
        this.queued = false;
        this.waitingOps = [];
        return new Promise<void>((done) => {
          this.release = mine = done;
          void this.claim(done).then((fence) => {
            if (fence) void this.takeOver(done, fence);
            else if (this.release === done) this.letLockGo();
          });
        });
      })
      .then(() => this.lockGone(mine), () => {
        this.queued = false;
        this.lockGone(mine);
      });
  }

  /**
   * The lock came to this tab after it read the disk, and it raised the generation (`fence`). What
   * the last syncing tab saved is the truth, ops it made and never sent and what the person gave up
   * there included: this tab builds its replica again from it (`openSaved`, as a reload does) once
   * its own ops are on the disk, and only then syncs (`lead`). Until then no socket and no metadata
   * saved. Restore copies on their way are no exception: the build is the one a reload makes, so
   * this tab carries the restore on (D-469).
   */
  private async takeOver(mine: () => void, fence: Fence): Promise<void> {
    await this.rebuilt;
    await this.saving.catch(() => {}); // what this tab made is on the disk before it is read
    const old = this.replica;
    if (!old) return this.letLockGo();
    // one commit, like every build (a wipe, or a write queued under the last grant, may land between
    // the head and the slices)
    let p: Head;
    let replica: WebReplica;
    for (;;) {
      p = await loadHead();
      const built = await this.openSaved(p, '');
      replica = built.replica;
      if (built.current || this.release !== mine || this.fence !== fence) break;
      replica.free();
    }
    if (this.release !== mine || this.fence !== fence) return replica.free(); // the lock went meanwhile
    if (this.replica !== old) {
      replica.free();
      return this.letLockGo();
    }
    // ops made here that a failed save kept off the disk: this tab's own, through the outbox rules
    const unsaved = [...this.notSaved.values()];
    if (unsaved.length) replica.adoptLocalRecords(JSON.stringify(unsaved), Date.now());
    this.replica = replica;
    this.builtCommit = p.commit;
    old.free();
    this.refresh(); // the whole projection again
    this.lead(fence);
  }

  /** This tab syncs, if `fence` is still its grant; otherwise it refuses (false). What other tabs
   * sent while it got ready joins the outbox, then it connects. */
  private lead(fence: Fence): boolean {
    if (this.fence !== fence) return false;
    const gen = 'gen' in fence ? fence.gen : 0;
    this.capsGen = Math.max(this.capsGen, gen);
    this.leader = true;
    this.clearCaps(); // a new syncing generation has no welcome yet; followers must drop an old grant
    const waiting = this.waitingOps ?? [];
    this.waitingOps = null;
    // the last syncing tab learned this device was signed out: so is this one
    if (this.status === 'signed-out' || !this.replica) return true;
    // a status shown so far was the last syncing tab's; this one holds no socket yet
    this.status = 'offline';
    if (waiting.length) this.replica.adoptLocalRecords(JSON.stringify(waiting), Date.now());
    this.changed();
    this.connect();
    return true;
  }

  private onBus(m: BusMessage): void {
    if (m.t === 'erased') {
      this.erased = true;
      // nothing of this copy is kept now: nothing is at risk, and leaving doesn't ask (r19)
      this.notSaved.clear();
      this.journalKeys.clear();
      this.unjournalled.clear();
      forgetTab();
      location.reload();
      return;
    }
    if (m.t === 'relinked') {
      location.reload();
      return;
    }
    if (m.t === 'status' && m.status === 'signed-out' && !this.leader && this.status !== 'signed-out') {
      void this.followSignedOut();
      return;
    }
    if (m.t === 'lost-removed') {
      if (this.started) void this.readLostRemoved().then(() => this.emit());
      return;
    }
    if (m.t === 'caps') {
      if (!this.leader) {
        if (typeof m.gen !== 'number' || !Number.isFinite(m.gen) || m.gen < this.capsGen) return;
        if (m.gen > this.capsGen) this.capsGen = m.gen;
        const next = this.grantFromBus(m);
        const changed = !sameCapabilityGrant(this.capGrant, next);
        this.capGrant = next;
        // A restore or scope loss can send caps before its durable commit.
        // Revoke immediately, but never republish the opening snapshot here.
        // clearOpeningSnapshot or openOps emits once the visible state is safe.
        if (changed && !this.openingSnapshot) this.emit();
      }
      return;
    }
    if (m.t === 'answer') {
      this.asks.get(m.req)?.(m);
      this.asks.delete(m.req);
      return;
    }
    if (m.t === 'changed') {
      // never applied from the message: built again from what is saved (D-481). Before or while
      // this tab opens it is kept (`heardCommit`) and acted on once the open is done (`openOps`);
      // a newer commit is enough to withdraw a snapshot on screen before any disk read
      this.heardCommit = Math.max(this.heardCommit, m.commit);
      if (this.opening) {
        const shown = this.openingSnapshot?.commit;
        if (shown !== undefined && shown < this.heardCommit) this.clearOpeningSnapshot();
      } else if (this.replica && !this.leader) this.rebuild();
      return;
    }
    if (!this.replica) return;
    if (m.t === 'typing-receive' && !this.leader) {
      this.typingOffset = m.offset;
      this.receiveTyping(m.frame);
      return;
    }
    if (m.t === 'read-receive' && !this.leader) {
      this.readReceipts.receive(m.frame);
      this.receiptsVersion++;
      this.emit();
      return;
    }
    // another tab's own writes, in another copy of the database (a wipe came between): not this one's
    if (m.t === 'local' && (m.v !== 2 || m.store !== this.store)) return;
    if (m.t === 'local' && this.waitingOps) {
      this.waitingOps.push(...m.rows); // joins the outbox once this tab syncs (`lead`)
      return;
    }
    if (this.leader) {
      if (m.t === 'typing-send') this.transmitTyping(m.frame);
      if (m.t === 'hello') {
        this.bus?.postMessage({ t: 'status', status: this.status } satisfies BusMessage);
        // Answer with the current state even when empty, so a follower that missed a handoff clears.
        this.postCaps(this.liveCaps());
      }
      if (m.t === 'ask') void this.answer(m);
      if (m.t === 'flush') this.flushFiles();
      if (m.t === 'local' && m.rows.length) {
        // the sender posts only once its save committed: those very rows are in IndexedDB already
        const committed = new Map(m.rows.map((r) => [r.id, r.json]));
        this.changed(JSON.parse(this.replica.adoptLocalRecords(JSON.stringify(m.rows), Date.now())) as string[], committed);
        if (this.device) void flushUploads(this.device); // files staged with them
      }
      return;
    }
    if (m.t === 'status' && m.status !== this.status) {
      this.status = m.status;
      if (m.status !== 'live') this.clearTyping();
      this.emit();
    }
  }

  /**
   * Every change of the connection goes through here (the moves are listed in `MOVES`, D-148).
   * Leaving a state drops what it held: the socket (held while connecting and live), the welcome
   * deadline or heartbeat, the reconnect timer. Entering one starts what it holds, and the other
   * tabs are told.
   */
  private move(to: Status): void {
    const from = this.status;
    if (!MOVES[from].includes(to)) {
      console.warn(`sync: no move from ${from} to ${to}`);
      return;
    }
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    if (this.beatTimer) clearTimeout(this.beatTimer);
    this.reconnectTimer = this.beatTimer = null;
    // Upload permission lasts only for this welcome, including automatic retries.
    if (from === 'live' && to !== 'live') void flushUploads(this.device, false);
    if (this.ws && to !== 'live') {
      const ws = this.ws;
      this.ws = null; // its handlers stop here
      ws.close();
      this.replica?.disconnect();
    }
    this.status = to;
    if (to !== 'live' && this.heldTimer) {
      clearTimeout(this.heldTimer);
      this.heldTimer = null;
    }
    if (to !== 'live') this.clearTyping();
    if (this.leader) this.bus?.postMessage({ t: 'status', status: to } satisfies BusMessage);
    this.emit();
    if (to === 'connecting') {
      this.open();
      this.beatTimer = setTimeout(() => this.move('offline'), WELCOME_WITHIN_MS);
    } else if (to === 'live') {
      if (!this.streamRefused) this.backoff = 1000;
      this.renewed = false;
      this.heard = Date.now();
      this.pinged = null;
      this.beat();
    } else if (to === 'offline') {
      const jitter = this.backoff * (0.7 + Math.random() * 0.6);
      this.reconnectTimer = setTimeout(() => this.connect(), jitter);
      this.backoff = Math.min(this.backoff * 2, 5 * 60_000);
    } else if (to === 'renewing') {
      this.renewSession();
    }
  }

  /** Live: ping after a silence, and give the socket up when the ping goes unanswered too. */
  private beat(): void {
    const ws = this.ws;
    if (this.status !== 'live' || !ws) return;
    const now = Date.now();
    const b = heartbeat(now, this.heard, this.pinged);
    if (b.act === 'close') {
      this.move('offline');
      return;
    }
    if (b.act === 'ping') {
      this.pinged = now;
      this.sendFenced(ws, this.fence, [JSON.stringify({ t: 'ping', clock: { wall: now, mono: null, boot_id: null } })]);
    }
    this.beatTimer = setTimeout(() => this.beat(), Math.max(0, b.next - now));
  }

  /** Sign a new session, once at a time; connect only after it has settled, either way. A device
   * the server no longer knows is signed out; anything else is tried again after the backoff. */
  private renewSession(): void {
    if (this.renewal || !this.device) return;
    const again = this.renewed;
    this.renewed = true;
    this.renewal = (async () => {
      let to: Status;
      try {
        this.device = await renew(this.device!);
        to = again ? 'offline' : 'connecting';
      } catch (e) {
        const out = signedOutBy(e);
        if (!out) console.warn('session renewal failed', e);
        else await this.keepSignedOut(out);
        to = out ? 'signed-out' : 'offline';
      }
      this.renewal = null;
      if (this.status !== 'renewing') return;
      this.move(to);
      if (to === 'signed-out') {
        this.closeReplica();
        this.watchWipe();
      }
    })();
  }

  /** Remember the sign-out with the device record (a reload shows onboarding without asking). */
  private async keepSignedOut(out: { at: number | null; wipe_at: number | null }): Promise<void> {
    this.device = { ...this.device!, signed_out: { ...out, offset: this.typingOffset } };
    try {
      await saveDevice(this.device, onBehalf('device', { device: this.device.device_id }));
    } catch (e) {
      console.warn('remembering the sign-out failed', e); // the next start asks the server again
    }
  }

  /** Another tab learned this browser was signed out: show onboarding here too, with its dates. */
  private async followSignedOut(): Promise<void> {
    const dev = (await loadHead()).device;
    if (dev?.signed_out) this.device = dev;
    this.status = 'signed-out';
    this.clearTyping();
    this.closeReplica();
    this.watchWipe();
  }

  /** Nothing of the kept copy is shown or written while signed out; it waits on disk. */
  private closeReplica(): void {
    if (this.snapshotTimer) clearTimeout(this.snapshotTimer);
    if (this.heldTimer) clearTimeout(this.heldTimer);
    this.snapshotTimer = this.heldTimer = null;
    this.snapshotDirty = false;
    this.openingSnapshot = null;
    this.snapshotSource = Promise.resolve(null);
    this.clearCaps();
    this.replica = null;
    this.cached = null;
    this.emit();
  }

  /** Erase the kept copy once its `wipe_at` has passed: now, or on a timer while the page is open. */
  private watchWipe(): void {
    if (this.wipeTimer) clearTimeout(this.wipeTimer);
    this.wipeTimer = null;
    const s = this.signedOut;
    const left = s ? wipeIn(s, Date.now()) : null;
    if (left === null) return;
    if (left <= 0) void this.eraseKept();
    else this.wipeTimer = setTimeout(() => this.watchWipe(), Math.min(left, 2 ** 31 - 1));
  }

  /**
   * Erase this browser's signed-out copy (D-152, D-153). Only for a `wipe_at` that has passed
   * (`watchWipe`) or an enrolment the person confirmed that doesn't pick the copy up (onboarding).
   * Another tab may have enrolled meanwhile: then nothing is erased and this tab starts again.
   */
  async eraseKept(): Promise<boolean> {
    if (this.wipeTimer) clearTimeout(this.wipeTimer);
    this.wipeTimer = null;
    const held = (await loadHead()).device;
    if (!held?.signed_out || held.device_id !== this.device?.device_id) {
      location.reload();
      return false;
    }
    this.erased = true;
    this.closeReplica();
    await this.saving.catch(() => {});
    this.notSaved.clear();
    this.journalKeys.clear(); // the erasure clears localStorage
    this.unjournalled.clear();
    this.unsaved = null;
    await eraseKeptCopy();
    this.bus?.postMessage({ t: 'erased' } satisfies BusMessage);
    this.device = null;
    this.status = 'no-device';
    this.wasErased = true;
    this.emit();
    return true;
  }

  /** Only messages from the last WINDOW_DAYS on this device; older ones page in over REST. */
  get windowed(): boolean {
    return !this.keepAll;
  }

  /** "Keep everything" changed: connect again, which trims to the window or (off → on) repairs
   * back to everything (the digest no longer matches, so the scopes are pulled again). */
  setKeepAll(on: boolean): void {
    this.keepAll = on;
    this.emit();
    this.ws?.close();
  }

  /** Send the files that wait. Only the syncing tab is welcomed, so another tab asks it to. */
  flushFiles(): void {
    if (this.leader || !this.bus) void flushUploads(this.device);
    else this.bus.postMessage({ t: 'flush' } satisfies BusMessage);
  }

  /** With "keep everything" on, fetch files into the offline cache once a session (keep.ts). */
  /** The server was restored from a backup (SYNC.md §7.3): its files are as old as the backup.
   * Upload again the files named by ops it doesn't have yet that this browser has a copy of. Asked
   * after every welcome and caught: such ops also come later, with a chat that is back (D-453), and
   * the core answers once each time. */
  private async reuploadAfterRestore(): Promise<void> {
    const dev = this.device;
    if (!this.replica || !dev) return;
    const hashes = JSON.parse(this.replica.restoringBlobs()) as string[];
    if (!hashes.length) return;
    for (const hash of hashes) {
      const blob = await loadBlob(hash, null); // this browser's copy only
      if (blob) await stageBlob(blob, blob.type, dev.account_id);
    }
    await flushUploads(dev);
  }

  private async keepFiles(): Promise<void> {
    if (this.keptFiles || !(await keepEverything())) return;
    this.keptFiles = true;
    // after the catch-up has had a moment, so the files of what it brought are included
    await new Promise((resolve) => setTimeout(resolve, 5_000));
    const p = this.projection();
    if (p) await fillFiles(p, this.device, () => {}).catch((e) => console.warn('keeping files failed', e));
  }

  private scheduleSnapshot(): void {
    if (this.snapshotTimer) clearTimeout(this.snapshotTimer);
    this.snapshotTimer = setTimeout(() => this.writeSnapshot(), SNAPSHOT_AFTER_MS);
  }

  /** Capture the projection and its source save together, before any later change. */
  private writeSnapshot(): void {
    const fence = this.fence;
    if (!fence || isNoLocks(fence) || !this.replica || this.opening || !this.leader || !this.projection()) return;
    this.refresh();
    const snapshot = { projection: JSON.stringify(this.cached), digest: this.replica.projectionDigest(), shown: this.replica.shownKey(), lost: this.replica.lostChats(), at: Date.now() };
    const source = this.snapshotSource;
    this.snapshotDirty = false;
    this.saving = this.saving
      .then(async () => {
        const commit = await source;
        if (commit !== null) await saveSnapshot({ ...snapshot, commit }, fence);
      })
      .catch((e) => (e instanceof FenceLost ? this.lostFence(fence) : console.error('snapshot failed', e)));
  }

  /** After enrolment. A browser that was signed out starts again from what is saved: the kept
   * copy under the new device (D-153), or an empty one after it was erased. */
  async adopt(dev: DeviceRecord): Promise<void> {
    forgetErased();
    if (this.started || this.status === 'signed-out' || this.wasErased) {
      this.bus?.postMessage({ t: 'relinked' } satisfies BusMessage);
      location.reload();
      return;
    }
    this.clearCaps();
    this.device = dev;
    await this.start();
  }

  subscribe(fn: Listener): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  /** Changed projection keys, delivered after the same delta updates the cached view. */
  subscribeProjection(fn: ProjectionListener): () => void {
    this.projectionListeners.add(fn);
    return () => this.projectionListeners.delete(fn);
  }

  /** Ops the server refused, with why, oldest first (SYNC §7 "Sync issues"). */
  syncIssues(): SyncIssue[] {
    // nothing is read from a build still being made (CLIENTS §4: what is shown is one commit)
    return this.replica && !this.opening ? (JSON.parse(this.replica.syncIssues()) as SyncIssue[]) : [];
  }

  /** Don't send a held message after all (slow mode, D-076); it's deleted from this device. A tab
   * that doesn't sync asks the syncing tab, which owns the outbox (D-468). */
  cancelHeld(messageId: string): Promise<boolean> {
    return this.leader || !this.bus ? this.here(this.cancelHere(messageId)) : this.ask('cancel-held', messageId);
  }

  /** Done in the syncing tab: true once saved under its fence (SYNC §6.5), false when there was
   * nothing to do or saving failed; refused (`Refused`) when the fence failed: nothing was written,
   * and the tab steps down and builds again from what is saved. */
  private cancelHere(messageId: string): Promise<boolean> {
    const h = this.heldUntil[messageId];
    if (!h || !this.replica?.cancelHeld(h.op)) return Promise.resolve(false);
    // what waited on it goes now, not at some later event (Astra r7 #10): a pump
    return this.durably(this.changed(JSON.parse(this.replica.tickRecords(Date.now())) as string[]));
  }

  private async durably(saved: Promise<Saved>): Promise<boolean> {
    const r = await saved;
    if (r === 'fence') throw new Refused();
    return r === 'saved';
  }

  /** What this tab did itself, as the person sees it: a refusal says the one-tab text. */
  private async here(done: Promise<boolean>): Promise<boolean> {
    try {
      return await done;
    } catch (e) {
      if (e instanceof Refused) this.say(ONE_TAB_TEXT);
      throw e;
    }
  }

  /** Let go of a refused op once seen (deleted from this device too). A tab that doesn't sync asks
   * the syncing tab, the one writer of the shared metadata (D-468, Astra r7 #8): a dismissal made
   * only in this tab's memory would be back once it closed. */
  dismissIssue(id: string): Promise<boolean> {
    return this.leader || !this.bus ? this.here(this.dismissHere(id)) : this.ask('dismiss', id);
  }

  private dismissHere(id: string): Promise<boolean> {
    if (!this.replica?.dismissIssue(id)) return Promise.resolve(false);
    return this.durably(this.changed());
  }

  /** Ask the syncing tab to do `act`; it answers once it has saved it under its fence. Nobody
   * answering, or the syncing tab losing its fence first: refused, with the one-tab text on the
   * connection strip, and nothing changed here. */
  private ask(act: 'dismiss' | 'cancel-held', id: string): Promise<boolean> {
    const req = `${Date.now()}-${Math.random().toString(36).slice(2)}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.asks.delete(req);
        this.say(ONE_TAB_TEXT);
        reject(new Error(ONE_TAB_TEXT));
      }, ASK_WITHIN_MS);
      this.asks.set(req, (a) => {
        clearTimeout(timer);
        if (!a.refused) return resolve(a.ok);
        this.say(ONE_TAB_TEXT);
        reject(new Refused());
      });
      this.bus!.postMessage({ t: 'ask', req, act, id } satisfies BusMessage);
    });
  }

  /** The syncing tab does what another tab asked, saves it under its fence, then answers. A fence
   * that failed meanwhile is a refusal: nothing is acknowledged (SYNC §6.5). */
  private async answer(m: { req: string; act: 'dismiss' | 'cancel-held'; id: string }): Promise<void> {
    let answer: BusMessage;
    try {
      const ok = await (m.act === 'dismiss' ? this.dismissHere(m.id) : this.cancelHere(m.id));
      answer = { t: 'answer', req: m.req, ok };
    } catch {
      answer = { t: 'answer', req: m.req, ok: false, refused: true };
    }
    this.bus?.postMessage(answer satisfies BusMessage);
  }

  /** A line on the connection strip for a few seconds. */
  private say(text: string): void {
    this.notice = text;
    if (this.noticeTimer) clearTimeout(this.noticeTimer);
    this.noticeTimer = setTimeout(() => { this.notice = null; this.noticeTimer = null; this.emit(); }, 8_000);
    this.emit();
  }

  /** Every version of an edited message or post, oldest first, from this device's ops (core
   * `revisions`, the same rule as `GET /messages/{id}/revisions`). */
  revisions(id: string): Revision[] {
    return this.replica && !this.opening ? (JSON.parse(this.replica.revisions(id)) as Revision[]) : [];
  }

  /** Explicit offline history read; never part of `projection()` or the composer path. */
  frontHistory(frontId = this.accountId): NamedHistory | null {
    const p = this.projection();
    if (!p || !this.replica || this.opening) return null;
    return this.frontHistories.read(this.replica, p, this.accountId, frontId);
  }

  /** When each of our members last stopped fronting, over all of our fronts (D-527); null while the
   * replica can't answer. One pass in core, with no history built: ask once per front change. */
  lastLeaves(): Map<string, number> | null {
    if (!this.replica || this.opening) return null;
    return new Map(Object.entries(JSON.parse(this.replica.lastLeaves(this.accountId)) as Record<string, number>));
  }

  projection(): Projection | null {
    if (!this.replica) return null;
    if (!this.cached) {
      if (this.opening) return null;
      this.cached = JSON.parse(this.replica.projection()) as Projection;
      this.replica.projectionDelta(); // the next delta starts from here
      performance.mark('chorus:projected');
    }
    return this.cached;
  }

  /** Bring the cached projection up to date with only what changed (SPEC §9). */
  private refresh(): void {
    if (!this.replica || !this.cached || this.opening) return;
    const d = JSON.parse(this.replica.projectionDelta()) as Delta;
    this.cached = d.full ? (JSON.parse(this.replica.projection()) as Projection) : applyDelta(this.cached, d);
    for (const listener of this.projectionListeners) listener(this.cached, d);
  }

  get accountId(): string {
    return this.device?.account_id ?? '';
  }

  private caughtAccount = false;
  get accountCaughtUp(): boolean {
    return this.caughtAccount;
  }

  get accountScope(): string {
    return `account:${this.accountId}`;
  }

  /** Create a local op; syncs when connected. Throws on validation errors. */
  create(
    kind: string,
    scope: string,
    entityId: string | null,
    payload: unknown,
    opts: { memberId?: string; userTime?: number } = {},
  ): string {
    if (!this.replica) throw new Error('not set up');
    this.writable();
    const out = JSON.parse(
      this.replica.createRecords(
        JSON.stringify({
          kind,
          scope,
          entity_id: entityId,
          payload,
          member_id: opts.memberId ?? null,
          user_time: opts.userTime ?? null,
        }),
        JSON.stringify({ now: Date.now(), tz_offset_min: -new Date().getTimezoneOffset() }),
        randomBytes(),
      ),
    ) as { op: { id: string }; frames: string[] };
    this.changed(out.frames);
    return out.op.id;
  }

  /** Ops that stand or fall together, with ids made here (IDENTITY §4.11: a remap names its
   * companions). One save and one send: if the core refuses any of them this throws and none is
   * added, on this device or anywhere. */
  createBatch(ops: { id: string; kind: string; scope: string; entity_id: string | null; payload: unknown }[]): void {
    if (!this.replica) throw new Error('not set up');
    this.writable();
    const now = { now: Date.now(), tz_offset_min: -new Date().getTimezoneOffset() };
    const out = JSON.parse(this.replica.createBatch(JSON.stringify(ops), JSON.stringify(now))) as { frames: string[] };
    this.changed(out.frames);
  }

  /** Ops that must also *arrive* together (SYNC §6.5): one unit, sent in one batch and taken by the
   * server all or none, wherever the outbox goes (a reload, another tab). A relationship's recorded
   * change is one (IDENTITY §5.5). At most 64 ops; an error means none was added. */
  createUnit(ops: { id: string; kind: string; scope: string; entity_id: string | null; payload: unknown }[]): void {
    if (!this.replica) throw new Error('not set up');
    this.writable();
    const now = { now: Date.now(), tz_offset_min: -new Date().getTimezoneOffset() };
    const out = JSON.parse(this.replica.createUnit(JSON.stringify(ops), JSON.stringify(now))) as { frames: string[] };
    this.changed(out.frames);
  }

  /** Whether this tab does the syncing: only it can be told that a held change may be deleted for good. */
  get isLeader(): boolean {
    return this.leader;
  }

  /** All the held-changes screens show, from core (IDENTITY §8; slice I2b); null while opening. The core of a tab
   * that doesn't sync has no connection and always says it is checking: there the syncing tab's connection counts.
   * The same object as long as it says the same: it can be long, and is read for each message. */
  heldView(): HeldView | null {
    if (!this.replica || this.opening) return null;
    const text = this.replica.heldView();
    const other = !this.leader && this.status === 'live';
    if (this.heldRead?.text !== text || this.heldRead.other !== other) {
      const view = JSON.parse(text) as HeldView;
      if (other) view.checking = view.settling;
      this.heldRead = { text, other, view };
    }
    return this.heldRead.view;
  }
  private heldRead?: { text: string; other: boolean; view: HeldView };

  /** The chats this account lost (D-453), from core: the same object as long as it says the same. A tab that opens
   * from its snapshot says what that saw, until the ops are read. */
  lostChats(): LostChats {
    const from = this.openingSnapshot ?? this.replica;
    if (!this.replica || (this.opening && !this.openingSnapshot)) return NONE_LOST;
    if (this.lostOf !== from || this.lostRead?.removed !== this.lostRemoved) {
      const text = this.openingSnapshot ? this.openingSnapshot.lost ?? '{}' : this.replica.lostChats();
      if (this.lostRead?.text !== text || this.lostRead.removed !== this.lostRemoved) {
        const view = text === '{}' ? NONE_LOST : { ...(JSON.parse(text) as Omit<LostChats, 'removed'>), removed: this.lostRemoved };
        this.lostRead = { text, removed: this.lostRemoved, view };
      }
      this.lostOf = from;
    }
    return this.lostRead!.view;
  }

  /** Take lost chats off this device's list (D-568). Nothing held of them goes, and a chat that is back is listed
   * again. Other devices keep theirs until it is removed there. */
  async removeLostChats(ids: string[]): Promise<void> {
    const { since } = this.lostChats();
    const next: Record<string, number> = {};
    // only what is still lost the same way is worth keeping
    for (const id of [...Object.keys(this.lostRemoved), ...ids]) {
      if (since[id] !== undefined && (ids.includes(id) || this.lostRemoved[id] === since[id])) next[id] = since[id];
    }
    this.lostRemoved = next;
    this.emit();
    try {
      await saveDeviceSetting(LOST_REMOVED, next, onBehalf('setting'));
      this.bus?.postMessage({ t: 'lost-removed' } satisfies BusMessage);
    } catch (e) {
      console.warn('what was taken off the chat list is not saved', e);
    }
  }

  private async readLostRemoved(): Promise<void> {
    const saved = await deviceSetting<Record<string, number>>(LOST_REMOVED).catch(() => undefined);
    this.lostRemoved = saved && typeof saved === 'object' ? saved : {};
  }

  /** Whether the held item may be deleted for good, as this device can tell; ask at the press, the server decides. */
  canEraseHeld(itemId: string): boolean {
    return !!this.replica && !this.opening && this.leader && this.replica.canEraseHeld(itemId);
  }

  /** How many unsent ops wait for a later time or another connection. */
  get deferredCount(): number {
    return this.replica?.deferredCount() ?? 0;
  }

  /** Our remaps in order, each with its companion ops (IDENTITY §4.7); [] while opening. */
  remaps(): RecordedRemap[] {
    if (!this.replica || this.opening) return [];
    return (JSON.parse(this.replica.remaps(this.accountId)) as { remaps: RecordedRemap[] }).remaps;
  }

  /** A newer Chorus upgraded the storage and closed this tab's handle: an edit made here could never
   * be saved, so it is refused before anything is made, with the words that say to reload (r19). */
  private writable(): void {
    if (this.storageWait === 'newer') throw new Error(STORAGE_NEWER_TEXT);
  }

  /** Import a PluralKit export (safe to repeat: ids are derived from PluralKit's). */
  importPluralkit(exportJson: string): number {
    if (!this.replica) throw new Error('not set up');
    this.writable();
    const out = JSON.parse(
      this.replica.importPluralkitRecords(
        exportJson,
        this.accountScope,
        JSON.stringify({ now: Date.now(), tz_offset_min: -new Date().getTimezoneOffset() }),
      ),
    ) as { added: number; frames: string[] };
    this.changed(out.frames);
    return out.added;
  }

  /**
   * "Sync everything now" (CLIENTS.md §4.3): ask the server for every scope again; each answer
   * ends with its digest, and a scope that doesn't match is repaired. Resolves once every scope
   * has answered and none is being repaired.
   */
  recheckAll(onProgress: (checked: number, total: number) => void): Promise<void> {
    if (!this.replica || this.status !== 'live') return Promise.reject(new Error("Not connected to the server right now."));
    if (!this.leader) return Promise.reject(new Error(ONE_TAB_TEXT));
    const replica = this.replica;
    // sent as they are; read here only for the scope each asks about
    const frames = JSON.parse(replica.recheckRecords()) as string[];
    const waiting = new Set(frames.map((f) => (JSON.parse(f) as { scope: string }).scope));
    const total = waiting.size;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.caughtWatch = null;
        reject(new Error('The server stopped answering; try again.'));
      }, 120_000);
      const check = () => {
        const repairing = (JSON.parse(replica.repairing()) as string[]).length;
        onProgress(Math.max(0, total - waiting.size - repairing), total);
        if (!waiting.size && !repairing) {
          clearTimeout(timer);
          this.caughtWatch = null;
          resolve();
        }
      };
      this.caughtWatch = (scope) => { waiting.delete(scope); check(); };
      check();
      this.changed(frames);
    });
  }

  async relationshipDevices(): Promise<unknown> {
    const r = await apiFetch(`${apiBase()}/me`, { headers: { authorization: `Bearer ${this.device?.session ?? ''}` } });
    return r.ok ? r.json() : null;
  }

  relationshipWarnings(me: unknown, ops: unknown[], snapshot: string): string[] {
    if (!this.replica || !this.device || !ops.length) return [];
    return JSON.parse(this.replica.relationshipWarnings(JSON.stringify({
      me, ops, snapshot, device: this.device.device_id, enabled: this.enabledCaps, now: Date.now(),
    })));
  }

  newId(): string {
    return newId(Date.now(), randomBytes());
  }

  private emit(): void {
    for (const l of this.listeners) l();
  }

  /**
   * Save what changed, then send `frames` (SYNC §6.5 fencing). A change made while this tab syncs is
   * written under the fence it held then, in one transaction with the metadata, or not at all: a
   * fence that failed writes nothing, sends nothing, and the tab steps down (`stepDown`). A tab that
   * doesn't sync writes only the ops it made, never over a stored copy. Resolves `saved` once
   * committed, `fence` when the fence failed, `failed` when saving failed (retried, R29).
   */
  private changed(frames: string[] = [], committed?: ReadonlyMap<string, string>): Promise<Saved> {
    if (!this.replica) return Promise.resolve('failed'); // signed out: nothing more is written
    this.refresh();
    this.watchHeld();
    const fresh = readChanges(this.replica.takeRecordChanges());
    if (fresh.meta_json !== undefined || fresh.ops.length || fresh.removed.length) this.lostOf = null;
    const lost = this.opening ? undefined : this.lostChats().since;
    // this device's own unsent writes (the core's `local_ids`): the journal and the other tabs get
    // only these, never a server copy, another device's write or a receipt. A row another tab
    // committed and handed over (`committed`, that very body) is in IndexedDB already: it is neither
    // journalled again nor at risk (r19)
    const local = new Set(fresh.local_ids);
    const mine = fresh.ops.filter((r) => local.has(r.id) && committed?.get(r.id) !== r.json);
    for (const r of mine) this.notSaved.set(r.id, r);
    if (this.device) this.journalAhead(mine, this.device.device_id);
    // made here while this tab gets ready to sync: they join the outbox it syncs from (`lead`)
    if (this.waitingOps && !this.leader) this.waitingOps.push(...mine);
    // a newer Chorus took the storage over: nothing more is written or sent from here (what this tab
    // made waits in `notSaved`, journalled when the page goes)
    if (this.storageWait === 'newer') {
      this.emit();
      return Promise.resolve('failed');
    }
    const fence = this.leader ? this.fence : null;
    const ws = this.ws;
    const done: Promise<{ status: Saved; commit: number | null }> = this.saving.then(async () => {
      // the syncing tab: everything, in one fenced transaction; another tab: only the rows it wrote
      // itself and hasn't saved yet, never over a stored copy
      const own = [...this.notSaved.values()];
      const ch: Changes = fence ? mergeChanges(this.unsaved, fresh, lost) : { ops: own, hlc_last: '' };
      let commit: number | null;
      try {
        commit = await save(ch, fence ?? ownOps(this.store));
      } catch (e) {
        if (e instanceof FenceLost) {
          this.lostFence(fence);
          return { status: 'fence', commit: null };
        }
        if (fence) this.unsaved = ch; // another tab's own rows wait in `notSaved`
        console.warn('saving on this device failed; trying again', e);
        if (!this.storageFull) {
          this.storageFull = true;
          this.emit();
          setTimeout(() => this.changed(), 15_000);
        }
        // nothing is sent without a committed save (SYNC §6.5): the frames wait for the next one
        if (fence && frames.length) {
          const held = this.unsentFrames?.ws === ws ? this.unsentFrames.frames : [];
          this.unsentFrames = { ws, frames: [...held, ...frames] };
        }
        return { status: 'failed', commit: null };
      }
      if (fence) this.unsaved = null;
      // saved: no longer journalled, unless a later copy of it came meanwhile
      const risk = this.atRisk;
      for (const o of ch.ops) {
        if (!isSavedRow(o) || this.notSaved.get(o.id)?.json !== o.json) continue;
        this.notSaved.delete(o.id);
        const entry = this.journalKeys.get(o.id);
        if (entry) forgetJournalled([entry]);
        this.journalKeys.delete(o.id);
        this.unjournalled.delete(o.id);
      }
      if (this.storageFull || risk !== this.atRisk) {
        this.storageFull = false;
        this.emit();
      }
      if (fence) {
        const held = this.unsentFrames?.ws === ws ? this.unsentFrames.frames : [];
        this.unsentFrames = null;
        this.sendFenced(ws, fence, [...held, ...frames]);
      }
      // the other tabs: the syncing one sends what this one made; the others build again from what
      // it committed, metadata-only changes included (D-481)
      if (fence && commit !== null) {
        this.builtCommit = commit;
        this.bus?.postMessage({ t: 'changed', commit } satisfies BusMessage);
      } else if (!fence && own.length) {
        this.bus?.postMessage({ t: 'local', v: 2, store: this.store, rows: own } satisfies BusMessage);
      }
      // A clock-only save leaves the projection at the commit the replica already represented.
      return { status: 'saved', commit: fence ? this.builtCommit : null };
    });
    this.snapshotSource = done.then((r) => r.commit, () => null);
    this.saving = done.then(() => {}, (e) => console.error('persist failed', e));
    if (!this.opening) {
      this.snapshotDirty = true;
      this.scheduleSnapshot();
    }
    this.emit();
    return done.then((r) => r.status, () => 'failed');
  }

  /** Journal `rows` of `notSaved` now, each under a key of its own (journal.ts), unless that very
   * copy is journalled already. A row written replaces the entry of an earlier copy of it; a row
   * localStorage can't take is at risk until its save commits (`atRisk`). Nothing is ever freed to
   * make room: the older journal stays as it is (r17 H2), since no check before removing it can rule
   * out an older tab's append. */
  private journalAhead(rows: SavedRow[], device: string): void {
    if (this.erased) return;
    const { written, failed } = journalRows(this.store, device, rows.filter((r) => this.journalKeys.get(r.id)?.row.json !== r.json));
    for (const e of written) {
      const before = this.journalKeys.get(e.row.id);
      if (before) forgetJournalled([before]);
      this.journalKeys.set(e.row.id, e);
      this.unjournalled.delete(e.row.id);
    }
    for (const r of failed) this.unjournalled.add(r.id);
  }

  /** Keep `heldUntil` current and wake at the soonest one to send it (D-076). */
  private watchHeld(): void {
    if (!this.replica) return;
    const held = JSON.parse(this.replica.held()) as { id: string; kind: string; entity_id: string | null; until: number }[];
    const next: typeof this.heldUntil = {};
    for (const h of held) if (h.entity_id) next[h.entity_id] = { op: h.id, until: h.until };
    this.heldUntil = next;
    if (this.heldTimer) clearTimeout(this.heldTimer);
    this.heldTimer = null;
    if (!held.length || !this.leader || this.status !== 'live') return;
    this.heldTimer = setTimeout(() => {
      this.heldTimer = null;
      if (!this.replica || !this.leader || this.status !== 'live') return;
      this.changed(JSON.parse(this.replica.tickRecords(Date.now())) as string[]);
    }, Math.max(0, held[0].until - Date.now()) + 50);
  }

  /** Live entries from other devices; subscribers are notified on frames and expiry. */
  typing(channelId: string): TypingEntry[] {
    return this.typingState.entries(channelId, Date.now() + this.typingOffset);
  }

  sendTyping(channel: string, member: string | null, audience: 'all' | 'system', start: boolean): void {
    if (this.status !== 'live') return; // never queue or replay typing
    const frame: TypingInput = { t: 'typing', channel, member, audience, state: start ? 'start' : 'stop' };
    if (this.leader) this.transmitTyping(frame);
    else this.bus?.postMessage({ t: 'typing-send', frame } satisfies BusMessage);
  }

  private transmitTyping(frame: TypingInput): void {
    if (this.status !== 'live' || this.ws?.readyState !== WebSocket.OPEN) return;
    if (this.typingThrottle.allow(frame.channel, frame.state === 'start', Date.now())) this.sendFenced(this.ws, this.fence, [JSON.stringify(frame)]);
  }

  private receiveTyping(frame: TypingFrame): void {
    // Entries retain server timestamps; every tab shares the leader's clock offset.
    this.typingState.receive(frame, Date.now() + this.typingOffset);
    if (this.typingTimer) clearTimeout(this.typingTimer);
    const expire = () => {
      this.typingState.expire(Date.now() + this.typingOffset);
      const next = this.typingState.nextExpiry;
      this.typingTimer = next === undefined ? null : setTimeout(expire, Math.max(0, next - Date.now() - this.typingOffset));
      this.emit();
    };
    expire();
  }

  /** Other accounts' reads of our messages in a chat (D-131), as marks for `ticksFor`. */
  receipts(channelId: string): ReadMark[] {
    return this.readReceipts.marks(channelId);
  }

  /** Ask the server what other accounts have read here: when a shared or direct chat opens. Nothing
   * is shown for a chat the server won't talk about, and a failed fetch keeps what is held. */
  async fetchReceipts(channelId: string): Promise<void> {
    if (!this.device) return;
    try {
      const r = await apiFetch(`${apiBase()}/channels/${encodeURIComponent(channelId)}/reads`, {
        headers: { authorization: `Bearer ${this.device.session}` },
      });
      if (r.status === 404) this.readReceipts.drop(channelId);
      else if (r.ok) this.readReceipts.replace(channelId, ((await r.json()) as { reads: Receipt[] }).reads);
      else return;
      this.receiptsVersion++;
      this.emit();
    } catch { /* offline: the ticks stay as they were */ }
  }

  private clearTyping(): void {
    if (this.status === 'signed-out') {
      this.readReceipts.clear();
      this.receiptsVersion++;
    }
    if (this.typingTimer) clearTimeout(this.typingTimer);
    this.typingTimer = null;
    this.typingState.clear();
    this.typingThrottle.clear();
  }

  /**
   * THE one way a frame reaches the socket (SYNC §6.5 fencing, D-481; a source scan holds every
   * other write: `fenced_writes_choke_point.rs`). Frames go in order, one batch after another
   * (`wire`), on the socket they were made for. Right before each write the fence is read again from
   * IndexedDB, and nothing is awaited between that read and the write: a tab whose grant went
   * meanwhile (its lock was taken after its save committed) sends nothing and steps down. The
   * server refuses an older generation's hello and pushes too (`stale_tab`), which closes the last
   * gap: a read that was current and a write that left after a newer tab said hello. Every frame is a
   * complete wire string, sent as it is: the core's frames exactly as Rust wrote them (D-488 phase
   * 2C), never parsed and written again here.
   */
  private sendFenced(ws: WebSocket | null, fence: Fence | null, frames: string[]): void {
    if (!frames.length || !ws || !fence) return;
    this.wire = this.wire.then(async () => {
      const holds = await fenceHolds(fence).catch(() => false);
      if (!holds) return this.lostFence(fence);
      if (this.fence !== fence || ws !== this.ws || ws.readyState !== WebSocket.OPEN) return;
      for (const f of frames) ws.send(f);
    });
  }

  private url(): string {
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    return `${proto}//${location.host}/api/v1/sync`;
  }

  private connect(): void {
    if (!this.replica || !this.device || this.opening || !this.leader || this.status !== 'offline') return;
    this.move('connecting');
  }

  /** The socket of a `connecting` move: opened only once this tab's fence is checked and holds
   * (SYNC §6.5 fencing). A tab whose fence moved steps down instead. */
  private open(): void {
    const fence = this.leader ? this.fence : null;
    const attempt = ++this.opens;
    void (fence ? fenceHolds(fence) : Promise.resolve(false)).then(
      (ok) => {
        if (attempt !== this.opens || this.status !== 'connecting') return;
        if (!ok || this.fence !== fence) {
          if (fence) this.lostFence(fence);
          if (this.status === 'connecting') this.move('offline');
          return;
        }
        this.openSocket();
      },
      () => { if (attempt === this.opens && this.status === 'connecting') this.move('offline'); },
    );
  }

  private openSocket(): void {
    const ws = new WebSocket(this.url());
    this.ws = ws;
    ws.onopen = () => {
      if (this.ws !== ws) return;
      const clock = { wall: Date.now(), mono: null, boot_id: null };
      this.replica!.setWindow(this.keepAll ? undefined : Date.now() - WINDOW_DAYS * 86_400_000);
      // the server keeps the newest generation it has seen for this device (D-481)
      this.replica!.setFence(this.fence && 'gen' in this.fence ? this.fence.gen : undefined);
      this.replica!.setCaps(JSON.stringify(STATED_CAPS));
      // like every frame: after the save of what connecting changed (what the window dropped leaves
      // storage too), through the fenced send
      this.changed([this.replica!.connect(JSON.stringify(clock), this.device!.session)]);
    };
    ws.onmessage = (ev) => {
      if (this.ws !== ws) return;
      this.heard = Date.now(); // any frame is life (the heartbeat)
      // routed by its kind as the core reads it (`frameKind`), never by JSON.parse, which keeps one of
      // two `t` keys: an Ops page that read as typing here never reached the core, and a later caught
      // moved the cursor past it (r16 finding 3). An envelope the core can't read one way is refused,
      // pong included, before anything here changes.
      let kind: string;
      try {
        kind = frameKind(ev.data as string);
      } catch (e) {
        this.refused(ws, e);
        return;
      }
      // its fields, read here only for what this tab does with them (typing, reads, errors, the welcome)
      let frame: Record<string, any> = {}; // eslint-disable-line @typescript-eslint/no-explicit-any
      try {
        const f: unknown = JSON.parse(ev.data as string);
        if (f && typeof f === 'object' && !Array.isArray(f)) frame = f as Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any
      } catch { /* the core refuses it below */ }
      frame.t = kind;
      if (frame.t === 'pong') return; // says nothing more
      if (frame.t === 'typing') {
        this.receiveTyping(frame as TypingFrame);
        // Same browser tabs are this device: only fan incoming other-device presence to them.
        this.bus?.postMessage({ t: 'typing-receive', frame: frame as TypingFrame, offset: this.typingOffset } satisfies BusMessage);
        return;
      }
      if (frame.t === 'read') {
        // another account's read of our messages (D-131): memory only, like typing
        this.readReceipts.receive(frame as ReadFrame);
        this.receiptsVersion++;
        this.bus?.postMessage({ t: 'read-receive', frame: frame as ReadFrame } satisfies BusMessage);
        this.emit();
        return;
      }
      if (frame.t === 'error' && frame.code === 'rate_limited') slowDown(null);
      if (frame.t === 'error' && frame.code === 'stale_tab') {
        // a newer tab of this browser said hello to the server (D-481): never shown; this tab steps
        // down and builds again from what is saved
        this.lostFence(this.fence);
        return;
      }
      if (frame.t === 'error' && frame.code === 'unauthenticated') {
        this.move('renewing');
        return;
      }
      if (frame.t === 'welcome') {
        // The current socket has presented a welcome: the previous grant no longer applies until
        // the core accepts this frame; follower tabs are told too (D-536).
        this.clearCaps();
        this.typingOffset = frame.server_time - Date.now();
        this.move('live');
        // absent = this device may write (SYNC §5); any value, one this build does not know too, is read-only
        void flushUploads(this.device, frame.read_only == null);
        void this.keepFiles();
      }
      let out: string[];
      try {
        out = JSON.parse(this.replica!.onFrameRecords(ev.data as string, Date.now())) as string[];
      } catch (e) {
        this.refused(ws, e);
        return;
      }
      if (frame.t === 'ops' || frame.t === 'caught') this.streamRefused = false;
      if (frame.t === 'welcome') {
        // changed(out) refreshes the projection before notifying local readers.
        // A replacement welcome can have just removed messages from the core.
        this.acceptWelcomeCaps(frame);
      }
      if (frame.t === 'welcome' || frame.t === 'caught') void this.reuploadAfterRestore();
      if (frame.t === 'caught' && frame.scope === this.accountScope) this.caughtAccount = true;
      this.changed(out);
      if (frame.t === 'caught') this.caughtWatch?.(frame.scope);
    };
    ws.onclose = () => {
      if (this.ws === ws) this.move('offline');
    };
  }

  /**
   * The core refused a frame of `ws` (`onFrameRecords`): nothing of it was applied, and it refuses
   * every later frame of that socket until the next connect. Close it and connect again after the
   * backoff. The hello goes through `changed`, after the saves of the pages accepted before it, so it
   * resumes from the durable cursor. Until a page is accepted again a welcome doesn't reset the
   * backoff, so a server that keeps sending what this device refuses isn't asked every second.
   */
  private refused(ws: WebSocket, e: unknown): void {
    console.warn('sync: a frame from the server was refused; connecting again', e);
    this.streamRefused = true;
    if (this.ws === ws) this.clearCaps(); // a current-socket core refusal grants nothing (D-536)
    if (this.ws === ws && (this.status === 'connecting' || this.status === 'live')) this.move('offline');
  }

  /** The grant that still belongs to this device's account and the server it is on (D-536). */
  private liveCaps(): CapabilityGrant | null {
    const g = this.capGrant;
    if (!g || !this.device || g.server !== apiBase() || g.account !== this.device.account_id) return null;
    return g;
  }

  /** The lock/fence generation of this syncing tab (0 without Web Locks, D-481). */
  private capGen(): number {
    const f = this.fence;
    return f && 'gen' in f ? f.gen : 0;
  }

  /** Tell follower tabs the capability state (D-536, D-481): only the leader broadcasts, tagged with
   * its lock generation; an empty state has empty server/account. */
  private postCaps(grant: CapabilityGrant | null): void {
    if (!this.bus || !this.leader) return;
    this.bus.postMessage({
      t: 'caps',
      gen: this.capGen(),
      server: grant?.server ?? '',
      account: grant?.account ?? '',
      caps: [...(grant?.caps ?? [])],
      readOnly: grant?.readOnly ?? null,
      stated: [...STATED_CAPS],
    } satisfies BusMessage);
  }

  /** The grant a caps bus message carries (D-536, D-481): an empty server/account is no grant. */
  private grantFromBus(m: Extract<BusMessage, { t: 'caps' }>): CapabilityGrant | null {
    if (typeof m.server !== 'string' || !m.server || typeof m.account !== 'string' || !m.account) return null;
    const caps = Array.isArray(m.caps) && m.caps.every((c: unknown) => typeof c === 'string') ? (m.caps as string[]) : [];
    const readOnly = m.readOnly === null || typeof m.readOnly === 'string' ? m.readOnly : 'invalid';
    const stated = Array.isArray(m.stated) ? m.stated : STATED_BEFORE_IT_WAS_SAID;
    return { server: m.server, account: m.account, caps, readOnly, stated };
  }

  /** Broadcast every accepted welcome, including empty grants and read-only changes. */
  private acceptWelcomeCaps(frame: Record<string, unknown>): void {
    const dev = this.device;
    this.capGrant = dev ? welcomeGrant(frame, apiBase(), dev.account_id) : null;
    this.postCaps(this.capGrant);
  }

  /** Drop the local grant and tell followers (leader only) with the current generation: used on a
   * fresh start, sign-out/erase, account/server adoption, a lock handoff, a new syncing generation,
   * and before the core validates a welcome from the current socket (D-536). */
  private clearCaps(): void {
    this.caughtAccount = false;
    const changed = this.capGrant !== null;
    this.capGrant = null;
    this.postCaps(null);
    if (changed) this.emit();
  }

  reconnectNow(): void {
    if (!this.leader || this.status !== 'offline') return;
    this.backoff = 1000;
    this.connect();
  }
}

export const sync = new SyncClient();
