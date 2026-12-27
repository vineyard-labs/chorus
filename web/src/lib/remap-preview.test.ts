// The preview's words (IDENTITY §4.11, §13.1), from what the actual core answers.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { core, loadCore } from './core';
import { archives, countLine, endLines, frontLine, groupOffers, joins, leaves, missing, nobodyLeft, notes, pastChoices, refusal, rest, swapLine, type Words } from './remap-preview';
import type { Preview } from './remap-input';

beforeAll(async () => { await loadCore(readFileSync(fileURLToPath(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url)))); });

const NAMES: Record<string, string> = { wren: 'Wren', ember: 'Ember', kai: 'Kai', kai2: 'Kai II', moss: 'Moss', sol: 'Foxglove', tia: 'San Tiago', mox: 'Mox', ned: 'Ned' };
const CHATS: Record<string, string> = { 'c-wren': 'Night crew', 'c-dm': 'Sam', 'c-sol': 'Robin', 'c-own': 'Garden' };
const words: Words = {
  member: (id) => NAMES[id] ?? id, chat: (id) => CHATS[id] ?? id, list: () => 'Favourites', group: () => 'Garden folk',
  relation: (id) => (id === 'r-pal' ? { type: 'Friend', ends: ['wren', 'moss'] } : null),
  holder: (id) => (id === 'r-sol' ? 'sol' : id === 'r-tia' ? 'tia' : null), sticky: () => 'Sam',
  date: (at) => `day ${at}`, remap: (id) => (id === 'early' ? { from: 10, until: 50 } : { from: 120, until: null }),
};
interface C { name: string; input: Record<string, unknown> }
const preview = (file: string, name: string): Preview => {
  const { cases } = JSON.parse(readFileSync(new URL(`../../../fixtures/identity/remap_preview/${file}.json`, import.meta.url), 'utf8')) as { cases: C[] };
  return core.remapPreview(cases.find((c) => c.name.startsWith(name))!.input) as unknown as Preview;
};

describe('the remap preview in words', () => {
  it('says who joins which chat, private chats first', () => {
    const p = preview('modes', 'replaced');
    expect(joins(p, words)).toEqual([{ member: 'ember', chats: [
      { id: 'c-dm', title: 'Sam', kind: "Private chat · was Wren's" }, { id: 'c-wren', title: 'Night crew', kind: "Members' chat · was Wren's" }] }]);
    expect(leaves(p, words)).toEqual([{ member: 'wren', chats: ['“Sam”', '“Night crew”'] }]);
    expect(joins(preview('modes', 'shared'), words)[0].chats[0].kind).toBe("Private chat · Wren's");
  });

  it('gives the fixed lines of §13.1 word for word', () => {
    const p = preview('modes', 'replaced');
    expect(archives(p, words)[0]).toEqual({ member: 'wren', ticked: false, friends: 'Friends who can see Wren will see Wren archived as soon as you confirm.', chats: null });
    expect(pastChoices(p, 100, words)).toEqual([{ member: 'wren', lines: ['2 switches after day 100 name Wren.'], keep: 'Read them as Ember' }]);
  });

  it('gives several rows of one member their own heirs and one choice', () => {
    const rows = [{ entry: 'e', member: 'wren', heirs: ['ember'], count: 1, first: 1, last: 1 }, { entry: 'e', member: 'wren', heirs: [], count: 2, first: 2, last: 3 }];
    expect(pastChoices({ past_switches: rows }, 1, words)).toEqual([{ member: 'wren', keep: 'Read them as shown above',
      lines: ['1 switch after day 1 names Wren. They read as Ember.', '2 switches after day 1 name Wren. They stay as recorded.'] }]);
    expect(pastChoices(preview('modes', 'ended'), 200, words)[0].keep).toBe('Keep them as recorded');
  });

  it("keeps a dormant member's chats beside the archive tick", () => {
    const p = preview('subsystem_chats', 'kai goes dormant and is archived');
    expect(leaves(p, words)).toEqual([]);
    expect(archives(p, words)[0].chats).toBe('Archiving takes Kai out of: “Robin”, “Garden”.');
    const kept = preview('subsystem_chats', 'kai goes dormant and the person unticks');
    expect(archives(kept, words)[0]).toEqual({ member: 'kai', ticked: false, friends: null, chats: null });
  });

  it('says a chat nobody is left in once', () => {
    const p = preview('modes', 'ended');
    expect(nobodyLeft(p, words)).toEqual(['“Night crew”: Wren is no longer present. Nobody here will see this chat.']);
    expect(leaves(p, words)).toEqual([{ member: 'wren', chats: ['“Sam”'] }]);
    expect(rest(p, words, [])).toContain('The relationship “Friend” between Wren and Moss rests: one side has nobody left.');
  });

  it('says which chat a maintainer keeps, and who joins it', () => {
    const kept = preview('maintainer', 'kai ends with a maintainer');
    expect(nobodyLeft(kept, words)).toEqual(['“Sam”: Kai is no longer present. The temporary maintainer keeps this chat open.']);
    expect(joins(kept, words)).toEqual([{ member: 'mox', chats: [{ id: 'c-dm', title: 'Sam', kind: "Private chat · was Kai's" }] }]);
    expect(leaves(kept, words)).toEqual([{ member: 'kai', chats: ['“c-in”'] }]);
    expect(nobodyLeft(preview('maintainer', 'the maintainer ends too'), words)).toEqual(['“Sam”: Mox is no longer present. The temporary maintainer keeps this chat open.']);
    expect(nobodyLeft(preview('maintainer', 'the maintainer ends with none'), words)).toEqual(['“Sam”: Mox is no longer present. Nobody here will see this chat.']);
  });

  it('refuses in sentences when it does not settle', () => {
    expect(refusal(preview('modes', 'ended'), words)).toEqual([]);
    expect(refusal({ settled: false, rounds: [{ stage: 2, rounds: 1, settled: true, closed: [] }, { stage: 3, rounds: 8, settled: false, closed: [['wren', 'kai']] }] }, words))
      .toEqual(['Fronts: settled.', 'Subsystems and relationships: still changing after 8 rounds.', 'These go round in a circle: Wren and Kai.']);
  });

  it('names whose subsystem, and both holders of a shared one', () => {
    const p = preview('subsystem_chats', 'two members share');
    expect(notes(p.conflicts, 0, null, words)).toEqual(['Kai is also inside San Tiago.']);
    const lines = rest(p, words, []);
    for (const line of ['Kai II counts as inside Foxglove.', 'Kai II counts as inside San Tiago.', 'Kai no longer counts as inside Foxglove.', 'Kai II counts as in “Garden folk”.']) expect(lines).toContain(line);
    expect(groupOffers(p)).toEqual([{ group: 'g-sol', member: 'kai2' }]);
  });

  it('tells overlapping dates from dates that do not', () => {
    expect(notes([{ kind: 'overlap', remap: 'early', members: ['wren'] }], 100, null, words)).toEqual(["Wren was also in a remap from day 10 until day 50. The dates don't overlap."]);
    expect(notes([{ kind: 'overlap', remap: 'late', members: ['wren', 'kai'] }], 100, 110, words)).toEqual(["Wren and Kai are also in a remap from day 120. The dates don't overlap."]);
    expect(notes([{ kind: 'overlap', remap: 'late', members: ['wren'] }], 100, null, words)).toEqual(['Another remap also changes Wren, from day 120. Both apply, in date order.']);
    expect(missing([{ kind: 'missing', members: ['kai'] }])).toEqual(['kai']);
  });

  it('says what an end keeps and gives back (D-270)', () => {
    const p = preview('bounded', 'a bounded replacement');
    expect(endLines(p, 100, words)).toEqual(['After day 200, history written between day 100 and day 200 still reads as Ember; access goes back to Wren.']);
    expect(frontLine(p, words)).toBe('Wren is fronting now. Friends see no change in the front.');
  });

  it('says a swap and what converges', () => {
    expect(swapLine({ swapped: ['ember', 'wren'] }, words)).toBe('Ember and Wren swap places, so each goes on as the other.');
    expect(swapLine({ swapped: [] }, words)).toBeNull();
    expect(countLine({ heir: 'ember', from: ['wren', 'kai', 'moss'], polls: 0, reactions: 0, counts: 'merged' }, words)).toBe('Wren, Kai and Moss all read as Ember now.');
  });
});
