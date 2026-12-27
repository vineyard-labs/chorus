// The remap sheet's batches (IDENTITY §4.11), from the fixtures Android's I3c runs too.
import { readFileSync, readdirSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { changeLine, maintainerChoices, names, opCount, settleMaintainer, problem, recordBatch, reverseBatch, TOO_BIG, withCounts, type BatchInput, type Entry } from './remap';

interface Case {
  name: string; why: string; build: 'record' | 'reverse' | 'apply_again';
  input: BatchInput & { unarchive: string[] };
  expect: { ops?: unknown[]; error?: string };
}
const root = new URL('../../../fixtures/remap_batch/', import.meta.url);
const files = readdirSync(root).filter((f) => f.endsWith('.json')).sort();

describe('the remap batches both apps write', () => {
  it('finds every file', () => expect(files).toEqual(['dates.json', 'handles.json', 'local.json', 'maintainer.json', 'modes.json', 'problems.json', 'reverse.json', 'swap.json']));
  for (const file of files)
    for (const c of (JSON.parse(readFileSync(new URL(file, root), 'utf8')) as { cases: Case[] }).cases)
      it(`${file}: ${c.name}`, () => {
        const before = structuredClone(c.input);
        const out = c.build === 'record' ? recordBatch(c.input) : { ops: reverseBatch(c.input, c.build === 'reverse') };
        expect(out, c.why).toEqual(c.expect);
        expect(c.input, 'the answers on the sheet are left alone').toEqual(before);
        if (c.build === 'record' && 'ops' in out) expect(opCount(c.input)).toBeGreaterThanOrEqual(out.ops.length);
      });
});

const entry = (id: string, from: string[], to: string[], more: Partial<Entry> = {}): Entry =>
  ({ id, from, to, mode: to.length ? 'replaced' : 'unknown', past: to.length ? 'heirs' : 'keep', counts: 'merged', handles: 'keep', ...more });

describe('the remap lines', () => {
  it('refuses more changes than one record holds', () => {
    const ids = Array.from({ length: 501 }, (_, n) => `m${n}`);
    const input = {
      members: Object.fromEntries(ids.map((id) => [id, { name: id, active: true }])), handles: {},
      draft: { scope: 'partial' as const, root: null, effective_at: 1, until_at: null, new_members: [], entries: ids.map((id) => entry(`e${id}`, [id], [])) },
    };
    expect(problem(input)).toBe(TOO_BIG);
    expect(problem({ ...input, draft: { ...input.draft, entries: input.draft.entries.slice(0, 500) } })).toBeNull();
  });

  it('names a few and counts the rest', () => {
    expect(names(['Wren'])).toBe('Wren');
    expect(names(['Wren', 'Kai', 'Moss'])).toBe('Wren, Kai and Moss');
    expect(names(['A', 'B', 'C', 'D', 'E', 'F', 'G'])).toBe('A, B, C and 4 more');
  });

  it('says a change in one line', () => {
    const say = (e: Entry) => changeLine(e, (id) => id);
    expect(say(entry('1', ['Wren', 'Kai'], ['Ember']))).toBe('Wren and Kai → Ember · Replaced by someone new');
    expect(say(entry('1', ['Wren'], ['Ember'], { mode: 'shared' }))).toBe('Wren + Ember · Partly replaced (both carry on)');
    expect(say(entry('1', ['Wren'], [], { mode: 'dormant' }))).toBe('Wren · Goes dormant');
  });

  it('counts alike every change that shares an heir, and no other', () => {
    const list = [entry('1', ['a'], ['x']), entry('2', ['b'], ['x', 'y']), entry('3', ['c'], ['y']), entry('4', ['d'], ['z']), entry('5', ['e'], [])];
    expect(withCounts(list, 'x', 'split').map((e) => e.counts)).toEqual(['split', 'split', 'split', 'merged', 'merged']);
    expect(list.every((e) => e.counts === 'merged')).toBe(true);
  });
});

describe('who may look after the chats of someone who ended (§4.5)', () => {
  const people = { wren: { name: 'Wren', active: true }, kai: { name: 'Kai', active: true }, moss: { name: 'Moss', active: true }, ember: { name: 'Ember', active: true }, old: { name: 'Old Oak', active: false } };
  const draft = (entries: Entry[], maintainer?: string | null) =>
    ({ scope: 'partial' as const, root: null, effective_at: 1, until_at: null, entries, new_members: [], ...(maintainer === undefined ? {} : { maintainer }) });
  const ends = entry('e1', ['wren'], [], { mode: 'ended' });

  it('is asked only beside an ended entry, about active members the remap does not move', () => {
    expect(maintainerChoices(draft([entry('e1', ['wren'], [])]), people)).toEqual([]);
    expect(maintainerChoices(draft([]), people)).toEqual([]);
    expect(maintainerChoices(draft([ends]), people)).toEqual(['kai', 'moss', 'ember']);
    expect(maintainerChoices(draft([ends, entry('e2', ['kai'], ['ember']), entry('e3', ['moss'], ['ember'], { mode: 'shared' })]), people)).toEqual(['ember']);
  });

  it('forgets the choice with the last ended entry, or once that member is moved or away', () => {
    expect(settleMaintainer(draft([ends], 'moss'), people)).toEqual(draft([ends], 'moss'));
    for (const d of [draft([entry('e1', ['wren'], [])], 'moss'), draft([], 'moss'), draft([ends, entry('e2', ['moss'], ['ember'])], 'moss'), draft([ends], 'old'), draft([ends], null)])
      expect(settleMaintainer(d, people)).toEqual(draft(d.entries));
    expect(settleMaintainer(draft([ends, entry('e2', ['kai'], [], { mode: 'ended' })], 'moss'), people).maintainer).toBe('moss');
  });
});
