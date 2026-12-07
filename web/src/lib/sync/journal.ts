// The unsaved-writes journal (CI1, D-488 phase 2C). Where rows this device wrote itself wait until
// IndexedDB has them: `pagehide` allows only synchronous work, and localStorage is synchronous. A row
// is journalled when it is made and its entry goes when its save commits (r18): a row localStorage
// can't take is then known while the person is still here, and the client shows it as at risk. The tabs of a browser share it, and the next start puts what it holds into
// IndexedDB (only where no copy is stored) before anything is read.
//
// Every entry is a key of its own, written once and never rewritten: `chorus-unsaved-record:` and
// `[store, device, id, at, batch]` as JSON, holding one record row. Web Storage gives no read,
// modify and write across windows (HTML Standard §12.1), so a journal kept under one shared key lost a row
// whenever two tabs added to it, or one cleared it, at the same time (r16 finding 2); a key written
// once can't be. It holds only rows the core named as this device's own unsent writes (`local_ids`):
// never another device's copy, a server copy or a receipt-bearing record. It is kept per copy of the
// database (`store`, renewed by a wipe) and device, so a start imports only what was written into the
// copy it opened, and removes only the very keys it imported. An entry it can't read stays as it is.
//
// Entries of one id are copies of one write: an authored row is a fresh id whose body is never
// rewritten (the core's `add_local`; adopting a known id is skipped), so the same body twice is one
// row. Two different bodies under one id can't be ordered (`at` is the wall clock: it ties within a
// millisecond and goes back when the clock is set back): neither is imported, both stay where they
// are, and the start says so (refuse, don't guess; r17). The rule covers both journals at once
// (`recover`, r18): two imports of one PluralKit member derive one id with two bodies.
//
// The older journal (one key, an array of every dirty op, written by an older Chorus) is read, never
// written: an older tab still open through the upgrade may append its only copy of an edit to it at
// any moment, and no check before a rewrite or removal closes that window (r17 H2). The core picks
// out the entries that are this device's own unsent writes (`legacyJournalOwn`), and those are
// imported once: the ids taken are recorded in IndexedDB in the same transaction as the rows
// (`importJournalled`), so a row imported once and removed later (sent and gone, a cancel, a lost
// scope) never comes back from it. Server copies are never imported (r16 finding 1).
//
// Reading the journals back at a start (`journalled`, `recover`, `restoreUnsaved`) is in
// recovery.ts, fetched only when a start finds a journal key (`journalWaiting`): it is kept out of
// the script that opens the app (SPEC §9). Nothing opens until it has run: a start whose reading
// back fails waits for the person's Retry (`SyncClient.start`, r19).
import type { SavedRow } from './persist';

/** The prefix of every journal entry's key. */
export const JOURNAL = 'chorus-unsaved-record:';
export const LEGACY_JOURNAL = 'chorus-unsaved-ops';

/** A journal entry read back: its key (removed once the row is committed), and its row. */
export interface Entry {
  key: string;
  row: SavedRow;
}

export const storage = (): Storage | null => {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
};

export function keys(s: Storage): string[] {
  if (typeof s.key === 'function' && typeof s.length === 'number') {
    const out: string[] = [];
    for (let i = 0; i < s.length; i++) {
      const k = s.key(i);
      if (k !== null) out.push(k);
    }
    return out;
  }
  return Object.keys(s);
}

function batchId(): string {
  try {
    return [...crypto.getRandomValues(new Uint8Array(8))].map((b) => b.toString(16).padStart(2, '0')).join('');
  } catch {
    return Math.random().toString(16).slice(2);
  }
}

/** Journal `rows` (this device's own unsent writes, in the copy `store`): each a key of its own.
 * Returns the entries written, and the rows localStorage could not take (none there, or full): for
 * those, only IndexedDB's own write, if it lands, keeps them (the client says so, r18). */
export function journalRows(store: string, device: string, rows: SavedRow[]): { written: Entry[]; failed: SavedRow[] } {
  const s = storage();
  if (!rows.length) return { written: [], failed: [] };
  if (!s) return { written: [], failed: [...rows] };
  const at = Date.now();
  const batch = batchId();
  const written: Entry[] = [];
  const failed: SavedRow[] = [];
  for (const r of rows) {
    const key = JOURNAL + JSON.stringify([store, device, r.id, at, batch]);
    try {
      s.setItem(key, JSON.stringify(r));
      written.push({ key, row: r });
    } catch {
      failed.push(r); // private mode, or full
    }
  }
  return { written, failed };
}

/** Whether a start has anything to read back: a key of either journal in localStorage. When it
 * can't tell, it says yes (the reading copes with what it finds). */
export function journalWaiting(): boolean {
  const s = storage();
  if (!s) return false;
  try {
    return keys(s).some((k) => k.startsWith(JOURNAL) || k === LEGACY_JOURNAL);
  } catch {
    return true;
  }
}

/** Clear the journal of what was committed: exactly the keys of `entries` (each written once, so
 * what another tab journalled meanwhile is under keys of its own). The older journal is never
 * written (see the head of this file). */
export function forgetJournalled(entries: Entry[]): void {
  const s = storage();
  if (!s) return;
  for (const e of entries) {
    try { s.removeItem(e.key); } catch { /* kept: importing it again is harmless (never over a stored copy) */ }
  }
}
