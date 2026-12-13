// Duals on the lineage fixture's account (IDENTITY §5.4.1, slice D1b), as a device writes them.
import { core } from '../core';
import { accountOps, DEC1, DAY, ME, NOW, type Op, type RemapShape } from './lineage-fixture';

export const DAY0 = DEC1 - 20 * DAY;
export const rowId = (n: number) => `0192f8c2-0000-7000-9000-${n.toString(16).padStart(12, '0')}`;
export const typeOps = (): Op[] => { const t = core.dualTemplate(ME); return t.patches.map((p, i) => [DAY0 + i, 'reltype.set', t.id, p]); };
export const dualRow = (n: number, ends: string[], more: object = {}): Op =>
  [DAY0 + 10 + n, 'relationship.set', rowId(n), { form: 'v2', type_id: core.dualTemplate(ME).id, ends: ends.map((id) => ({ role: 'peer', kind: 'member', id })), visibility: { mode: 'private' }, ...more }];
export const front = (...ids: string[]): Op => [NOW - 1000, 'front.switch', rowId(900), { entries: ids.map((id, i) => ({ subject_type: 'member', subject_id: id, level: 'front', is_primary: i === 0 })) }];

/** `accountOps`, with the v2 patches marked as such. */
export const dualOps = (more: Op[], remaps: RemapShape[] = []): string =>
  JSON.stringify((JSON.parse(accountOps(remaps, more)) as { kind: string; payload: Record<string, unknown>; v: number }[]).map((o) =>
    ((o.kind === 'reltype.set' && !('name' in o.payload)) || (o.kind === 'relationship.set' && 'form' in o.payload) ? { ...o, v: 2 } : o)));
