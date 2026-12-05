// The unsaved-writes journal (CI1, D-488 phase 2C). Where rows this device wrote itself wait when the
// page goes away before IndexedDB has them: `pagehide` allows only synchronous work, and localStorage
// is synchronous. The tabs of a browser share it, and the next start puts what it holds into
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
// are, and the start says so (refuse, don't guess; r17).
//
// The older journal (one key, an array of every dirty op, written by an older Chorus) is read, never
// written: an older tab still open through the upgrade may append its only copy of an edit to it at
// any moment, and no check before a rewrite or removal closes that window (r17 H2). The core picks
// out the entries that are this device's own unsent writes (`legacyJournalOwn`), and those are
// imported once: the ids taken are recorded in IndexedDB in the same transaction as the rows
// (`importJournalled`), so a row imported once and removed later (sent and gone, a cancel, a lost
// scope) never comes back from it. Server copies are never imported (r16 finding 1).
import { isLegacyRow, isSavedRow, type LegacyRow, type SavedRow } from './persist';

/** The prefix of every journal entry's key. */
export const JOURNAL = 'chorus-unsaved-record:';
export const LEGACY_JOURNAL = 'chorus-unsaved-ops';

/** A journal entry read back: its key (removed once the row is committed), and its row. */
export interface Entry {
  key: string;
  row: SavedRow;
}

const storage = (): Storage | null => {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
};

function keys(s: Storage): string[] {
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

/** Journal `rows` (this device's own unsent writes, in the copy `store`): each a key of its own. */
export function journalRows(store: string, device: string, rows: SavedRow[]): void {
  const s = storage();
  if (!s || !rows.length) return;
  const at = Date.now();
  const batch = batchId();
  for (const r of rows) {
    try {
      s.setItem(JOURNAL + JSON.stringify([store, device, r.id, at, batch]), JSON.stringify(r));
    } catch {
      // no localStorage (private mode, full): IndexedDB's own write may still land
    }
  }
}

/** One key, read: an entry of `store` and `device`, or null (another copy's, or one this code can't
 * read, which stays where it is). */
function entryOf(s: Storage, key: string, store: string, device: string): Entry | null {
  try {
    const k: unknown = JSON.parse(key.slice(JOURNAL.length));
    if (!Array.isArray(k) || k.length !== 5 || k[0] !== store || k[1] !== device) return null;
    const [, , id, at, batch] = k as [string, string, unknown, unknown, unknown];
    if (typeof id !== 'string' || typeof at !== 'number' || typeof batch !== 'string') return null;
    const row: unknown = JSON.parse(s.getItem(key) ?? 'null');
    if (!isSavedRow(row) || row.id !== id) return null;
    return { key, row };
  } catch {
    return null;
  }
}

/** What the journals hold for the copy `store` of device `device`: its entries, and the older
 * journal's entries that read as unsigned ops (the core then picks this device's own among them). */
export function journalled(store: string, device: string): { entries: Entry[]; legacy: LegacyRow[] } {
  const s = storage();
  if (!s) return { entries: [], legacy: [] };
  const entries: Entry[] = [];
  let unreadable = 0;
  try {
    for (const key of keys(s)) {
      if (!key.startsWith(JOURNAL)) continue;
      const e = entryOf(s, key, store, device);
      if (e) entries.push(e);
      else if (!isOtherCopy(key, store, device)) unreadable++;
    }
  } catch { /* nothing readable */ }
  if (unreadable) console.warn(`${unreadable} journal entries this code can't read are kept as they are`);
  let legacy: LegacyRow[] = [];
  try {
    const old: unknown = JSON.parse(s.getItem(LEGACY_JOURNAL) ?? '[]');
    if (Array.isArray(old)) legacy = old.filter(isLegacyRow);
  } catch { /* an unreadable older journal stays as it is */ }
  return { entries, legacy };
}

function isOtherCopy(key: string, store: string, device: string): boolean {
  try {
    const k: unknown = JSON.parse(key.slice(JOURNAL.length));
    return Array.isArray(k) && k.length === 5 && typeof k[0] === 'string' && typeof k[1] === 'string' && (k[0] !== store || k[1] !== device);
  } catch {
    return false;
  }
}

/** What a start imports from `entries`: one row per id (`rows`), and the entries that go once those
 * are committed (`taken`: every copy of an imported id). An id journalled with two different bodies
 * is in neither: its entries stay as they are (see the head of this file). */
export function importable(entries: Entry[]): { rows: SavedRow[]; taken: Entry[] } {
  const byId = new Map<string, Entry[]>();
  for (const e of entries) {
    const of = byId.get(e.row.id);
    if (of) of.push(e);
    else byId.set(e.row.id, [e]);
  }
  const rows: SavedRow[] = [];
  const taken: Entry[] = [];
  let conflicting = 0;
  for (const of of byId.values()) {
    if (of.some((e) => e.row.json !== of[0].row.json)) {
      conflicting++;
      continue;
    }
    rows.push(of[0].row);
    taken.push(...of);
  }
  if (conflicting) console.warn(`${conflicting} journalled ids hold two different copies: kept as they are, not imported`);
  return { rows, taken };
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
