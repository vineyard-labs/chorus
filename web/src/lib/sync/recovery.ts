// Reading the journals back at a start (journal.ts says what they hold and why), fetched only when
// one holds something (`journalWaiting`), so it stays out of the script that opens the app
// (SPEC §9). It imports types only: what it needs of the modules that open the app comes in as
// `Host`. A value imported here makes the bundler move those modules into a chunk of their own,
// which grew the opening script by more than this file saves (r18 gate).
import type { legacyJournalOwn } from '../core/pkg/chorus_wasm.js';
import type { Entry, forgetJournalled, keys, storage } from './journal';
import type { Fence, importJournalled, isLegacyRow, isSavedRow, LegacyRow, Recovery, SavedRow, StoredRow } from './persist';

/** What reading back uses of the modules that open the app (journal.ts, persist.ts, the core). */
export interface Host {
  JOURNAL: string;
  LEGACY_JOURNAL: string;
  storage: typeof storage;
  keys: typeof keys;
  forgetJournalled: typeof forgetJournalled;
  isSavedRow: typeof isSavedRow;
  isLegacyRow: typeof isLegacyRow;
  importJournalled: typeof importJournalled;
  legacyJournalOwn: typeof legacyJournalOwn;
}

/** One key, read: an entry of `store` and `device`, or null (another copy's, or one this code can't
 * read, which stays where it is). */
function entryOf(h: Host, s: Storage, key: string, store: string, device: string): Entry | null {
  try {
    const k: unknown = JSON.parse(key.slice(h.JOURNAL.length));
    if (!Array.isArray(k) || k.length !== 5 || k[0] !== store || k[1] !== device) return null;
    const [, , id, at, batch] = k as [string, string, unknown, unknown, unknown];
    if (typeof id !== 'string' || typeof at !== 'number' || typeof batch !== 'string') return null;
    const row: unknown = JSON.parse(s.getItem(key) ?? 'null');
    if (!h.isSavedRow(row) || row.id !== id) return null;
    return { key, row };
  } catch {
    return null;
  }
}

/** What the journals hold for the copy `store` of device `device`: its entries, and the older
 * journal's entries that read as unsigned ops (the core then picks this device's own among them). */
export function journalled(h: Host, store: string, device: string): { entries: Entry[]; legacy: LegacyRow[] } {
  const s = h.storage();
  if (!s) return { entries: [], legacy: [] };
  const entries: Entry[] = [];
  let unreadable = 0;
  try {
    for (const key of h.keys(s)) {
      if (!key.startsWith(h.JOURNAL)) continue;
      const e = entryOf(h, s, key, store, device);
      if (e) entries.push(e);
      else if (!isOtherCopy(h, key, store, device)) unreadable++;
    }
  } catch { /* nothing readable */ }
  if (unreadable) console.warn(`${unreadable} journal entries this code can't read are kept as they are`);
  let legacy: LegacyRow[] = [];
  try {
    const old: unknown = JSON.parse(s.getItem(h.LEGACY_JOURNAL) ?? '[]');
    if (Array.isArray(old)) legacy = old.filter(h.isLegacyRow);
  } catch { /* an unreadable older journal stays as it is */ }
  return { entries, legacy };
}

function isOtherCopy(h: Host, key: string, store: string, device: string): boolean {
  try {
    const k: unknown = JSON.parse(key.slice(h.JOURNAL.length));
    return Array.isArray(k) && k.length === 5 && typeof k[0] === 'string' && typeof k[1] === 'string' && (k[0] !== store || k[1] !== device);
  } catch {
    return false;
  }
}

/** What a start puts back, decided once per id over every source it has for that id (r18): the
 * stored row (`stored`: the row IndexedDB holds, by id), the journal's `entries`, and the older
 * journal's entries the core read as this device's own (`legacy`) that no start took yet (`imported`).
 * - One body, however many copies: put where no row is stored, never over one; its journal keys go
 *   once the transaction commits (`taken`), and an older-journal id is recorded (`consumed`).
 * - A stored row is a body too, for the journal's entries (r19): a key goes only when the stored row
 *   is that very body. A stored row with another body under the id (a PluralKit member imported
 *   again before this start read the journal back) is a conflict: nothing is put, the keys stay, and
 *   the start says so. The older journal's entries are compared only with an older-form stored row
 *   (a record row and an op object can't be compared): a stored record row takes the id, as before,
 *   since recording it is what keeps a row sent and removed later from coming back.
 * - Two different bodies, in one journal or across the two: neither is put, no key goes, no id is
 *   recorded; they stay where they are, and the start says so. A body of the older journal (an op
 *   object) and one of the journal (the core's text) are never read as the same body: they can't be
 *   compared byte for byte. Two imports of one PluralKit member make one id with two bodies
 *   (`import.rs` derives the id; each import has its own clock), so this is not hypothetical.
 * Refuse, don't merge: nothing is lost, and nothing is picked. */
export function recover(entries: Entry[], legacy: LegacyRow[], stored: ReadonlyMap<string, StoredRow>, imported: ReadonlySet<string>): Recovery & { taken: Entry[] } {
  const byId = new Map<string, { current: Entry[]; older: LegacyRow[] }>();
  const of = (id: string) => {
    let g = byId.get(id);
    if (!g) byId.set(id, (g = { current: [], older: [] }));
    return g;
  };
  for (const e of entries) of(e.row.id).current.push(e);
  for (const o of legacy) if (!imported.has(o.id)) of(o.id).older.push(o);
  const puts: Recovery['puts'] = [];
  const consumed: string[] = [];
  const taken: Entry[] = [];
  let conflicting = 0;
  for (const [id, { current, older }] of byId) {
    const bodies = new Set([...current.map((e) => `r:${e.row.json}`), ...older.map((o) => `o:${JSON.stringify(o)}`)]);
    const have = stored.get(id);
    // the stored row counts where it can be compared: always for the journal's entries, and for the
    // older journal's only when it is an older-form row too
    if (have && (current.length || !isRecordRow(have))) bodies.add(bodyOf(have));
    if (bodies.size > 1) {
      conflicting++;
      continue;
    }
    if (!have) puts.push(current[0]?.row ?? older[0]);
    taken.push(...current);
    if (older.length) consumed.push(id);
  }
  if (conflicting) console.warn(`${conflicting} journalled ids hold two different copies: kept as they are, not imported`);
  return { puts, consumed, taken };
}

const isRecordRow = (r: StoredRow): r is SavedRow => r.record_format === 1 && typeof r.json === 'string';
const bodyOf = (r: StoredRow): string => (isRecordRow(r) ? `r:${r.json}` : `o:${JSON.stringify(r)}`);

/** `recover` over the journal alone, for an empty database: one row per id (`rows`), and the entries
 * that go once those are committed (`taken`). */
export function importable(entries: Entry[]): { rows: SavedRow[]; taken: Entry[] } {
  const { puts, taken } = recover(entries, [], new Map(), new Set());
  return { rows: puts as SavedRow[], taken };
}

/** Put what the journals hold for this copy and device into IndexedDB before anything is read: only
 * where no copy is stored (`fence`: the client's `own-ops`), then clear the journal of exactly what was committed. Rows
 * only: the core puts this device's unconfirmed writes back in the outbox when it opens
 * (relist_unsent), against the saved metadata. One decision per id over every source (`recover`,
 * inside the transaction, after every read): an id with two different bodies, in one journal or
 * across both, is not imported and nothing of it is cleared (r17, r18). Of the older journal, only
 * what the core reads as this device's own unsent write (`node`: its clock's node) is imported, once
 * (`importJournalled` records it); the rest is server history, never stored as a saved row (r16
 * finding 1). The older journal itself is never written (r17 H2). */
export async function restoreUnsaved(h: Host, store: string, device: string, node: number, fence: Fence): Promise<void> {
  const { entries, legacy: candidates } = journalled(h, store, device);
  let legacy: LegacyRow[] = [];
  if (candidates.length) {
    try {
      const own = JSON.parse(h.legacyJournalOwn(node, JSON.stringify(candidates))) as number[];
      legacy = own.map((i) => candidates[i]);
    } catch (e) {
      console.warn('the older journal is kept as it is: the core could not read it', e);
    }
  }
  if (!entries.length && !legacy.length) return;
  const ids = [...new Set([...entries.map((e) => e.row.id), ...legacy.map((o) => o.id)])];
  const decided: { taken: Entry[] } = { taken: [] };
  await h.importJournalled(ids, (stored, imported) => {
    const r = recover(entries, legacy, stored, imported);
    decided.taken = r.taken;
    return r;
  }, fence);
  h.forgetJournalled(decided.taken);
}
