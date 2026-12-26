import { expect, it, vi } from 'vitest';

const http = vi.hoisted(() => ({ answer: (_: string): Promise<unknown> => Promise.resolve({}) }));
vi.mock('./http', () => ({ apiFetch: async (url: string) => ({ ok: true, status: 200, text: async () => JSON.stringify(await http.answer(url)) }) }));
vi.mock('./sync/device', () => ({ apiBase: () => '' }));
vi.mock('./sync/client', () => ({ sync: { device: null } }));
vi.mock('./friend-fronts.svelte', () => ({ putFront: () => undefined }));

import { friends } from './friends-state.svelte';

it('a load asked for while another runs answers with what the server has now', async () => {
  // what the server has, and the alerts of the first load, which come late
  let following: unknown[] = [];
  let follows = 0;
  let late = () => undefined as void;
  const held = new Promise<void>((ok) => (late = ok));
  http.answer = async (url) => {
    if (url === '/follows') return (follows++, { following, followers: [] });
    if (follows === 1) await held;
    return { items: [] };
  };
  const first = friends.load();
  await vi.waitFor(() => expect(follows).toBe(1));
  await Promise.resolve();
  // our request goes out now: the list being loaded was read before it
  following = [{ id: 'f1', status: 'requested', account: { id: 'stars', kind: 'system' } }];
  const second = friends.load();
  const third = friends.load();
  late();
  await Promise.all([first, second, third]);
  expect(friends.following.map((f) => f.id)).toEqual(['f1']);
  expect(follows, 'those who ask during a load share the next one').toBe(2);
});
