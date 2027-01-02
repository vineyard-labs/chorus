// Core calls that only the shared fixtures make through wasm. They are in a core of their own (web/build-core.mjs,
// `fixtures` in crates/chorus-wasm), which the app neither imports nor ships.
import { readFileSync } from 'node:fs';
import init, * as wasm from '../../../fixture-core/chorus_wasm.js';
import type { Heirs, Json, LineageReading } from '../core/index';
import type { EffectiveFrontHistory, FoldedFrontSystem, FrontSystem, ResolvedFront } from '../core/fronts';

export const loadFixtureCore = async (): Promise<void> => {
  await init({ module_or_path: readFileSync(new URL('../../../fixture-core/chorus_wasm_bg.wasm', import.meta.url)) });
};

export const fixtureCore = {
  validateOp: wasm.validateOp,
  foldFront: (ops: Json[]): Json => JSON.parse(wasm.foldFront(JSON.stringify(ops))),
  resolveFrontSystem: (system: FrontSystem): Record<string, ResolvedFront> =>
    JSON.parse(wasm.resolveFrontSystem(JSON.stringify(system))),
  foldFrontSystem: (accountId: string, ops: Json[]): FoldedFrontSystem =>
    JSON.parse(wasm.foldFrontSystem(accountId, JSON.stringify(ops))),
  frontEffectiveHistory: (accountId: string, frontId: string, ops: Json[]): EffectiveFrontHistory =>
    JSON.parse(wasm.frontEffectiveHistory(accountId, frontId, JSON.stringify(ops))),
  lineageResolve: (rows: Json, id: string, writtenAt: number, at: number, reading: LineageReading): Heirs =>
    JSON.parse(wasm.lineageResolve(JSON.stringify(rows), id, writtenAt, at, reading)),
};
