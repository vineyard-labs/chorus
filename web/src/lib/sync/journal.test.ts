import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { forgetJournalled, importable, JOURNAL, journalled, journalRows, LEGACY_JOURNAL } from './journal';
import type { SavedRow } from './persist';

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
});
