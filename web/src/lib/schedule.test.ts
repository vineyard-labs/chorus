import { readFileSync } from 'node:fs';
import { beforeAll, expect, it, vi } from 'vitest';
import { core, loadCore } from './core';
import { WebReplica } from './core/pkg/chorus_wasm.js';
import { accountOps, ME, NOW } from './testing/lineage-fixture';
import cases from '../../../fixtures/schedule/renewal.json';
import { maintainSchedule, maybeRenewTimeRules } from './schedule';
import type { Projection } from './sync/client';

beforeAll(async () => loadCore(readFileSync(new URL('./core/pkg/chorus_wasm_bg.wasm', import.meta.url))));

it('shares the renewal contract with core', () => {
  for (const c of cases) expect(core.maybeRenewTimeRules(c.input)).toEqual(c.expected);
  expect(() => core.maybeRenewTimeRules({ now: NOW,
    time_rules: { tz: 'Etc/UTC', covered_until: -1, transitions: [[-2, 0]] },
  })).toThrow(/cutoff/);
});

it.each(['plan', 'sampling', 'validation'])('backs off after %s failure', phase => {
  const client = { accountCaughtUp: true, accountId: phase, accountScope: 'account:' + phase, mayWriteCapability: () => true, create: vi.fn() };
  const p = { rows: {} } as Projection;
  const call = vi.spyOn(core, 'maybeRenewTimeRules');
  try {
    if (phase === 'sampling') call.mockReturnValueOnce({ tz: 'Invalid/Zone', start: 0, end: 1, delay: 1 });
    else {
      if (phase === 'validation') call.mockReturnValueOnce({ tz: 'Etc/UTC', start: 0, end: 1, delay: 1 });
      call.mockImplementationOnce(() => { throw new Error('rejected'); });
    }
    expect(() => maybeRenewTimeRules(client, p, NOW)).toThrow();
    call.mockClear();
    maybeRenewTimeRules(client, p, NOW + 1);
    expect(call).not.toHaveBeenCalled();
    expect(client.create).not.toHaveBeenCalled();
    maybeRenewTimeRules(client, p, NOW + 86400000);
    expect(client.create).toHaveBeenCalledOnce();
  } finally { call.mockRestore(); }
});

it('projects the written schedule through core', () => {
  const replica = new WebReplica('fixture', 1);
  try {
    const create = vi.fn();
    maybeRenewTimeRules({ accountCaughtUp: true, accountId: ME, accountScope: 'account:' + ME, mayWriteCapability: () => true, create },
      { rows: {} } as Projection, NOW);
    const payload = create.mock.calls[0][3];
    const ops = JSON.parse(accountOps([], [[NOW, 'system.set', ME, payload]]));
    ops.at(-1).v = 2;
    replica.absorb(JSON.stringify(ops), '[]');
    expect(JSON.parse(replica.projection()).rows.system[ME].fields.time_rules).toMatchObject(payload.time_rules);
  } finally { replica.free(); }
});

it('time_rules_offline_dst_and_expiry_resume', () => {
  const now = Date.UTC(2026, 0, 1), day = 86400000;
  const fields: Record<string, unknown> = { timezone: 'America/New_York' };
  const p = { rows: { system: { a: { fields, exists: true } } } } as unknown as Projection;
  const create = vi.fn();
  const client = { accountCaughtUp: true, accountId: 'a', accountScope: 'account:a', mayWriteCapability: vi.fn(() => false), create };
  maybeRenewTimeRules(client, p, now);
  expect(create).not.toHaveBeenCalled();
  expect(client.mayWriteCapability).toHaveBeenCalledWith('ident4');
  client.mayWriteCapability.mockReturnValue(true);
  maybeRenewTimeRules(client, p, now);
  expect(create).toHaveBeenCalledTimes(1);
  const rules = create.mock.calls[0][3].time_rules;
  expect(rules.transitions).toContainEqual([Date.UTC(2026, 2, 8, 7), -240]);
  expect(rules.transitions).toContainEqual([Date.UTC(2026, 10, 1, 6), -300]);
  expect(rules.covered_until).toBeGreaterThanOrEqual(now + 365 * day);
  fields.time_rules = { ...rules, tz_clock: '000000000005-0001-00000002', covered_until: now + 90 * day };
  maybeRenewTimeRules(client, p, now);
  expect(create).toHaveBeenCalledTimes(1);
  maybeRenewTimeRules(client, p, now + 1);
  expect(create.mock.calls[1][3].time_rules.tz_clock).toBe('000000000005-0001-00000002');
  fields.timezone = 'Asia/Manila';
  maybeRenewTimeRules(client, p, now);
  expect(create.mock.calls[2][3].time_rules.tz).toBe('Asia/Manila');
  expect(create.mock.calls[2][3].time_rules.tz_clock).toBeUndefined();
});

it('checks expired coverage on pageshow without a projection change or network', () => {
  vi.useFakeTimers();
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', new EventTarget());
  const now = Date.UTC(2026, 0, 1);
  vi.setSystemTime(now);
  const fields = { time_rules: { tz: 'Etc/UTC', covered_until: now + 100 * 86400000 } };
  const p = { rows: { system: { a: { fields, exists: true } } } } as unknown as Projection;
  const create = vi.fn();
  const stop = maintainSchedule({
    accountCaughtUp: true, accountId: 'a', accountScope: 'account:a', create, projection: () => p,
    mayWriteCapability: () => true, subscribe: () => () => {},
  });
  try {
    vi.advanceTimersByTime(0);
    expect(create).not.toHaveBeenCalled();
    vi.setSystemTime(now + 500 * 86400000);
    window.dispatchEvent(new Event('pageshow'));
    vi.advanceTimersByTime(0);
    expect(create).toHaveBeenCalledTimes(1);
    expect(create.mock.calls[0][3].time_rules.transitions[0][0]).toBeLessThanOrEqual(fields.time_rules.covered_until);
  } finally { stop(); vi.useRealTimers(); vi.unstubAllGlobals(); }
});

it('waits for account catch-up and remembers rejected writes across reloads', () => {
  const data = new Map<string, string>();
  vi.stubGlobal('localStorage', { getItem: (k: string) => data.get(k), setItem: (k: string, v: string) => data.set(k,v),
    removeItem: (k: string) => data.delete(k) });
  try {
    const create = vi.fn();
    const client = { accountCaughtUp: false, accountId: 'b', accountScope: 'account:b', mayWriteCapability: () => true, create };
    const p = { rows: {} } as Projection;
    maybeRenewTimeRules(client, p, NOW);
    expect(create).not.toHaveBeenCalled();
    client.accountCaughtUp = true;
    for (let i = 0; i < 4; i++) maybeRenewTimeRules({ ...client }, p, NOW + i);
    expect(create).toHaveBeenCalledTimes(1);
    maybeRenewTimeRules(client, p, NOW + 86400000);
    expect(create).toHaveBeenCalledTimes(2);
  } finally { vi.unstubAllGlobals(); }
});
