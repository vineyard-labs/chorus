// The unsaved-writes journal (CI1, D-488 phase 2C). Where rows this device wrote itself wait when the
// page goes away before IndexedDB has them: `pagehide` allows only synchronous work, and localStorage
// is synchronous. The tabs of a browser share it, and the next start puts what it holds into
// IndexedDB (only where no copy is stored) before anything is read.
//
// Version 2 holds record rows only, and only rows the core named as this device's own unsent writes
// (`local_ids`): never another device's copy, a server copy, or a receipt-bearing record. It is kept
// per copy of the database (`store`, renewed by a wipe) and device, so a start imports only what was
// written into the copy it opened. The older journal (an array of every dirty op, written by an older
// Chorus) is still imported, as before, only where no copy is stored; an entry it cannot read as an
// unsigned op stays where it is. Either is cleared only of what was committed, so a pagehide that
// races the import keeps what it added.
import { isLegacyRow, isSavedRow, type LegacyRow, type SavedRow } from './persist';

export const JOURNAL = 'chorus-unsaved-records';
export const LEGACY_JOURNAL = 'chorus-unsaved-ops';

interface Group {
  store: string;
  device: string;
  rows: SavedRow[];
}
interface Journal {
  v: 2;
  groups: Group[];
}

const storage = (): Storage | null => {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
};

/** The journal text, read; null when it can't be read as version 2 (kept aside, never overwritten). */
function parse(text: string | null): Journal | null {
  if (text === null) return { v: 2, groups: [] };
  try {
    const j = JSON.parse(text) as Journal;
    if (j?.v !== 2 || !Array.isArray(j.groups)) return null;
    const groups = j.groups.filter((g) => g && typeof g.store === 'string' && typeof g.device === 'string' && Array.isArray(g.rows));
    return { v: 2, groups: groups.map((g) => ({ store: g.store, device: g.device, rows: g.rows.filter(isSavedRow) })) };
  } catch {
    return null;
  }
}

/** A journal this code can't read is moved to a key of its own (never lost), and a new one begun. */
function setAside(s: Storage, text: string): void {
  for (let n = 1; n < 100; n++) {
    const key = `${JOURNAL}.unreadable.${n}`;
    if (s.getItem(key) === null) {
      s.setItem(key, text);
      return;
    }
  }
}

function write(s: Storage, j: Journal): void {
  const groups = j.groups.filter((g) => g.rows.length);
  if (groups.length) s.setItem(JOURNAL, JSON.stringify({ v: 2, groups } satisfies Journal));
  else s.removeItem(JOURNAL);
}

/** Add `rows` (this device's own unsent writes, in the copy `store`) to what is journalled: by id,
 * these copies winning. With nothing to add, the journal stays as it is. */
export function journalRows(store: string, device: string, rows: SavedRow[]): void {
  const s = storage();
  if (!s || !rows.length) return;
  try {
    const text = s.getItem(JOURNAL);
    let j = parse(text);
    if (!j) {
      setAside(s, text!);
      j = { v: 2, groups: [] };
    }
    let g = j.groups.find((x) => x.store === store && x.device === device);
    if (!g) j.groups.push((g = { store, device, rows: [] }));
    const byId = new Map(g.rows.map((r) => [r.id, r]));
    for (const r of rows) byId.set(r.id, r);
    g.rows = [...byId.values()];
    write(s, j);
  } catch {
    // no localStorage (private mode, full): IndexedDB's own write may still land
  }
}

/** What the journals hold for the copy `store` of device `device`: its record rows, and the older
 * journal's entries that read as unsigned ops (any other entry stays in the older journal). */
export function journalled(store: string, device: string): { rows: SavedRow[]; legacy: LegacyRow[] } {
  const s = storage();
  if (!s) return { rows: [], legacy: [] };
  let rows: SavedRow[] = [];
  let legacy: LegacyRow[] = [];
  try {
    rows = parse(s.getItem(JOURNAL))?.groups.find((g) => g.store === store && g.device === device)?.rows ?? [];
  } catch { /* nothing readable */ }
  try {
    const old: unknown = JSON.parse(s.getItem(LEGACY_JOURNAL) ?? '[]');
    if (Array.isArray(old)) legacy = old.filter(isLegacyRow);
  } catch { /* an unreadable older journal stays as it is */ }
  return { rows, legacy };
}

/** Clear the journals of what was committed (`rows`, `legacy`): an entry goes only while it is still
 * the very copy that was committed, so what another tab journalled meanwhile stays. */
export function forgetJournalled(store: string, device: string, rows: SavedRow[], legacy: LegacyRow[]): void {
  const s = storage();
  if (!s) return;
  try {
    const j = rows.length ? parse(s.getItem(JOURNAL)) : null;
    const g = j?.groups.find((x) => x.store === store && x.device === device);
    if (j && g) {
      const done = new Map(rows.map((r) => [r.id, r.json]));
      g.rows = g.rows.filter((r) => done.get(r.id) !== r.json);
      write(s, j);
    }
  } catch { /* kept: importing it again is harmless (never over a stored copy) */ }
  try {
    if (!legacy.length) return;
    const old: unknown = JSON.parse(s.getItem(LEGACY_JOURNAL) ?? '[]');
    if (!Array.isArray(old)) return;
    const done = new Set(legacy.map((o) => JSON.stringify(o)));
    const left = old.filter((o) => !done.has(JSON.stringify(o)));
    if (left.length) s.setItem(LEGACY_JOURNAL, JSON.stringify(left));
    else s.removeItem(LEGACY_JOURNAL);
  } catch { /* kept, as above */ }
}
