import { core } from './core';
import type { Projection, SyncClient } from './sync/client';

const DAY = 86400000;
type Writer = Pick<SyncClient, 'accountId' | 'accountScope' | 'mayWriteCapability' | 'create'>;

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
  if (!client.mayWriteCapability('ident4')) return DAY;
  const fields = p.rows.system?.[client.accountId]?.fields;
  const input = { now, timezone: fields?.timezone, time_rules: fields?.time_rules };
  const plan = core.maybeRenewTimeRules(input);
  if (!plan.tz) return plan.delay;
  const result = core.maybeRenewTimeRules({
    ...input, transitions: transitions(plan.tz, plan.start!, plan.end!),
  });
  if (result.payload) client.create('system.set', client.accountScope, client.accountId, result.payload);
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
