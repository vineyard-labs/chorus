import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { issueNote, issueText, issueTitle, syncIssueCards, type SyncIssueCardInput } from './sync-issues';
import type { HeldOp, SyncIssue } from './sync/client';

const issue = (kind: string, payload: Record<string, unknown> = {}): SyncIssue => ({ id: 'i', kind, scope: 's', entity_id: null, payload, at: 0, code: 'x', message: 'Too long' });

it('titles a refused op in plain words and finds the text to copy', () => {
  expect(issueTitle(issue('message.create'))).toBe('Message not sent');
  expect(issueTitle(issue('remap.create'))).toBe('Remap not recorded');
  expect(issueNote(issue('remap.create'))).toBe('Nobody reads as anyone else. Members it created or archived stay that way.');
  expect(issueNote(issue('message.create'))).toBe('');
  expect(issueTitle(issue('channel.rename'))).toBe('channel rename not saved');
  expect(issueText(issue('message.create', { text: 'hello' }))).toBe('hello');
  expect(issueText(issue('message.create', { text: 4 }))).toBe('');
});

interface IssueFixtureCase {
  name: string;
  why: string;
  core?: { log: { id: string; kind: string; entity_id?: string; device_id?: string; at?: number; payload: Record<string, unknown> }[] };
  input: SyncIssueCardInput;
  expect: {
    cards: { ids: string[]; title: string; lines: string[]; confirm: [string, string] | null; retry: boolean }[];
  };
}

const fixturePath = new URL('../../../fixtures/identity/held/sync_issues.json', import.meta.url);
const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as { cases: IssueFixtureCase[] };

describe('web_sync_issues_held_fixture_conformance', () => {
  it('loads all sync_issues fixture cases', () => {
    expect(fixture.cases.length).toBeGreaterThanOrEqual(12);
  });

  for (const c of fixture.cases) {
    it(c.name, () => {
      // Fixture note (S0 2583af3f): case "the remap waits or is in Trash" has `input.held_ops: {}`
      // on disk (identical to "the remap is nowhere"), while its `core.log` defines `rm-1` with
      // `entity_id: "r1"` and the plan. Test the held_ops fallback with `rm-1` from `core.log`,
      // and also confirm empty held_ops falls back to the generic line.
      let input = c.input;
      if (c.core && Object.keys(c.input.held_ops).length === 0) {
        const fallback = syncIssueCards(c.input).map(({ ids, title, lines, confirm, retry }) => ({ ids, title, lines, confirm, retry }));
        expect(fallback[0].lines).toEqual(["Some edits of a remap weren't made."]);
        const heldOps: Record<string, HeldOp> = {};
        for (const op of c.core.log) {
          if (op.kind === 'remap.create' && op.payload.plan) {
            heldOps[op.id] = {
              id: op.id,
              kind: op.kind,
              entity_id: op.entity_id ?? null,
              device_id: op.device_id ?? null,
              at: op.at ?? 0,
              payload: op.payload,
            };
          }
        }
        input = { ...c.input, held_ops: heldOps };
      }

      const cards = syncIssueCards(input).map(({ ids, title, lines, confirm, retry }) => ({ ids, title, lines, confirm, retry }));
      expect(cards, c.why).toEqual(c.expect.cards);
    });
  }

  it('caps made_before_update change lines at 4 with allChangeLines available for Show all', () => {
    const entries = Array.from({ length: 6 }, (_, i) => ({
      id: `e${i}`, from: [`m${i}`], to: [], mode: 'dormant', past: 'keep', counts: 'merged', handles: 'keep',
    }));
    const names = Object.fromEntries(Array.from({ length: 6 }, (_, i) => [`m${i}`, `M${i}`]));
    const cards = syncIssueCards({
      issues: [{
        id: 'i-1', kind: 'remap.create', scope: 'account:acct', entity_id: 'r1',
        payload: { entries, partial_sent: false, new_members: 0 }, at: 1000, code: 'made_before_update', message: '',
      }],
      names, groups: {}, remaps: [], held_ops: {},
    });
    expect(cards).toHaveLength(1);
    expect(cards[0].lines).toEqual([
      'Made before the update: make this remap again.',
      'M0 · Goes dormant', 'M1 · Goes dormant', 'M2 · Goes dormant', 'M3 · Goes dormant',
    ]);
    expect(cards[0].allChangeLines).toHaveLength(6);
  });
});
