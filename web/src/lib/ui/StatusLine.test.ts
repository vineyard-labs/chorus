import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
import { whoKey, whoMap } from '../fronting-subjects';
import { accountProjection, ids, signedIn, signedOut } from '../testing/status-line-fixture';
import Fronting from './Fronting.svelte';
import MemberState from './MemberState.svelte';
import Members from './Members.svelte';
import PlaceSheet from './PlaceSheet.svelte';
import Profile from './Profile.svelte';
import ProfileHeader from './ProfileHeader.svelte';
import StatusLine from './StatusLine.svelte';
import Switcher from './Switcher.svelte';

// the router (a module singleton the Members and Profile screens import) reads the page address when it loads
vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));

beforeAll(async () => loadCore(readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
beforeEach(() => { signedIn(); vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} }); });
afterEach(() => { signedOut(); vi.unstubAllGlobals(); });

const html = (c: unknown, props: Record<string, unknown>) => render(c as never, { props } as never).body;
/** The status line's own element, with the text it shows and the title it carries. */
const lines = (body: string) => [...body.matchAll(/<span class="status-line[^"]*" title="([^"]*)">([^<]*)<\/span>/g)].map((m) => ({ title: m[1], text: m[2] }));

it('is one line with the full text as its title, and absent without text', () => {
  expect(lines(html(StatusLine, { text: 'Low spoons · Typing only' }))).toEqual([{ title: 'Low spoons · Typing only', text: 'Low spoons · Typing only' }]);
  expect(html(StatusLine, { text: null })).not.toContain('status-line');
  expect(html(StatusLine, {})).not.toContain('status-line');
});

it('shows under the name in a profile header, and is absent for a friend\'s (no status given)', () => {
  const base = { glyph: 'K', name: 'Kai', dark: false };
  expect(lines(html(ProfileHeader, { ...base, status: 'Busy' }))).toEqual([{ title: 'Busy', text: 'Busy' }]);
  expect(html(ProfileHeader, base)).not.toContain('status-line');
});

it('member list rows: shown, hidden once cleared on leave, absent without a state, and a menu to set one', () => {
  const body = html(Members, { projection: accountProjection(), dark: false });
  expect(lines(body).map((l) => l.text).sort()).toEqual(['Blurry · back soon', 'Low spoons · Typing only']);
  expect(body).not.toContain('>Busy<'); // Rin's cleared on leave
  expect(body).toContain('Kai options');
  expect(body).toContain('Ash options'); // Ash has no state and can still be given one
  expect(html(Members, { projection: accountProjection({ kai: null }), dark: false })).not.toContain('Typing only');
});

it('switcher rows: the line under a member, none for one with no state or a cleared one', () => {
  const body = html(Switcher, { projection: accountProjection(), dark: false, onclose: () => {} });
  expect(lines(body).map((l) => l.text).sort()).toEqual(['Blurry · back soon', 'Low spoons · Typing only']);
  expect(body).toContain('aria-label="Kai, Low spoons · Typing only"');
  expect(body).toContain('aria-label="Rin"');
  expect(body).toContain('aria-label="Ash"');
});

it('profile header: the line for that member, Set status for any of ours, and nothing when cleared or none', () => {
  const props = { dark: false, projection: accountProjection() };
  const kai = html(Profile, { ...props, id: ids.kai });
  expect(lines(kai)).toEqual([{ title: 'Low spoons · Typing only', text: 'Low spoons · Typing only' }]);
  expect(kai).toContain('Set status');
  expect(html(Profile, { ...props, id: ids.rin })).not.toContain('status-line');
  const ash = html(Profile, { ...props, id: ids.ash });
  expect(ash).not.toContain('status-line');
  expect(ash).toContain('Set status'); // off front, never set: still available (owner's request)
});

it('front card: the same line for a member in front, none once cleared on leave, none when away', () => {
  const body = html(Fronting, { projection: accountProjection({ kaiFronting: true }), dark: false, onswitch: () => {} });
  expect(body).toContain('Low spoons · Typing only'); // Kai fronts and his state still shows
  expect(body).not.toContain('Busy'); // Rin left after setting theirs, and came back
  expect(html(Fronting, { projection: accountProjection(), dark: false, onswitch: () => {} })).not.toContain('Low spoons');
});

it('the one state editor opens for a member who is not fronting, seeded from what they have', () => {
  const projection = accountProjection();
  const who = (id: string) => whoMap(projection).get(whoKey('member', id))!;
  const ash = html(MemberState, { projection, dark: false, who: who(ids.ash), onclose: () => {} });
  expect(ash).toContain("Ash's state");
  expect(ash).toContain('Clear when Ash stops fronting'); // it simply has nothing to clear until they leave a front
  const kai = html(MemberState, { projection, dark: false, who: who(ids.kai), onclose: () => {} });
  expect(kai).toContain('Typing only');
});

it('every screen gives the same answer for a member (D-527)', () => {
  const screens = (projection: ReturnType<typeof accountProjection>) => {
    const who = whoMap(projection).get(whoKey('member', ids.kai))!;
    const base = { projection, dark: false, onclose: () => {} };
    return [html(Members, base), html(Switcher, base), html(Profile, { ...base, id: ids.kai }),
      html(PlaceSheet, { ...base, front: 'acct', who, since: null, onstate: () => {} })].map((body) => body.includes('Typing only'));
  };
  const at = Date.parse('2026-12-12T11:00:00Z');
  expect(screens(accountProjection())).toEqual([true, true, true, true]); // set while away
  expect(screens(accountProjection({ kaiFronting: true }))).toEqual([true, true, true, true]);
  expect(screens(accountProjection({ kaiLeft: at + 600_000 }))).toEqual([false, false, false, false]); // left since
  expect(screens(accountProjection({ kaiLeft: at - 600_000 }))).toEqual([true, true, true, true]); // left before it was set
});

it('an archived member is not offered a status', () => {
  const projection = accountProjection({ archived: [ids.ash] });
  expect(html(Profile, { projection, dark: false, id: ids.ash })).not.toContain('Set status'); // nothing of an archived member's is edited there
  expect(html(Profile, { projection, dark: false, id: ids.kai })).toContain('Set status');
});
