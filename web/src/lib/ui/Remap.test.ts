// The remap screens as drawn (IDENTITY §4.6, §4.11; slice I3b): above all that a preview which did
// not settle shows only why, with nothing to answer and no way on.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { render } from 'svelte/server';
import { beforeAll, describe, expect, it } from 'vitest';
import { core, loadCore } from '../core';
import type { Preview } from '../remap-input';
import type { Words } from '../remap-preview';
import type { Projection } from '../sync/client';
import RemapList from './RemapList.svelte';
import RemapPreview from './RemapPreview.svelte';
import RemapSheet from './RemapSheet.svelte';

beforeAll(async () => { await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url)))); });

const name = (id: string) => ({ wren: 'Wren', ember: 'Ember', wren2: 'Wren II' })[id] ?? id;
const words: Words = {
  member: name, chat: () => 'Night crew', list: () => 'Favourites', group: () => 'Garden', relation: () => null, holder: () => null, sticky: () => 'general',
  date: (at) => `day ${at}`, remap: () => null,
};
const modes = (JSON.parse(readFileSync(new URL('../../../../fixtures/identity/remap_preview/modes.json', import.meta.url), 'utf8')) as { cases: { name: string; input: Record<string, unknown> }[] }).cases;
const preview = (mode: string) => core.remapPreview(modes.find((c) => c.name.startsWith(mode))!.input) as unknown as Preview;
const draw = (p: Preview, more: Record<string, unknown> = {}) => render(RemapPreview, { props: {
  preview: p, words, from: 200, until: null, now: 300, answers: { archive: {}, groups: [], trash: [] }, archiveSwapped: false, onanswer: () => {}, oncounts: () => {}, ...more } }).body;
const plain = (html: string) => html.replace(/<!--.*?-->/g, '').replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');

describe('the preview step', () => {
  it('refuses what did not settle, with nothing to answer', () => {
    const html = draw({ ...preview('replaced'), settled: false, rounds: [{ stage: 2, rounds: 1, settled: true, closed: [] }, { stage: 3, rounds: 8, settled: false, closed: [['wren', 'ember']] }] });
    const text = plain(html);
    expect(text).toContain("This remap can't be recorded");
    expect(text).toContain("Chorus can't work out who is who after it. Nothing was changed.");
    expect(text).toContain('These go round in a circle: Wren and Ember.');
    expect(html).not.toMatch(/<button|role="switch"/);
    expect(text).not.toContain('Who changes');
  });

  it('shows the gains before the losses, and the fixed lines', () => {
    const text = plain(draw(preview('replaced')));
    const at = (s: string) => { expect(text).toContain(s); return text.indexOf(s); };
    expect(at('Chats they join')).toBeLessThan(at('Chats they leave'));
    expect(at('Private chat')).toBeLessThan(at("Members' chat"));
    at('Friends who can see Wren will see Wren archived as soon as you confirm.');
    at('Read them as Ember');
    at('Move them to Trash');
    at('Reactions count as one on your devices. Polls still count each vote, and friends see separate counts.');
    at('Friends keep seeing the names as they were recorded.');
  });

  it('with "count as one" off it does not say that reactions do', () => {
    const p = preview('replaced');
    const text = plain(draw({ ...p, converging: p.converging.map((c) => ({ ...c, counts: 'split' as const })) }));
    expect(text).toContain('Count as one in polls and reactions?');
    expect(text).not.toContain('Reactions count as one');
  });

  it('says who is new, and that a later date still archives now', () => {
    const text = plain(draw(preview('recreated'), { now: 100 }));
    expect(text).toContain('Wren II is new and starts visible to only us.');
    expect(text).toContain('This date is in the future. New members and archiving happen as soon as you confirm; the rest starts on day 200.');
  });
});

const empty = { rows: {}, sets: {}, fronts: {}, opaque: 0 } as Projection;
describe('the Remap page and its sheet', () => {
  it('offers the first remap', () => {
    const text = plain(render(RemapList, { props: { projection: empty } }).body);
    expect(text).toContain('No remaps yet');
    expect(text).toContain('New remap');
  });

  it('opens on what changed, with nothing to lose yet', () => {
    const html = render(RemapSheet, { props: { projection: empty, onclose: () => {}, onrecorded: () => {} } }).body;
    expect(plain(html)).toContain('What changed?');
    expect(html).toMatch(/aria-checked="true"[^>]*><strong[^>]*>Some members/);
    for (const choice of ['Inside a subsystem', 'Everyone', 'Cancel', 'Next']) expect(html).toContain(choice);
  });
});
