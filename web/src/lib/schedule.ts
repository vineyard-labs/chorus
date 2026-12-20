import { core } from './core';
import type { Projection, SyncClient } from './sync/client';

const DAY = 86400000;
type Writer = Pick<SyncClient, 'accountCaughtUp' | 'accountId' | 'accountScope' | 'mayWriteCapability' | 'create'>;
type Attempt = { zone: string; clock?: string; until: number; retry: number };
const attempts = new WeakMap<Writer, Attempt>();

// Intl is only used to author the explicit schedule. All readers use core's stored offsets.
function transitions(tz: string, start: number, end: number) {
  const format = new Intl.DateTimeFormat('en-US', { timeZone: tz, timeZoneName: 'longOffset' });
  function offset(at: number) {
    const zone = format.formatToParts(at).find(part => part.type === 'timeZoneName')?.value;
    if (zone === 'GMT') return 0;
    const match = zone?.match(/^GMT([+-])(\d\d):(\d\d)$/);
    if (!match) throw new RangeError('Unsupported offset');
    return (match[1] === '-' ? -1 : 1) * (+match[2] * 60 + +match[3]);
  }
  let last = offset(start);
  const result = [[start, last]];
  for (let lo = start; lo < end - 1;) {
    const next = Math.min(lo + DAY, end - 1);
    const value = offset(next);
    if (value !== last) {
      let hi = next;
      while (hi - lo > 1) {
        const mid = Math.floor((lo + hi) / 2);
        if (offset(mid) === last) lo = mid;
        else hi = mid;
      }
      result.push([hi, value]);
      last = value;
    }
    lo = next;
  }
  return result;
}

export function maybeRenewTimeRules(client: Writer, p: Projection, now: number): number {
  if (!client.accountCaughtUp || !client.mayWriteCapability('ident4')) return DAY;
  const fields = p.rows.system?.[client.accountId]?.fields;
  const input = { now, timezone: fields?.timezone, time_rules: fields?.time_rules };
  const plan = core.maybeRenewTimeRules(input);
  const key = 'chorus.schedule.' + client.accountId;
  let last = attempts.get(client);
  try {
    const saved = localStorage.getItem(key);
    if (saved) last = JSON.parse(saved);
  } catch { /* Storage blocked. Keep the in-memory guard. */ }
  const old = fields?.time_rules as { tz: string; tz_clock?: string; covered_until: number } | undefined;
  if (last && old?.tz === last.zone && old.tz_clock === last.clock && old.covered_until >= last.until) {
    attempts.delete(client);
    try { localStorage.removeItem(key); } catch { /* storage blocked */ }
    last = undefined;
  }
  if (!plan.tz) return plan.delay;
  if (last?.zone === plan.tz && last.clock === old?.tz_clock && last.retry > now) return Math.min(DAY, last.retry - now);
  const result = core.maybeRenewTimeRules({
    ...input, transitions: transitions(plan.tz, plan.start!, plan.end!),
  });
  if (result.payload) {
    const attempt = { zone: plan.tz, clock: old?.tz_clock, until: result.payload.time_rules.covered_until, retry: now + DAY };
    attempts.set(client, attempt);
    try { localStorage.setItem(key, JSON.stringify(attempt)); } catch { /* storage blocked */ }
    client.create('system.set', client.accountScope, client.accountId, result.payload);
  }
  return result.delay;
}

export function maintainSchedule(client: Writer & Pick<SyncClient, 'projection' | 'subscribe'>) {
  let timer: ReturnType<typeof setTimeout>;
  function check() {
    let delay = DAY;
    const p = client.projection();
    try {
      if (p) delay = maybeRenewTimeRules(client, p, Date.now());
    } catch (error) {
      console.warn('Could not renew system time rules', error);
    }
    clearTimeout(timer);
    timer = setTimeout(check, Math.min(DAY, delay));
  }
  function refresh() {
    clearTimeout(timer);
    timer = setTimeout(check, 0);
  }
  const stop = client.subscribe(refresh);
  document.addEventListener('visibilitychange', refresh);
  window.addEventListener('pageshow', refresh);
  refresh();
  return () => {
    stop();
    clearTimeout(timer);
    document.removeEventListener('visibilitychange', refresh);
    window.removeEventListener('pageshow', refresh);
  };
}
