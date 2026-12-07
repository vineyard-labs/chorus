import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { forgetJournalled, JOURNAL, journalRows, journalWaiting, keys, LEGACY_JOURNAL, storage } from './journal';
import { isLegacyRow, isSavedRow } from './persist';
import { importable, journalled as read, recover, type Host } from './recovery';

/** What client.ts hands recovery.ts (the core and IndexedDB aren't used by these tests). */
const host = { JOURNAL, LEGACY_JOURNAL, storage, keys, forgetJournalled, isSavedRow, isLegacyRow } as Host;
const journalled = (store: string, device: string) => read(host, store, device);
import type { SavedRow, StoredRow } from './persist';

/** localStorage; `during` runs inside the next write or removal (another tab, between this tab's
 * read and its write: the interleaving Web Storage does not rule out). */
class FakeStorage {
  [key: string]: unknown;
  getItem(k: string) { return Object.hasOwn(this, k) ? String(this[k]) : null; }
  setItem(k: string, v: string) { this.race(); this[k] = String(v); }
  removeItem(k: string) { this.race(); delete this[k]; }
}
interface FakeStorage { race(): void; during?: () => void }
Object.defineProperty(FakeStorage.prototype, 'race', {
  value(this: FakeStorage) {
    const f = this.during;
    delete this.during;
    f?.();
  },
});

let local: FakeStorage;
beforeEach(() => {
  local = new FakeStorage();
  vi.stubGlobal('localStorage', local);
});
afterEach(() => vi.unstubAllGlobals());

/** A record row as the core writes it; `json` is opaque here (a number no JavaScript number holds). */
const row = (id: string, n = 1): SavedRow => ({ id, record_format: 1, json: `{"id":"${id}","payload":{"n":${n},"wide":9007199254740993}}` });
const ids = (store: string, device: string) => importable(journalled(store, device).entries).rows.map((r) => r.id).sort();
const taken = (store: string, device: string) => importable(journalled(store, device).entries).taken;
const entryKeys = () => Object.keys(local).filter((k) => k.startsWith(JOURNAL));

describe('the unsaved-writes journal', () => {
  it("keeps both tabs' rows when two tabs go away with unsaved writes, one row per id", () => {
    journalRows('s1', 'd1', [row('a'), row('b')]);
    journalRows('s1', 'd1', [row('c'), row('a')]); // another tab's copy of the same write
    const rows = importable(journalled('s1', 'd1').entries).rows;
    expect(rows.map((r) => r.id).sort()).toEqual(['a', 'b', 'c']);
    expect(rows.find((r) => r.id === 'b')!.json).toBe(row('b').json); // byte for byte
    forgetJournalled(taken('s1', 'd1'));
    expect(entryKeys()).toEqual([]);
  });

  it('never picks between two different copies of one id by the clock: both stay, neither is imported (r17)', () => {
    // journal order was the wall-clock millisecond, then a random batch string: two writes in one
    // millisecond, or a clock set back, picked the earlier body, and the import removed both keys
    const now = Date.now();
    const clock = vi.spyOn(Date, 'now').mockReturnValue(now);
    journalRows('s1', 'd1', [row('a')]);
    journalRows('s1', 'd1', [row('a')]); // the same write twice in one millisecond: one row
    journalRows('s1', 'd1', [row('b', 1)]);
    journalRows('s1', 'd1', [row('b', 2)]); // tied clock
    clock.mockReturnValue(now + 5);
    journalRows('s1', 'd1', [row('c', 1)]);
    clock.mockReturnValue(now - 5_000);
    journalRows('s1', 'd1', [row('c', 2)]); // written later, under a clock set back
    const { rows } = importable(journalled('s1', 'd1').entries);
    expect(rows.map((r) => r.id)).toEqual(['a']);
    forgetJournalled(taken('s1', 'd1'));
    const left = entryKeys().map((k) => JSON.parse(local.getItem(k)!) as SavedRow);
    expect(left.map((r) => r.json).sort()).toEqual([row('b', 1), row('b', 2), row('c', 1), row('c', 2)].map((r) => r.json).sort());
  });

  it('keeps both rows when another tab journals in the middle of this tab journalling (r16 finding 2)', () => {
    journalRows('s1', 'd1', [row('a')]);
    // tab B goes away while tab A is writing: under one shared key, the last write dropped the other's
    local.during = () => journalRows('s1', 'd1', [row('b')]);
    journalRows('s1', 'd1', [row('c')]);
    expect(ids('s1', 'd1')).toEqual(['a', 'b', 'c']);
  });

  it('keeps what another tab journals in the middle of the import clearing it (r16 finding 2)', () => {
    journalRows('s1', 'd1', [row('a'), row('b')]);
    const read = journalled('s1', 'd1').entries;
    // another tab goes away between the read and the clearing, and while it clears: a new row, and
    // a later copy of `b`
    journalRows('s1', 'd1', [row('c')]);
    local.during = () => journalRows('s1', 'd1', [row('b', 2)]);
    forgetJournalled(importable(read).taken);
    const left = journalled('s1', 'd1').entries.map((e) => e.row);
    expect(left.map((r) => r.id).sort()).toEqual(['b', 'c']);
    expect(left.find((r) => r.id === 'b')!.json).toBe(row('b', 2).json);
    forgetJournalled(taken('s1', 'd1'));
    expect(entryKeys()).toEqual([]);
  });

  it('gives a start only the rows of the copy and device it opened', () => {
    journalRows('s1', 'd1', [row('a')]);
    journalRows('s2', 'd1', [row('b')]); // the copy after a wipe
    journalRows('s1', 'd2', [row('c')]); // another device's record of the same copy
    expect(ids('s1', 'd1')).toEqual(['a']);
    expect(ids('s2', 'd1')).toEqual(['b']);
    // importing one leaves the others where they are
    forgetJournalled(taken('s1', 'd1'));
    expect(ids('s1', 'd1')).toEqual([]);
    expect(ids('s2', 'd1')).toEqual(['b']);
    expect(ids('s1', 'd2')).toEqual(['c']);
  });

  it('keeps an entry it cannot read as it is, beside the ones it can (r16 medium)', () => {
    journalRows('s1', 'd1', [row('a')]);
    const odd = `${JOURNAL}${JSON.stringify(['s1', 'd1', 'x', 1, 'b'])}`;
    local.setItem(odd, '{"id":"x","record_format":2,"json":"{}"}'); // a format this code doesn't know
    local.setItem(`${JOURNAL}not json`, 'kept');
    expect(ids('s1', 'd1')).toEqual(['a']);
    forgetJournalled(taken('s1', 'd1'));
    expect(local.getItem(odd)).toBe('{"id":"x","record_format":2,"json":"{}"}');
    expect(local.getItem(`${JOURNAL}not json`)).toBe('kept');
  });

  it('with nothing to add, writes nothing', () => {
    journalRows('s1', 'd1', []);
    expect(entryKeys()).toEqual([]);
  });

  it("reads an older Chorus's journal and never writes it: an older tab still open may be writing it (r17 H2)", () => {
    const op = { id: 'x', kind: 'message.send', payload: { text: 'hi' } };
    const claims = { id: 'y', kind: 'message.send', server_auth: { v: 1 } }; // an older Chorus never saved one
    const wrapped = row('z'); // not the older form
    local.setItem(LEGACY_JOURNAL, JSON.stringify([op, claims, wrapped, 7]));
    const writes = vi.spyOn(local, 'setItem');
    const removes = vi.spyOn(local, 'removeItem');
    const { legacy } = journalled('s1', 'd1');
    expect(legacy).toEqual([op]);
    // the older tab appends its only copy of an edit right after this tab's read of the older journal
    const more = { id: 'w', kind: 'message.send', payload: {} };
    local[LEGACY_JOURNAL] = JSON.stringify([op, claims, wrapped, 7, more]);
    journalRows('s1', 'd1', [row('a')]);
    forgetJournalled(taken('s1', 'd1'));
    expect([...writes.mock.calls, ...removes.mock.calls].filter(([k]) => k === LEGACY_JOURNAL)).toEqual([]);
    expect(JSON.parse(local.getItem(LEGACY_JOURNAL)!)).toEqual([op, claims, wrapped, 7, more]);
  });

  it('tells a start whether there is anything to read back (recovery.ts is fetched only then)', () => {
    expect(journalWaiting()).toBe(false);
    local.setItem('chorus.theme', 'dark');
    expect(journalWaiting()).toBe(false);
    local.setItem(LEGACY_JOURNAL, '[]');
    expect(journalWaiting()).toBe(true);
    local.removeItem(LEGACY_JOURNAL);
    journalRows('s9', 'd9', [row('a')]); // another copy's entry: recovery reads and keeps it
    expect(journalWaiting()).toBe(true);
  });

  it('says which rows localStorage could not take (r18)', () => {
    const set = local.setItem.bind(local);
    vi.spyOn(local, 'setItem').mockImplementation((k: string, v: string) => {
      if (v.includes('"b"')) throw Object.assign(new Error('full'), { name: 'QuotaExceededError' });
      set(k, v);
    });
    const { written, failed } = journalRows('s1', 'd1', [row('a'), row('b')]);
    expect(written.map((e) => [e.row.id, local.getItem(e.key)])).toEqual([['a', JSON.stringify(row('a'))]]);
    expect(failed.map((r) => r.id)).toEqual(['b']);
    vi.stubGlobal('localStorage', undefined); // none at all (some private modes)
    expect(journalRows('s1', 'd1', [row('c')]).failed.map((r) => r.id)).toEqual(['c']);
  });
});

describe('one decision per id over every source a start has (r18)', () => {
  const op = (id: string, text: string) => ({ id, kind: 'member.create', payload: { name: text } });
  const entriesOf = (...rows: SavedRow[]) => {
    for (const r of rows) journalRows('s1', 'd1', [r]);
    return journalled('s1', 'd1').entries;
  };
  beforeEach(() => { vi.spyOn(console, 'warn').mockImplementation(() => {}); });
  afterEach(() => vi.restoreAllMocks());

  it('a body in each journal shape: neither is put, no key goes, no id is recorded', () => {
    const entries = entriesOf(row('p', 1));
    const r = recover(entries, [op('p', 'Ada')], new Map(), new Set());
    expect(r).toEqual({ puts: [], consumed: [], taken: [] });
  });

  it('two bodies in the older journal: neither is put, the id is not recorded', () => {
    const r = recover([], [op('p', 'Ada'), op('p', 'Ada B')], new Map(), new Set());
    expect(r).toEqual({ puts: [], consumed: [], taken: [] });
  });

  it('one body, however many copies: put where nothing is stored, its keys go, the older id is recorded', () => {
    const entries = entriesOf(row('a'), row('a'));
    const r = recover(entries, [op('b', 'Bo'), op('b', 'Bo')], new Map(), new Set());
    expect(r.puts).toEqual([row('a'), op('b', 'Bo')]);
    expect(r.taken.map((e) => e.key).sort()).toEqual(entries.map((e) => e.key).sort());
    expect(r.consumed).toEqual(['b']);
  });

  it('a stored row: nothing is put over it, and the journal copies of it go', () => {
    const entries = entriesOf(row('a'));
    const r = recover(entries, [op('b', 'Bo')], new Map<string, StoredRow>([['a', row('a')], ['b', row('b')]]), new Set());
    expect(r.puts).toEqual([]);
    expect(r.taken.map((e) => e.row.id)).toEqual(['a']);
    expect(r.consumed).toEqual(['b']);
  });

  it('a stored row with another body under the id: the journal keys stay, nothing is put (r19)', () => {
    // a PluralKit member imported again before this start read the journal back: the id is stored,
    // with the new import's fields; the journal holds the only copy of the first import's
    const entries = entriesOf(row('a', 1));
    const r = recover(entries, [], new Map([['a', row('a', 2)]]), new Set());
    expect(r).toEqual({ puts: [], consumed: [], taken: [] });
    expect(vi.mocked(console.warn)).toHaveBeenCalledWith(expect.stringContaining('two different copies'));
  });

  it('the older journal against a stored row: compared with an older-form row, taken by a record row (r19)', () => {
    const differs = recover([], [op('b', 'Bo')], new Map([['b', op('b', 'Bo B')]]), new Set());
    expect(differs).toEqual({ puts: [], consumed: [], taken: [] });
    const same = recover([], [op('b', 'Bo')], new Map([['b', op('b', 'Bo')]]), new Set());
    expect(same).toEqual({ puts: [], consumed: ['b'], taken: [] });
    // a record row and an op object can't be compared: the id is recorded, as before, so a row sent
    // and removed later never comes back from the older journal
    const rewritten = recover([], [op('b', 'Bo')], new Map([['b', row('b')]]), new Set());
    expect(rewritten).toEqual({ puts: [], consumed: ['b'], taken: [] });
  });

  it('an older-journal id a start already took is no source: the journal body goes in alone', () => {
    const entries = entriesOf(row('p', 1));
    const r = recover(entries, [op('p', 'Ada')], new Map(), new Set(['p']));
    expect(r.puts).toEqual([row('p', 1)]);
    expect(r.taken.map((e) => e.row.id)).toEqual(['p']);
    expect(r.consumed).toEqual([]);
  });
});
