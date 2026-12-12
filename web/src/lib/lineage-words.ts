// What happened to a member, as their profile says it (slice I3d): one line per change of a remap
// that names them. Loaded with the profile's Lineage block, not with the app.
import { andNames, dateText, type Change } from './lineage';

/** Null for a mode this version does not know: core leaves such a remap out too. */
export function lineageLine(e: Change, me: string, nameOf: (id: string) => string): string | null {
  const on = dateText(e.effective_at);
  const until = e.until_at === null ? '' : `, until ${dateText(e.until_at)}`;
  const from = andNames(e.from.map(nameOf));
  const to = andNames(e.to.map(nameOf));
  switch (e.mode) {
    case 'dormant': return `Dormant since ${on}${until}`;
    case 'unknown': return `Unknown since ${on}${until}`;
    case 'ended': return `Lineage ended ${on}${until}`;
    case 'shared': return `Shares a lineage with ${andNames([...new Set([...e.from, ...e.to])].filter((id) => id !== me).map(nameOf))} since ${on}${until}`;
    case 'recreated':
    case 'replaced':
      if (e.from.length === 1 && e.from[0] === me) return `Became ${to} on ${on}${until}`;
      // the heir's own side; with an end it says both days
      if (e.from.length === 1 && e.to.length === 1 && !until) return `Was ${from} until ${on}`;
      return `${from} became ${to} on ${on}${until}`;
    default: return null;
  }
}
