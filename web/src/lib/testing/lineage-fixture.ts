// An account whose members changed, projected by the real core from real ops (IDENTITY §4, slice I3d).
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import type { Projection } from '../sync/client';

const id = (n: number) => `0192f8c2-0000-7000-8000-${n.toString(16).padStart(12, '0')}`;
export const ME = id(0xacc);
export const DAY = 86_400_000;
/** 1 Dec 2026, noon UTC: when the fixture's remaps start unless they say otherwise. */
export const DEC1 = Date.parse('2026-12-01T12:00:00Z');
export const NOW = Date.parse('2026-12-12T12:00:00Z');
export const who = { wren: id(0xb1), ember: id(0xb2), ash: id(0xb3), kit: id(0xb4), moss: id(0xb5), kai: id(0xb6) } as const;
type Name = keyof typeof who;

export interface Change { from: Name[]; to?: Name[]; mode: string; past?: string }
export interface RemapShape { at?: number; until?: number; changes: Change[]; reversed?: boolean }
/** `scope`: our account's unless it says otherwise. */
export type Op = [at: number, kind: string, entity: string, payload: object, scope?: string];

export const remapId = (n: number) => id(0xc00 + n);
export const entryId = (remap: number, n: number) => id(0xd00 + remap * 16 + n);

export function remapOps(remaps: RemapShape[]): Op[] {
  return remaps.flatMap((r, i): Op[] => [
    [NOW - DAY + i, 'remap.create', remapId(i), {
      effective_at: r.at ?? DEC1, until_at: r.until ?? null, scope: 'partial',
      entries: r.changes.map((c, k) => ({
        id: entryId(i, k), from: c.from.map((n) => who[n]), to: (c.to ?? []).map((n) => who[n]), mode: c.mode,
        past: c.past ?? (c.to ? 'heirs' : 'keep'), counts: 'merged', handles: 'keep',
      })),
    }],
    ...(r.reversed ? [[NOW - DAY / 2, 'remap.reverse', remapId(i), { reversed: true }] as Op] : []),
  ]);
}

export const memberOps = (): Op[] => Object.entries(who).map(([name, entity], i) => [DEC1 - 30 * DAY + i, 'member.create', entity, { name: name[0].toUpperCase() + name.slice(1), color: '#C0694E' }]);

export const asOps = (ops: Op[]) => ops.map(([at, kind, entity_id, payload, scope = `account:${ME}`], i) => ({
  id: id(i + 1), scope, kind, entity_id, payload, v: 1, device_at: at, tz_offset_min: 0,
  hlc: `${at.toString(16).padStart(12, '0')}-0000-00000001`,
}));

export function replicaOf(ops: Op[]): WebReplica {
  const replica = new WebReplica('fixture', 1);
  replica.absorb(JSON.stringify(asOps(ops)), '[]');
  return replica;
}

/** The members, these remaps and `more` as this device projects them. */
export const projected = (remaps: RemapShape[], more: Op[] = []): Projection =>
  JSON.parse(replicaOf([...memberOps(), ...remapOps(remaps), ...more]).projection()) as Projection;

export const nameOf = (x: string): string => { const n = Object.entries(who).find(([, i]) => i === x)?.[0]; return n ? n[0].toUpperCase() + n.slice(1) : 'Someone'; };
