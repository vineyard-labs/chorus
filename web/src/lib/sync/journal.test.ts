import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { forgetJournalled, JOURNAL, journalled, journalRows, LEGACY_JOURNAL } from './journal';
import type { SavedRow } from './persist';

class FakeStorage {
  [key: string]: unknown;
  getItem(k: string) { return Object.hasOwn(this, k) ? String(this[k]) : null; }
  setItem(k: string, v: string) { this[k] = String(v); }
  removeItem(k: string) { delete this[k]; }
}

let local: FakeStorage;
beforeEach(() => {
  local = new FakeStorage();
  vi.stubGlobal('localStorage', local);
});
afterEach(() => vi.unstubAllGlobals());

/** A record row as the core writes it; `json` is opaque here (a number no JavaScript number holds). */
const row = (id: string, n = 1): SavedRow => ({ id, record_format: 1, json: `{"id":"${id}","payload":{"n":${n},"wide":9007199254740993}}` });

describe('the unsaved-writes journal (version 2)', () => {
  it("keeps both tabs' rows when two tabs go away with unsaved writes, one copy per id", () => {
    journalRows('s1', 'd1', [row('a'), row('b')]);
    journalRows('s1', 'd1', [row('c'), row('a', 2)]);
    const { rows } = journalled('s1', 'd1');
    expect(rows.map((r) => r.id).sort()).toEqual(['a', 'b', 'c']);
    expect(rows.find((r) => r.id === 'a')!.json).toBe(row('a', 2).json); // the later tab's copy
    expect(rows.find((r) => r.id === 'b')!.json).toBe(row('b').json); // byte for byte
  });

  it('gives a start only the rows of the copy and device it opened', () => {
    journalRows('s1', 'd1', [row('a')]);
    journalRows('s2', 'd1', [row('b')]); // the copy after a wipe
    journalRows('s1', 'd2', [row('c')]); // another device's record of the same copy
    expect(journalled('s1', 'd1').rows.map((r) => r.id)).toEqual(['a']);
    expect(journalled('s2', 'd1').rows.map((r) => r.id)).toEqual(['b']);
    // importing one leaves the others where they are
    forgetJournalled('s1', 'd1', journalled('s1', 'd1').rows, []);
    expect(journalled('s1', 'd1').rows).toEqual([]);
    expect(journalled('s2', 'd1').rows.map((r) => r.id)).toEqual(['b']);
    expect(journalled('s1', 'd2').rows.map((r) => r.id)).toEqual(['c']);
  });

  it('clears only what was committed: a pagehide racing the import keeps its rows', () => {
    journalRows('s1', 'd1', [row('a'), row('b')]);
    const read = journalled('s1', 'd1').rows;
    // another tab goes away between the read and the commit: a new row, and a later copy of `b`
    journalRows('s1', 'd1', [row('c'), row('b', 2)]);
    forgetJournalled('s1', 'd1', read, []);
    const left = journalled('s1', 'd1').rows;
    expect(left.map((r) => r.id).sort()).toEqual(['b', 'c']);
    expect(left.find((r) => r.id === 'b')!.json).toBe(row('b', 2).json);
    forgetJournalled('s1', 'd1', left, []);
    expect(local.getItem(JOURNAL)).toBeNull();
  });

  it('sets a journal it cannot read aside instead of writing over it', () => {
    local.setItem(JOURNAL, '{not json');
    journalRows('s1', 'd1', [row('a')]);
    expect(local.getItem(`${JOURNAL}.unreadable.1`)).toBe('{not json');
    expect(journalled('s1', 'd1').rows.map((r) => r.id)).toEqual(['a']);
  });

  it('with nothing to add, leaves the journal as it is', () => {
    journalRows('s1', 'd1', []);
    expect(local.getItem(JOURNAL)).toBeNull();
  });

  it("still imports an older Chorus's journal, keeping what it cannot read as an unsigned op", () => {
    const op = { id: 'x', kind: 'message.send', payload: { text: 'hi' } };
    const claims = { id: 'y', kind: 'message.send', server_auth: { v: 1 } }; // an older Chorus never saved one
    const wrapped = row('z'); // not the older form
    local.setItem(LEGACY_JOURNAL, JSON.stringify([op, claims, wrapped, 7]));
    const { legacy } = journalled('s1', 'd1');
    expect(legacy).toEqual([op]);
    // a racing older tab adds to it meanwhile: kept, with the entries that couldn't be read
    const more = { id: 'w', kind: 'message.send', payload: {} };
    local.setItem(LEGACY_JOURNAL, JSON.stringify([op, claims, wrapped, 7, more]));
    forgetJournalled('s1', 'd1', [], legacy);
    expect(JSON.parse(local.getItem(LEGACY_JOURNAL)!)).toEqual([claims, wrapped, 7, more]);
  });
});
