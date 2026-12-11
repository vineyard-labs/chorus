// Typed wrapper over the chorus-core wasm module (crates/chorus-wasm).
// Build the module with `pwsh scripts/build-web-core.ps1`; it lands in ./pkg (git-ignored).
import init, * as wasm from './pkg/chorus_wasm.js';
import type { EffectiveFrontHistory, FoldedFrontSystem, FrontHistoryInterval, FrontSystem, NamedFrontDailyRow, ResolvedFront } from './fronts';
export type { EffectiveFrontHistory, FoldedFrontSystem, FrontHistoryInterval, FrontSystem, ResolvedFront, NamedFront, FrontLayer, FrontPresence, FrontChange, NamedFrontDailyRow } from './fronts';

/** One of our own messages for ticks (D-131); `acked` once the server has stamped it. */
export interface TickMsg { at: number; id: string; authors: string[]; acked: boolean }
export interface ReadMark { member: string; at: number; id: string }
export type Tick = 'pending' | 'saved' | 'read';

export type Json = unknown;

export interface Entity {
  type: string;
  offset: number;
  length: number;
  [k: string]: unknown;
}
/** A parsed message search (core `search::Query`, SPEC §5.3). */
export interface SearchQuery {
  words: string[];
  from: string[];
  in: string[];
  has: string[];
  before: { type: 'ago'; ms: number } | { type: 'date'; date: string } | null;
  after: { type: 'ago'; ms: number } | { type: 'date'; date: string } | null;
  pinned: boolean;
}
/** A message as search filters see it (core `search::Candidate`). */
export interface SearchCandidate {
  text: string;
  cw: string | null;
  authors: [string, string][];
  channel: [string, string];
  at: number;
  mimes: string[];
  link: boolean;
  pinned: boolean;
}
export interface Rich {
  text: string;
  entities: Entity[];
}
export interface Segment {
  offset: number;
  length: number;
  authors: string[];
}
export interface Composed {
  rich: Rich;
  segments: Segment[];
  authors: string[];
  explicit: boolean;
}
export interface MemberColors {
  name: string;
  ring: string;
  tint: string;
  avatar_ink: string;
}

export interface SpeakerContext {
  mode?: 'off' | 'front' | 'latch' | 'member';
  member?: string | null;
  self_member?: string | null;
  fronting?: { member_id: string; is_primary: boolean; level: string }[];
  eligible_fronting?: { member_id: string; is_primary: boolean; level?: string }[] | null;
  last_authors?: string[];
  members: string[];
}

/** IDENTITY §4.2: `record` is whose a record is (honours `past`), `current` who this is now. */
export type LineageReading = 'record' | 'current';
/** IDENTITY §1.3/§4.2 (core `lineage::Heirs`). `recorded_as` is set when the id reads as anyone else. */
export interface Heirs {
  ids: string[];
  recorded_as: string | null;
  ended: boolean;
  why: { lineage: { remap: string; entry: string; from: string } }[];
}

let ready: Promise<void> | null = null;

/** Load the wasm module once. In Node tests pass the bytes. */
export function loadCore(bytes?: BufferSource): Promise<void> {
  if (!ready) ready = (bytes ? init({ module_or_path: bytes }) : init()).then(() => undefined);
  return ready;
}

export const core = {
  version: (): string => wasm.coreVersion(),
  parseMarkup: (src: string, names: Json = {}): Rich => JSON.parse(wasm.parseMarkup(src, JSON.stringify(names))),
  toMarkup: (rich: Rich): string => wasm.toMarkup(JSON.stringify(rich)),
  compose: (src: string, speakers: Json, options: Json, defaults: string[], names: Json = {}): Composed =>
    JSON.parse(
      wasm.compose(src, JSON.stringify(speakers), JSON.stringify(options), JSON.stringify(defaults), JSON.stringify(names)),
    ),
  foldFront: (ops: Json[]): Json => JSON.parse(wasm.foldFront(JSON.stringify(ops))),
  resolveFrontSystem: (system: FrontSystem): Record<string, ResolvedFront> =>
    JSON.parse(wasm.resolveFrontSystem(JSON.stringify(system))),
  foldFrontSystem: (accountId: string, ops: Json[]): FoldedFrontSystem =>
    JSON.parse(wasm.foldFrontSystem(accountId, JSON.stringify(ops))),
  frontEffectiveHistory: (accountId: string, frontId: string, ops: Json[]): EffectiveFrontHistory =>
    JSON.parse(wasm.frontEffectiveHistory(accountId, frontId, JSON.stringify(ops))),
  namedFrontDaily: (intervals: FrontHistoryInterval[], now: number, offsets: [number, number][]): NamedFrontDailyRow[] =>
    JSON.parse(wasm.namedFrontDaily(JSON.stringify(intervals), now, JSON.stringify(offsets))),
  frontDaily: (intervals: Json, now: number, offsets: [number, number][]): Json =>
    JSON.parse(wasm.frontDaily(JSON.stringify(intervals), now, JSON.stringify(offsets))),
  /** Handover delivery, acks, checklists and last-fronted in one call (D-132; core handover.rs). */
  handoverView: (input: Json): Json => JSON.parse(wasm.handoverView(JSON.stringify(input))),
  /** The #tags of Notes messages and the chips over them, most used first (D-132, D-091). */
  noteTags: (messages: { text: string; entities: Entity[] }[]): { tags: string[][]; chips: { tag: string; count: number }[] } =>
    JSON.parse(wasm.noteTags(JSON.stringify(messages))),
  /** What a recorded member id reads as (IDENTITY §4.2). `rows`: the account's remaps, `{remaps}`
   *  until slice I3a's projected rows replace it. */
  lineageResolve: (rows: Json, id: string, writtenAt: number, at: number, reading: LineageReading): Heirs =>
    JSON.parse(wasm.lineageResolve(JSON.stringify(rows), id, writtenAt, at, reading)),
  /** The same for a screen of records in one call, one answer per item. */
  lineageResolveMany: (rows: Json, items: { id: string; written_at?: number }[], at: number, reading: LineageReading): Heirs[] =>
    JSON.parse(wasm.lineageResolveMany(JSON.stringify(rows), JSON.stringify(items), at, reading)),
  /** Whether this wasm build carries `remapPreview` (the `remap-preview` feature, D-108's budget). */
  hasRemapPreview: (): boolean => typeof (wasm as unknown as Record<string, unknown>).remapPreview === 'function',
  /** What a remap would change, before anything is written (IDENTITY §4.6; core `remap::preview`). */
  remapPreview: (input: Json): Json => {
    const f = (wasm as unknown as Record<string, unknown>).remapPreview;
    if (typeof f !== 'function') throw new Error('remapPreview is not in this core build (remap-preview feature)');
    return JSON.parse((f as (json: string) => string)(JSON.stringify(input)));
  },
  feedParse: (q: string): Json => JSON.parse(wasm.feedParse(q)),
  /** Who the speaker chip shows before anyone picks (SPEC §5.2, D-074). */
  defaultSpeaker: (context: SpeakerContext): string[] => JSON.parse(wasm.defaultSpeaker(JSON.stringify(context))),
  defaultSpeakerForFront: (context: SpeakerContext, system: FrontSystem, bodyId: string, frontId = ''): string[] =>
    JSON.parse(wasm.defaultSpeakerForFront(JSON.stringify(context), JSON.stringify(system), bodyId, frontId)),
  /** Who a read marks: `''` (the account), then the members reading with it (SPEC §5.3). */
  readReaders: (perMember: boolean, fronting: { member_id: string; is_primary: boolean; level: string }[]): string[] =>
    JSON.parse(wasm.readReaders(perMember, JSON.stringify(fronting))),
  readReadersForFront: (perMember: boolean, candidates: import('./fronts').FrontPresence[], members: string[]): string[] =>
    JSON.parse(wasm.readReadersForFront(perMember, JSON.stringify(candidates), JSON.stringify(members))),
  /** Members whose read mark is before the message `(at, id)`. */
  readUnseenBy: (at: number, id: string, marks: { member: string; at: number; id: string }[]): string[] =>
    JSON.parse(wasm.readUnseenBy(at, id, JSON.stringify(marks))),
  /** Ticks of our own messages (D-131): our members' marks, then other accounts' clamped marks. */
  ticksFor: (msgs: TickMsg[], memberMarks: ReadMark[], foreign: ReadMark[]): Tick[] =>
    JSON.parse(wasm.ticksFor(JSON.stringify(msgs), JSON.stringify(memberMarks), JSON.stringify(foreign))),
  /** A message search box → query (SPEC §5.3); throws `{"pos","message"}` JSON on a bad one. */
  searchParse: (q: string): SearchQuery => JSON.parse(wasm.searchParse(q)),
  /** Indexes of the candidates the query matches (the server's search agrees). */
  searchFilter: (query: SearchQuery, candidates: SearchCandidate[], context: { now: number; tz_offset_min: number }): number[] =>
    JSON.parse(wasm.searchFilter(JSON.stringify(query), JSON.stringify(candidates), JSON.stringify(context))),
  feedFilter: (ast: Json, items: Json[], context: Json): number[] =>
    JSON.parse(wasm.feedFilter(JSON.stringify(ast), JSON.stringify(items), JSON.stringify(context))),
  /** One account's members → their handles (D-126, core handles.rs). */
  memberHandles: (input: Json): Record<string, { default: string; claimed: string[]; shown: string }> =>
    JSON.parse(wasm.memberHandles(JSON.stringify(input))),
  /** What one account may do in a space (D-133): core's permission rule over the levels; see docs/handoff/d133-clients.md. */
  spacePerms: (levels: Json): string[] => JSON.parse(wasm.spacePerms(JSON.stringify(levels))),
  adaptColor: (color: string, dark: boolean, intensity: 'off' | 'subtle' | 'vivid' = 'subtle'): MemberColors =>
    JSON.parse(wasm.adaptColor(color, dark, intensity)),
  hlcTick: (last: string, node: number, now = Date.now()): string => wasm.hlcTick(last, node, now),
  hlcObserve: (last: string, node: number, remote: string, now = Date.now()): string =>
    wasm.hlcObserve(last, node, remote, now),
};
