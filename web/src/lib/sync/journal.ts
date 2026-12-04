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
// The older journal (one key, an array of every dirty op, written by an older Chorus) is still read:
// the core picks out the entries that are this device's own unsent writes (`legacyJournalOwn`), and
// only those are imported, and then cleared from it. Server copies stay in it (r16 finding 1).
import { isLegacyRow, isSavedRow, type LegacyRow, type SavedRow } from './persist';

/** The prefix of every journal entry's key. */
export const JOURNAL = 'chorus-unsaved-record:';
export const LEGACY_JOURNAL = 'chorus-unsaved-ops';

/** A journal entry read back: its key (removed once the row is committed), and its row. */
export interface Entry {
  key: string;
  row: SavedRow;
  /** when it was journalled, then its batch: the later copy of an id wins */
  order: [number, string];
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
    return { key, row, order: [at, batch] };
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

/** The rows to import from `entries`: one per id, the latest journalled. */
export function latestRows(entries: Entry[]): SavedRow[] {
  const byId = new Map<string, Entry>();
  for (const e of entries) {
    const had = byId.get(e.row.id);
    if (!had || e.order[0] > had.order[0] || (e.order[0] === had.order[0] && e.order[1] > had.order[1])) byId.set(e.row.id, e);
  }
  return [...byId.values()].map((e) => e.row);
}

/** Clear the journals of what was committed: exactly the keys of `entries` (each written once, so
 * what another tab journalled meanwhile is under keys of its own), and `legacy` from the older
 * journal (re-read right before it is rewritten; an older tab still open may write it). */
export function forgetJournalled(entries: Entry[], legacy: LegacyRow[]): void {
  const s = storage();
  if (!s) return;
  for (const e of entries) {
    try { s.removeItem(e.key); } catch { /* kept: importing it again is harmless (never over a stored copy) */ }
  }
  if (!legacy.length) return;
  const done = new Set(legacy.map((o) => JSON.stringify(o)));
  for (let tries = 0; tries < 3; tries++) {
    try {
      const text = s.getItem(LEGACY_JOURNAL);
      const old: unknown = JSON.parse(text ?? '[]');
      if (!Array.isArray(old)) return;
      const left = old.filter((o) => !done.has(JSON.stringify(o)));
      if (s.getItem(LEGACY_JOURNAL) !== text) continue; // written meanwhile: read it again
      if (left.length) s.setItem(LEGACY_JOURNAL, JSON.stringify(left));
      else s.removeItem(LEGACY_JOURNAL);
      return;
    } catch {
      return; // kept, as above
    }
  }
}
