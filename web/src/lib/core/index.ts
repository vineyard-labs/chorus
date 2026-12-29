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
/** Core `expand::Hidden`: member ids as they read now, but `hidden_fronts` as the front stores them. */
export interface Shown { groups: { rows: string[]; members: string[] }[]; hidden_lists: string[]; hidden_fronts: Record<string, string[]> }

/** IDENTITY §4.9 (core `counting::Group`): votes that count once, by their places; who they count as; whose tap
 *  takes the count away (a member in no group's `taps` adds theirs). */
export interface VoteGroup { votes: number[]; heirs: string[]; taps: string[] }

/** IDENTITY §1.3/§4.2 (core `lineage::Heirs`). `recorded_as` is set when the id reads as anyone else. */
export interface Heirs {
  ids: string[];
  recorded_as: string | null;
  ended: boolean;
  /** Only lineage steps: `lineage::resolve` gives no other `Reason` variant. Widen this when it does. */
  why: { lineage: { remap: string; entry: string; from: string } }[];
}

/** R2r: one `identityResolve` input. Exactly one of `config` (fixture Config) or `projection` +
 *  non-empty `account` (device projection, read through core's one loader). */
export interface IdentityCfg { config?: Json; projection?: Json; account?: string }
/** Optional stage-4 query inputs; an absent key is not asked and stays null in the DTO.
 *  `listed: null` is an unrestricted audience, `[]` is restricted to nobody. */
export interface IdentityQuery {
  deviceSpeakers?: boolean;
  authorshipFront?: string;
  deviceList?: boolean;
  /** Apply the device-only internal chat list and composer restrictions (§5.7). */
  deviceView?: boolean;
  channel?: string | null;
  member?: string | null;
  speakers?: string[] | null;
  listed?: string[] | null;
  /** Members a record in `channel` names (a reaction to take back): `recordedAllowed` answers for all of them. */
  recorded?: string[];
}
/** R2p: what a change to one relationship row does (core `preview::ImpactPreview`), in core's own
 *  sentences. `incomplete_warning` is shown as it comes whenever it is set (D-545). */
export interface ImpactPreview {
  blocking_rows: string[];
  impossible_conditions: string[];
  incomplete: string[];
  incomplete_warning: string | null;
  title: string;
  banner: string[];
  sentences: string[];
  footer: string;
  gains: string[];
  losses: string[];
  conditional: string[];
  display: string[];
  no_access_change: string | null;
  uncertain_warning: string | null;
}
/** `names` (id to name) and `terminology` (word to the account's own) go into the sentences. */
export interface PreviewMoment extends IdentityMoment { names: Record<string, string>; terminology: Record<string, string> }
/** R2r moment: `presence` is a folded `front_system::System`, not a `front_projection::Current`. */
export interface IdentityMoment {
  at?: number;
  presence?: Json;
  reader?: string | null;
  chats?: Json;
  query?: IdentityQuery;
}
/** R2r device resolver DTO: all 13 keys always present; unrequested query results are null. */
export interface IdentityResolution {
  deviceSpeakers?: string[];
  authorship?: SpeakerContext;
  deviceExcluded?: string[];
  deviceList?: Record<string, boolean>;
  recordedAllowed?: boolean;
  counted: Json;
  chatAccess: Json;
  maySpeak: boolean | null;
  side: string[] | null;
  profilePosts: string[] | null;
  audience: 'any' | { only: string[] } | null;
  listed: Json[];
  shown: Json[];
  hiddenLists: string[];
  hiddenFronts: Record<string, string[]>;
  dualGroups: { rows: string[]; members: string[] }[];
  closedCycles: string[][];
  nextExpiryMs: number | null;
}
/** IDENTITY_STEP2 §5: core's `ImpactPreview`, every owner-facing line already worded (§6.3).
 *  Clients show these strings as they are and never derive a line of their own (D-545). */
export interface TypePreview {
  title: string;
  banner: string[];
  sentences: string[];
  footer: string;
  gains: string[];
  losses: string[];
  conditional: string[];
  display: string[];
  incomplete: string[];
  incomplete_warning: string | null;
  no_access_change: string | null;
  blocking_rows: string[];
  total_rows: number;
}
export interface RelationTemplate { id: string; patches: Record<string, unknown>[] }
/** R2r: the four D-540 starter templates keyed by lowercase name (no duality). */
export type RelationTemplates = Record<'contains' | 'dual' | 'equivalent' | 'overseer', RelationTemplate>;

let ready: Promise<void> | null = null;

/** Load the wasm module once. In Node tests pass the bytes. */
export function loadCore(bytes?: BufferSource): Promise<void> {
  if (!ready) ready = (bytes ? init({ module_or_path: bytes }) : init()).then(() => undefined);
  return ready;
}

/** `relationship_view::picker` in core. */
export interface RelationshipPick {
  kinds: string[]; swappable: boolean; role: 'from' | 'to' | 'peer' | null; many: boolean; left: number; groups: boolean;
  /** capabilities (`ident4`) the draft needs */ needs: string[]; patches?: Record<string, unknown>[];
}
/** `relationship_view::rows` in core. */
/** The group a subsystem's switches are for, or what keeps them from being turned (fixtures/subsystem_switches). */
export type SubsystemLink = { group: string } | { relationship: string } | { unlinked: true };

export interface RelationshipView {
  id: string; role: string; outgoing: boolean; label: string; name: string; others: { kind: string; id: string }[]; other_id: string | null;
  title: string; everyone: string; sides: [string, string] | null; members: string[]; groups: boolean; /** capabilities a plain edit needs */ needs: string[];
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
  /** What a recorded member id reads as (IDENTITY §4.2). `rows`: the account's projected
   *  remap rows, `{remaps, entries, members}` (§3.3). */
  lineageResolve: (rows: Json, id: string, writtenAt: number, at: number, reading: LineageReading): Heirs =>
    JSON.parse(wasm.lineageResolve(JSON.stringify(rows), id, writtenAt, at, reading)),
  /** The same for a screen of records in one call, one answer per item. */
  lineageResolveMany: (rows: Json, items: { id: string; written_at?: number }[], at: number, reading: LineageReading): Heirs[] =>
    JSON.parse(wasm.lineageResolveMany(JSON.stringify(rows), JSON.stringify(items), at, reading)),
  /** Which votes count as one (IDENTITY §4.9): each chip is `[member, written at]` per vote, and
   *  gives its groups, by their places in it. */
  countGroups: (rows: Json, chips: [string, number][][], at: number): VoteGroup[][] =>
    JSON.parse(wasm.countGroups(JSON.stringify(rows), JSON.stringify(chips), at)),
  /** What a remap would change, before anything is written (IDENTITY §4.6; core `remap::preview`). */
  remapPreview: (input: Json): Json => JSON.parse(wasm.remapPreview(JSON.stringify(input))),
  /** The id a preview's `contains` lines give a member's own subsystem link (IDENTITY §3.6). */
  containsRowId: (accountId: string, memberId: string): string => wasm.containsRowId(accountId, memberId),
  /** What a member's subsystem switches would act on (IDENTITY §5.6); null without a subsystem.
   *  Only `lib/subsystem-switches.ts` asks (D-443). */
  subsystemLink: (projection: Json, accountId: string, memberId: string, at: number): SubsystemLink | null =>
    JSON.parse(wasm.subsystemLink(JSON.stringify(projection), accountId, memberId, at)),
  /** The shipped Dual type (IDENTITY §5.4.1): its stable id, and the `reltype.set` payloads that
   *  write it, in order, when the account has none yet. */
  dualTemplate: (accountId: string): { id: string; patches: Record<string, unknown>[] } => JSON.parse(wasm.dualTemplate(accountId)),
  /** The Advanced relationship picker: what may be picked, and what the draft writes. */
  relationshipPicker: (input: unknown): RelationshipPick => JSON.parse(wasm.relationshipPicker(JSON.stringify(input))),
  /** Stored relationships as read from one end. Only `lib/relationship-rows.ts` asks. */
  relationshipRows: (input: unknown): RelationshipView[] => JSON.parse(wasm.relationshipRows(JSON.stringify(input))),
  /** Which of our alternates rest in lists and on each front, and the groups they form (IDENTITY
   *  §5.4.1). Only `lib/duals.ts` asks (D-443). */
  identityShown: (projection: Json, accountId: string, at: number): Shown => JSON.parse(wasm.identityShown(JSON.stringify(projection), accountId, at)),
  /** R2r: the device resolver DTO through core's one JSON entry point (IDENTITY_STEP2 row R2r). */
  maybeRenewTimeRules: (input: object): {
    delay: number; tz?: string; start?: number; end?: number;
    payload?: { time_rules: { tz: string; tz_clock?: string; covered_until: number } };
  } => JSON.parse(wasm.maybeRenewTimeRules(JSON.stringify(input))),
  identityResolve: (cfg: IdentityCfg, moment: IdentityMoment): IdentityResolution =>
    JSON.parse(wasm.identityResolve(JSON.stringify(cfg), JSON.stringify(moment))),
  /** R2p: `change` is the whole proposed row, never a patch. Only `lib/identity-device.ts` asks (D-443). */
  identityPreviewRelation: (cfg: IdentityCfg, moment: PreviewMoment, change: Json): ImpactPreview =>
    JSON.parse(wasm.identityPreviewRelation(JSON.stringify(cfg), JSON.stringify(moment), JSON.stringify(change))),
  /** R2r: all four D-540 starter templates, keyed `contains`, `dual`, `equivalent`, `overseer`;
   *  each value is the existing `dualTemplate` shape `{id, patches: [v1, v2]}`. */
  relationTemplates: (accountId: string): RelationTemplates => JSON.parse(wasm.relationTemplates(accountId)),
  /** IDENTITY_STEP2 §5: what saving this whole type snapshot would change (D-534, D-535, D-545).
   *  `moment` carries `names` and `terminology` beside the resolver moment. Only the identity
   *  bridge asks (D-443). */
  identityPreviewType: (cfg: IdentityCfg, moment: IdentityMoment & { names: Record<string, string>; terminology: Record<string, string> }, change: Json): TypePreview =>
    JSON.parse(wasm.identityPreviewType(JSON.stringify(cfg), JSON.stringify(moment), JSON.stringify(change))),
  /** R2r: capability names needed by prefix + ops, filtered to the exact names the server's
   *  welcome acknowledged (`[]` on an older server enables nothing; D-536). */
  needsForOps: (prefix: Json[], ops: Json[], enabledCaps: readonly string[]): string[] =>
    JSON.parse(wasm.needsForOps(JSON.stringify(prefix), JSON.stringify(ops), JSON.stringify(enabledCaps))),
  feedParse: (q: string): Json => JSON.parse(wasm.feedParse(q)),
  /** Who the speaker chip shows before anyone picks, resolved through lineage (SPEC §5.2, D-074). */
  defaultSpeakerForFrontWithLineage: (
    context: SpeakerContext,
    system: FrontSystem | null,
    bodyId: string,
    frontId: string,
    rowsJson: string,
    choices: readonly string[] | null,
    at: number,
  ): string[] =>
    JSON.parse(wasm.defaultSpeakerForFrontWithLineage(
      JSON.stringify(context),
      system ? JSON.stringify(system) : '',
      bodyId,
      frontId,
      rowsJson,
      choices ? JSON.stringify(choices) : '',
      at,
    )),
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
  /** Whether `name` is a valid `:name:` custom emoji token (`emoji::valid_name`). */
  emojiValidName: (name: string): boolean => wasm.emojiValidName(name),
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
