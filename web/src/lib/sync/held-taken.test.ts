// Whether the server has an answer to a held change: read from what is saved, for the ops of one press only.
import { afterEach, expect, it, vi } from 'vitest';
import { browser, persistOf, seededBrowser } from './browser.test.kit';

afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.resetModules(); });

it('an answer is taken once every op of it has a place in the log', async () => {
  browser();
  const { idb } = await seededBrowser();
  const saved = (id: string, seq: number | null) => idb.seed('ops', { id, record_format: 1, json: JSON.stringify({ id, seq }) });
  saved('a', 7); saved('b', null); saved('zero', 0);
  idb.seed('ops', { id: 'old', seq: 3 }); // a row from before the records had a format
  const { answersTaken } = await persistOf('A', idb);
  expect(await answersTaken(['a', 'old'])).toBe(true);
  expect(await answersTaken(['a', 'b'])).toBe(false);
  expect(await answersTaken(['zero'])).toBe(false);
  expect(await answersTaken(['a', 'not saved yet'])).toBe(false);
});
