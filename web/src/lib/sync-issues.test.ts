import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { folded, issueNote, issueText, issueTitle, syncIssueCards, type SyncIssueCardInput } from './sync-issues';
import type { SyncIssue } from './sync/client';

const issue = (kind: string, payload: Record<string, unknown> = {}): SyncIssue => ({ id: 'i', kind, scope: 's', entity_id: null, payload, at: 0, code: 'x', message: 'Too long' });

it('titles a refused op in plain words and finds the text to copy', () => {
  expect(issueTitle(issue('message.send'))).toBe('Message not sent');
  expect(issueTitle(issue('remap.create'))).toBe('Remap not recorded');
  expect(issueNote(issue('remap.create'))).toBe('Nobody reads as anyone else. Members it created or archived stay that way.');
  expect(issueNote(issue('message.send'))).toBe('');
  expect(issueTitle(issue('channel.rename'))).toBe('channel rename not saved');
  expect(issueText(issue('message.send', { text: 'hello' }))).toBe('hello');
  expect(issueText(issue('message.send', { text: 4 }))).toBe('');
});

interface IssueFixtureCase {
  name: string;
  why: string;
  input: Omit<SyncIssueCardInput, 'held_on'>;
  expect: { cards: { ids: string[]; title: string; lines: string[]; confirm: [string, string] | null; retry: boolean }[] };
}

const fixture = JSON.parse(readFileSync(new URL('../../../fixtures/identity/held/sync_issues.json', import.meta.url), 'utf8')) as { cases: IssueFixtureCase[]; titles: { kind: string; title: string }[] };
const none = { names: {}, groups: {}, remaps: [], held_ops: {}, held_on: true };

describe('web_sync_issues_held_fixture_conformance', () => {
  it('has the cases', () => expect(fixture.cases.length).toBeGreaterThanOrEqual(22));

  it('titles the kinds without a card of their own', () => {
    expect(fixture.titles.length).toBeGreaterThanOrEqual(2);
    for (const { kind, title } of fixture.titles) expect(issueTitle(issue(kind)), kind).toBe(title);
  });

  it.each(fixture.cases.map((c) => [c.name, c] as const))('%s', (_, c) => {
    const cards = syncIssueCards({ ...c.input, held_on: true });
    expect(cards.map(({ ids, title, lines, more, confirm, retry }) => ({ ids, title, lines: [...lines, ...more], confirm, retry })), c.why).toEqual(c.expect.cards);
    expect(cards.every((card) => card.button === 'Dismiss')).toBe(true);
  });
});

it('a held change refused in several ways is one card, in the first one\'s place, titled by the worst', () => {
  const answer = (id: string, code = 'forbidden') => ({ ...issue('front.review_resolve', { review_id: 'held:sw#late', resolution: 'apply' }), id, code, held: 'sw' });
  const placed = (id: string, code = 'forbidden') => ({ ...issue('front.change', { action: 'switch', replaces: ['held:sw#lineage'] }), id, code, held: 'sw' });
  const title = (issues: SyncIssue[]) => syncIssueCards({ ...none, issues }).map((c) => [c.ids.join(), c.title]);
  expect(title([answer('1'), issue('message.send'), placed('2')])).toEqual([['1,2', 'Change not saved'], ['i', 'Message not sent']]);
  expect(title([answer('1'), placed('2', 'already_applied')])).toEqual([['1,2', 'Change not deleted']]);
  expect(title([answer('1', 'already_applied'), placed('2', 'already_erased')])).toEqual([['1,2', 'Change not placed']]);
  // two devices switched together, and a front.change that takes nothing's place, are not of a held change
  expect(title([{ ...issue('front.review_resolve', { review_id: 'a:b' }), id: '3' }, { ...issue('front.change'), id: '4' }]))
    .toEqual([['3', 'front review_resolve not saved'], ['4', 'front change not saved']]);
});

it('a body defined on the spot goes with the change it was placed for', () => {
  const at = (id: string, kind: string, code: string, payload: Record<string, unknown>) => ({ ...issue(kind, payload), id, code, held: 'sw', entity_id: 'acct' });
  const define = (id: string, code: string) => at(id, 'front.define', code, { name: 'Body' });
  const placed = (id: string, code: string) => at(id, 'front.change', code, { action: 'switch', replaces: ['held:sw#lineage'] });
  const cards = (issues: SyncIssue[]) => syncIssueCards({ ...none, issues }).map((c) => [c.ids.join(), c.title, c.retry]);
  expect(cards([define('1', 'unit_refused'), placed('2', 'already_erased')])).toEqual([['1,2', 'Change not placed', false]]);
  expect(cards([define('1', 'forbidden'), placed('2', 'unit_refused')])).toEqual([['1,2', 'Change not saved', false]]);
  expect(cards([placed('1', 'forbidden'), define('2', 'unit_refused')])).toEqual([['1,2', 'Change not saved', false]]);
  // one refused for itself, with a placing refused for itself later, are two things
  expect(cards([{ ...define('1', 'forbidden'), held: undefined }, placed('2', 'forbidden')])).toEqual([['1', 'front define not saved', true], ['2', 'Change not saved', false]]);
});

it('without held review the list is as it was', () => {
  const refused = { ...issue('remap.create', { companion_ids: [], entries: [{ from: ['a'], to: ['b'] }] }), message: 'too long' };
  const [card, other] = syncIssueCards({ ...none, held_on: false, issues: [refused, { ...issue('message.send', { text: 'hi' }), id: 'j' }] });
  expect(card).toEqual({
    ids: ['i'], title: 'Remap not recorded', lines: ['too long', 'Nobody reads as anyone else. Members it created or archived stay that way.'], more: [],
    confirm: ['Discard this?', 'It is deleted from this device too.'], retry: true, button: 'Discard',
  });
  expect(other).toEqual({
    ids: ['j'], title: 'Message not sent', lines: ['Too long'], more: [], confirm: ['Discard this?', 'It is deleted from this device too.'], retry: true, button: 'Discard', copyText: 'hi',
  });
});

it('a refused remap says the server\'s reason as a sentence, and never its code', () => {
  const refused = (message: string) => syncIssueCards({ ...none, issues: [{ ...issue('remap.create', { plan: { edits: [], trash: ['s'] }, companion_ids: ['c'] }), code: 'forbidden', message }] })[0].lines;
  expect(refused('the channel was deleted')).toEqual(['Nobody reads as anyone else. New members it created stay.', 'The channel was deleted.']);
  expect(refused('')).toEqual(['Nobody reads as anyone else. New members it created stay.']);
});

it('an edit of a later kind and one that cannot be named never go unsaid', () => {
  const unpacked = (indexes: number[]) => ({ ...issue('remap.unpacked', { unpacked: [{ part: 'edits', outcomes: [{ result: 'refused', why: 'gone', indexes }] }] }), entity_id: 'r', code: 'remap_unpacked' });
  const remaps = [{ id: 'r', plan: { edits: [{ kind: 'member.archive', entity_id: 'gone', payload: {} }, { kind: 'member.paint', entity_id: 'x', payload: {} }], trash: [] } }] as unknown as SyncIssueCardInput['remaps'];
  const lines = (indexes: number[]) => syncIssueCards({ ...none, names: { gone: 'Wren' }, remaps, issues: [unpacked(indexes)] })[0].more;
  expect(lines([0, 1])).toEqual(["Couldn't archive Wren: Wren is no longer here.", "Couldn't apply an edit: it can't be made as things are now."]);
  expect(lines([0, 7])).toEqual(["Some edits of a remap weren't made."]);
});

it('a long list folds to four, and says how many there are', () => {
  const lines = ['a', 'b', 'c', 'd', 'e'];
  expect(folded(lines, false)).toEqual({ visible: ['a', 'b', 'c', 'd'], all: 5 });
  expect(folded(lines, true)).toEqual({ visible: lines, all: null });
  expect(folded(lines.slice(1), false)).toEqual({ visible: lines.slice(1), all: null });
});
