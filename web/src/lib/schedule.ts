import type { Projection, SyncClient } from './sync/client';

const DAY = 86400000;
const RENEW = 90 * DAY;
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
  const tz = typeof fields?.timezone === 'string' ? fields.timezone : 'Etc/UTC';
  const old = fields?.time_rules as { tz: string; tz_clock?: string; covered_until: number } | undefined;
  if (old?.tz === tz && old.covered_until - now >= RENEW) return old.covered_until - now - RENEW + 1;
  // A zone change truncates coverage. Include the old cutoff even after a long offline gap.
  const start = Math.min(now - 366 * DAY, old?.covered_until ?? now);
  const end = now + 400 * DAY;
  const time_rules = {
    version: 1, tz, ...(old?.tz === tz && old.tz_clock ? { tz_clock: old.tz_clock } : {}),
    transitions: transitions(tz, start, end), covered_until: end,
  };
  client.create('system.set', client.accountScope, client.accountId, { time_rules });
  return DAY;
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
