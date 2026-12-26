import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { andNames, authorIds, authorText, lineageOf, mentionReads, privateWith, recordedAs, type Lineage } from './lineage';
import { quoteRead, quoteView } from './post-threads';
import type { PostRow } from './posts';
import { accountOps, DAY, DEC1, ME, nameOf, NOW, remapId, who, type Op, type RemapShape } from './testing/lineage-fixture';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

const { wren, ember, ash, kit, moss, kai } = who;
/** This device's replica of the fixture's account, and what it projects. */
const replicaOf = (remaps: RemapShape[], more: Op[] = []) => { const r = new WebReplica('fixture', 1); r.absorb(accountOps(remaps, more), '[]'); return r; };
const projected = (remaps: RemapShape[], more: Op[] = []) => JSON.parse(replicaOf(remaps, more).projection()) as Projection;
const BEFORE = DEC1 - DAY;
const AFTER = DEC1 + DAY;
const bind = (remaps: RemapShape[], now = NOW) => lineageOf(projected(remaps), ME, now)!;
/** An author line as it is read: the names, then the note. */
const line = (l: Lineage | null, authors: string[], at: number, account: string | undefined = ME) => {
  const row = { account_id: account, authors, occurred_at: at };
  const by = l?.byline(row);
  return [authorText(l, row, nameOf), by ? recordedAs(by, nameOf) : null];
};

describe('whose a record is (§4.2 Record)', () => {
  it('an account with no remaps, or only reversed ones, has nothing to read', () => {
    const ask = vi.spyOn(core, 'lineageResolveMany');
    expect(lineageOf(projected([]), ME, NOW)).toBeNull();
    expect(lineageOf(projected([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'recreated' }], reversed: true }]), ME, NOW)).toBeNull();
    expect(line(null, [wren, moss], BEFORE)).toEqual(['Wren & Moss', null]);
    expect(ask).not.toHaveBeenCalled();
    ask.mockRestore();
  });

  it.each(['recreated', 'replaced'])('%s: the heir, with who was recorded', (mode) => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode }] }]);
    expect(line(l, [wren], BEFORE)).toEqual(['Ember', 'recorded as Wren']);
    expect(line(l, [wren], DEC1)).toEqual(['Ember', 'recorded as Wren before the remap reached this device']);
    expect(line(l, [wren], AFTER, undefined)).toEqual(['Ember', 'recorded as Wren before the remap reached this device']);
    expect(line(l, [ember], AFTER)).toEqual(['Ember', null]);
    expect(authorIds(l, { authors: [wren], occurred_at: BEFORE })).toEqual([ember]);
  });

  it('shared: records from before read as both; from then on each writes as themselves (D-530)', () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'shared', past: 'both' }] }]);
    expect(line(l, [wren], BEFORE)).toEqual(['Wren and Ember', 'recorded as Wren']);
    for (const at of [DEC1, AFTER]) expect(line(l, [wren], at)).toEqual(['Wren', null]);
    expect(line(l, [ember], AFTER)).toEqual(['Ember', null]);
    expect(l.current(wren)).toEqual([wren, ember]); // who they are now is still both
  });

  it.each(['dormant', 'unknown', 'ended'])('%s: every record stays as it was recorded', (mode) => {
    const l = bind([{ changes: [{ from: ['wren'], mode }] }]);
    expect(line(l, [wren], BEFORE)).toEqual(['Wren', null]);
    expect(line(l, [wren], AFTER)).toEqual(['Wren', null]);
  });

  it('past: keep, heirs, both', () => {
    const past = (p: string) => line(bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced', past: p }] }]), [wren], BEFORE);
    expect(past('keep')).toEqual(['Wren', null]);
    expect(past('heirs')).toEqual(['Ember', 'recorded as Wren']);
    expect(past('both')).toEqual(['Wren and Ember', 'recorded as Wren']);
  });

  it('a quote of our own post names whoever it reads as', () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'recreated' }] }]);
    const post = { id: 'p', account_id: ME, authors: [wren], occurred_at: BEFORE } as unknown as PostRow;
    const quote = quoteView('p', new Map([['p', post]]), nameOf);
    expect(quote?.names).toBe('Wren');
    expect(quoteRead(quote, l, nameOf)?.names).toBe('Ember');
  });

  it('a private reply goes to whoever it reads as, never to yourself', () => {
    const to = (l: Lineage | null, self: string, authors = [wren], at = BEFORE, gone = '') => privateWith(l, { authors, occurred_at: at }, self, (id) => id !== gone);
    const change = (mode: string, past = 'heirs') => bind([{ changes: [{ from: ['wren'], to: ['ember'], mode, past }] }]);
    expect([to(null, moss), to(null, wren), to(null, moss, [])]).toEqual([wren, null, null]);
    expect([to(change('recreated'), moss), to(change('recreated'), ember)]).toEqual([ember, null]);
    // read as both: to the one still here
    expect([to(change('recreated', 'both'), moss), to(change('recreated', 'both'), ember)]).toEqual([ember, null]);
    // kept as recorded: still Wren's, but Ember is Wren now
    expect([to(change('recreated', 'keep'), moss), to(change('recreated', 'keep'), ember)]).toEqual([wren, null]);
    // partly replaced: two people, who can write to each other
    expect([to(change('shared', 'both'), ember, [wren], AFTER), to(change('shared', 'both'), wren, [wren], AFTER)]).toEqual([wren, null]);
    // the first heir was deleted: the next one, if that is not you
    const split = bind([{ changes: [{ from: ['wren'], to: ['ember', 'ash'], mode: 'recreated' }] }]);
    expect([to(split, kai), to(split, kai, [wren], BEFORE, ember), to(split, ash, [wren], BEFORE, ember), to(null, moss, [wren], BEFORE, wren)]).toEqual([ember, ash, null, null]);
  });

  it('several heirs, several authors, and someone who reads as a co-author', () => {
    const l = bind([{ changes: [{ from: ['kit'], to: ['ember', 'ash', 'kai'], mode: 'recreated' }, { from: ['wren'], to: ['moss'], mode: 'replaced' }] }]);
    expect(line(l, [kit], BEFORE)).toEqual(['Ember, Ash and Kai', 'recorded as Kit']);
    expect(line(l, [moss, kit], BEFORE)).toEqual(['Moss & Ember, Ash and Kai', 'recorded as Kit']);
    expect(line(l, [wren, moss], BEFORE)).toEqual(['Moss', 'recorded as Wren']);
    expect(line(l, [wren, kit], BEFORE)).toEqual(['Moss & Ember, Ash and Kai', 'recorded as Wren and Kit']);
  });

  it('a remap that ended keeps the records of its own period (D-270)', () => {
    const l = bind([{ at: DEC1, until: DEC1 + 5 * DAY, changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
    expect(line(l, [wren], DEC1 + 2 * DAY)).toEqual(['Ember', 'recorded as Wren before the remap reached this device']);
    expect(line(l, [wren], BEFORE)).toEqual(['Wren', null]);
    expect(line(l, [wren], DEC1 + 5 * DAY)).toEqual(['Wren', null]);
    expect(l.current(wren)).toEqual([wren]);
    const during = bind([{ at: DEC1, until: DEC1 + 5 * DAY, changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }], DEC1 + DAY);
    expect(line(during, [wren], BEFORE)).toEqual(['Ember', 'recorded as Wren']);
    expect(during.until).toBe(DEC1 + 5 * DAY);
  });

  it('two remaps in a row: the last heir, recorded as the first', () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }, { at: DEC1 + 2 * DAY, changes: [{ from: ['ember'], to: ['ash'], mode: 'replaced' }] }]);
    expect(line(l, [wren], BEFORE)).toEqual(['Ash', 'recorded as Wren']);
    expect(line(l, [wren], AFTER)).toEqual(['Ash', 'recorded as Wren before the remap reached this device']);
    expect(line(l, [ember], AFTER)).toEqual(['Ash', 'recorded as Ember']);
  });

  it("another account's record is never read through our remaps", () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
    expect(line(l, [wren], BEFORE, 'someone-else')).toEqual(['Wren', null]);
    expect(lineageOf(projected([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]), 'someone-else', NOW)).toBeNull();
  });

  it('a mention keeps its words and says who it reads as', () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'shared', past: 'both' }] }]);
    expect(mentionReads(l, wren, BEFORE, nameOf)).toBe('Reads as Wren and Ember');
    expect(mentionReads(l, wren, AFTER, nameOf)).toBeUndefined(); // D-530
    expect(mentionReads(l, moss, AFTER, nameOf)).toBeUndefined();
  });

  it('is bound once per set of remap rows, and again when a later remap starts', () => {
    const later = NOW + DAY;
    const p = projected([{ at: later, changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
    const l = lineageOf(p, ME, NOW)!;
    expect(line(l, [wren], BEFORE)).toEqual(['Wren', null]);
    expect(lineageOf({ ...p, rows: { ...p.rows, message: {} } }, ME, NOW + 1000)).toBe(l);
    expect(line(lineageOf(p, ME, later), [wren], BEFORE)).toEqual(['Ember', 'recorded as Wren']);
  });
});

describe('who a member is now', () => {
  it('dormant, unknown and ended say since when; the others say nothing', () => {
    const l = bind([{ changes: [{ from: ['wren'], mode: 'dormant' }, { from: ['ash'], mode: 'unknown' }, { from: ['kai'], mode: 'ended' }, { from: ['kit'], to: ['ember'], mode: 'replaced' }] }]);
    const date = new Date(DEC1).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
    expect([wren, ash, kai, kit, ember, moss].map((m) => l.marker(m))).toEqual([`dormant since ${date}`, `unknown since ${date}`, `lineage ended ${date}`, null, null, null]);
    expect(l.current(kai)).toEqual([]);
  });

  it('a resting member whom a later remap gives someone’s lineage is not resting any more', () => {
    const l = bind([{ changes: [{ from: ['wren'], mode: 'dormant' }] }, { at: AFTER, changes: [{ from: ['kit'], to: ['wren'], mode: 'replaced' }] }]);
    expect(l.marker(wren)).toBeNull();
  });

  it('a remap dated later says nothing yet', () => {
    const l = bind([{ at: NOW + DAY, changes: [{ from: ['wren'], mode: 'dormant' }] }]);
    expect([l.marker(wren), l.touching(wren)]).toEqual([null, []]);
  });

  it('the changes that touch a member, oldest first', () => {
    const l = bind([{ at: AFTER, changes: [{ from: ['ember'], to: ['ash'], mode: 'replaced' }] }, { changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
    expect(l.touching(ember).map((c) => [c.remap, c.from, c.to])).toEqual([[remapId(1), [wren], [ember]], [remapId(0), [ember], [ash]]]);
    expect(l.touching(moss)).toEqual([]);
  });
});

describe('front time', () => {
  const stay = (subject_id: string, start_at: number, end_at: number | null) => ({ subject_type: 'member', subject_id, start_at, end_at, level: 'front', is_primary: true });
  const short = (rows: ReturnType<typeof stay>[]) => rows.map((s) => [nameOf(s.subject_id), (s.start_at - DEC1) / DAY, s.end_at === null ? null : (s.end_at - DEC1) / DAY]);
  const across = [stay(wren, DEC1 - 2 * DAY, DEC1 + 3 * DAY)];

  it('is cut where the remap starts; `past` decides the part before it', () => {
    const past = (p: string) => short(bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced', past: p }] }]).spans(across));
    expect(past('keep')).toEqual([['Wren', -2, 0], ['Ember', 0, 3]]);
    expect(past('heirs')).toEqual([['Ember', -2, 3]]); // one person all along: no cut
    expect(past('both')).toEqual([['Wren', -2, 0], ['Ember', -2, 0], ['Ember', 0, 3]]);
  });

  it('never counts one person twice, and `single` leaves several with the recorded member', () => {
    const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'shared', past: 'both' }, { from: ['kit'], to: ['moss'], mode: 'replaced' }] }]);
    const rows = [stay(wren, DEC1 - 2 * DAY, DEC1 - DAY), stay(kit, DEC1 - 4 * DAY, DEC1 - DAY), stay(moss, DEC1 - 3 * DAY, null)];
    expect(short(l.spans(rows))).toEqual([['Moss', -4, -1], ['Moss', -1, null], ['Wren', -2, -1], ['Ember', -2, -1]]);
    expect(short(l.spans(rows, true)).filter(([n]) => n !== 'Moss')).toEqual([['Wren', -2, -1]]);
    const group = { ...stay(wren, DEC1 - DAY, null), subject_type: 'group' };
    expect(l.spans([group])).toEqual([group]);
  });
});

it('an heir has read as far as their lineage has', () => {
  const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }] }]);
  expect(l.marks([{ member: wren, at: BEFORE, id: 'm2' }, { member: ember, at: BEFORE - 1, id: 'm1' }, { member: moss, at: 5, id: 'm0' }]))
    .toEqual([{ member: ember, at: BEFORE, id: 'm2' }, { member: moss, at: 5, id: 'm0' }]);
});

it('names join as a person would say them', () => {
  expect([[], ['Wren'], ['Wren', 'Ember'], ['Ember', 'Ash', 'Kit']].map(andNames)).toEqual(['', 'Wren', 'Wren and Ember', 'Ember, Ash and Kit']);
});

it('500 records in one call to core, under a frame with the reader warm', () => {
  const l = bind([{ changes: [{ from: ['wren'], to: ['ember'], mode: 'replaced' }, { from: ['kit'], to: ['ash', 'kai'], mode: 'recreated' }] }]);
  lineageOf(projected([{ changes: [{ from: ['moss'], to: ['kai'], mode: 'replaced' }] }]), ME, NOW)!.byline({ authors: [moss], occurred_at: BEFORE }); // warm
  const ask = vi.spyOn(core, 'lineageResolveMany');
  const start = performance.now();
  for (let i = 0; i < 500; i++) l.byline({ account_id: ME, authors: [[wren, kit, moss, ember][i % 4]], occurred_at: BEFORE - i * 1000 });
  const took = performance.now() - start;
  expect(ask).toHaveBeenCalledTimes(1);
  ask.mockRestore();
  if (process.env.PERF) expect(took).toBeLessThan(16);
});

// D-443: "whose is this record" and "who is this now" are answered in lineage.ts; nothing else reads
// remap rows. The remap screen itself shows and writes remaps, so it reads them by name.
const REMAP_READERS: Record<string, string> = {
  'lineage.ts': 'the choke point',
  'held-app.ts': 'dates of recorded remaps for held reversals, through core',
  'sync/client.ts': 'remaps(): the recorded remaps, through core, for the remap screen',
  'remap-input.ts': "hands the recorded remaps to core's preview",
  'ui/RemapList.svelte': 'the remap list itself',
  'ui/RemapSheet.svelte': 'hands the recorded remaps to the preview and its words',
};
const READS = /\bremaps\(|\brows\.remap|[[(]['"`]remap(_entry|_member)?['"`][\])]|\bremap_entry\b|\bremap_member\b|\blineageResolve(Many)?\(/;
it('only the listed modules read remap rows (D-443)', () => {
  const root = fileURLToPath(new URL('./', import.meta.url));
  const files: string[] = [];
  const walk = (dir: string) => {
    for (const name of readdirSync(dir)) {
      const path = join(dir, name);
      if (statSync(path).isDirectory()) { if (!['core', 'testing', 'node_modules'].includes(name)) walk(path); }
      else if (/\.(ts|svelte)$/.test(name) && !/\.test(\.kit)?\.ts$/.test(name)) files.push(path);
    }
  };
  walk(root);
  const readers = files.filter((f) => READS.test(readFileSync(f, 'utf8'))).map((f) => f.slice(root.length).replaceAll('\\', '/'));
  expect(readers.sort()).toEqual(Object.keys(REMAP_READERS).sort());
  for (const bad of ['p.rows.remap', "table('remap_entry')", "p.rows['remap']", 'sync.remaps()', 'core.lineageResolveMany(x)']) expect(READS.test(bad), bad).toBe(true);
});
