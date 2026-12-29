# Identity resolver fixtures

The conformance contract for `chorus_core::identity` (`docs/IDENTITY.md` §11.5): one JSON file per
area, each a `description` and a list of `cases`. They are written by hand from the document's
rules — not blessed from the resolver — so a case that disagrees with the code is a bug in one of
them, and the diff says which.

They name no Rust type, so the wasm (web vitest) and UniFFI (Android JVM) conformance runs carry the
same files through the real bridges. `identity::conformance` and `chorus-core/tests/identity.rs` run
every case; the bridges export the whole resolver as `identityResolve` plus lineage, the remap
preview and the templates, and their runners (`web/src/lib/core/identity.test.ts`,
`android/core-bridge/.../IdentityConformanceTest.kt`) run both the call cases below and every
resolver case (including `contains/*.json`, `access/*.json`, `relations/*.json` except the
projection-only `relations/dual_groups.json`, and `effects/conditions.json`) through
`identityResolve`. The resolver runner compares all 13 DTO keys and maps each fixture `queries`
entry onto the optional `moment.query` fields, with unrequested query results null.

| File | Pins |
| --- | --- |
| `contains/*.json` | stage 3 with containment only: §5.3 steps 1–5, §5.4's Contains template, §5.6's pref fallback and cycles |
| `access/*.json` | stage 4: §5.3 step 5's pools, D-097/D-098/D-110/D-155 chats, §5.6's per-subsystem switches, §5.9's profile posts, §4.5's maintainer (`maintainer.json`) |
| `worked/r05.json` | §12.4's worked example (a subsystem inside a subsystem) |
| `lineage/current_and_reversed.json` | §4.2 Current through stage 3: a relation end reads as its heir; a reversed remap applies nowhere |
| `lineage/*.json` (call cases) | §4.2's fold through `lineage_resolve` / `lineage_resolve_many`: D-270's bounded example, chains and `recorded_as`, `past: both`, swaps, ended |
| `lineage/count_groups.json` (call cases) | §4.9: which of our reactions under one emoji count as one, and whose tap takes them away (`identity::counting`). `fixtures/reaction_counts.json` pins the rest, from ops to the chip's label and a tap, in Rust, web and Android |
| `remap_preview/*.json` | §4.6's preview, step 1's subset (§4.11): one entry per mode, a past date with switches after it, a bounded remap, a swap, a local remap inside a shared subsystem group, conflicts, a maintainer (§4.5) |
| `held/ledger.json` | §8's ledger, op by op (`tests/suite/identity_held.rs`) |
| `held/ui_cards.json`, `place_trash.json`, `sync_issues.json` | what the held-changes screens say and write, for both apps; each file says its own format; every view in them is core's answer to the log beside it |

## A call case

A case with `call` is JSON in, JSON out through the `chorus_core::api` function every bridge wraps
(`lineageResolve`/`lineage_resolve`, …), so the three runtimes compare the same strings:

```json
{
  "name": "what it is",
  "why": "the rule it pins",
  "call": "lineage_resolve",       // or lineage_resolve_many, count_groups, remap_preview
  "input": { ... },                // the call's arguments, below
  "expect": { ... }                // the parsed answer
}
```

- `lineage_resolve`: `{rows, id, written_at, at, reading}` → `{ids, recorded_as, ended, why}`.
  `rows` is `{remaps, entries, members}`, the account's projected `remap`, `remap_entry` and
  `remap_member` rows (§3.3; `identity::lineage::from_rows`). `reading` is `record` or `current`.
- `lineage_resolve_many`: `{rows, items: [{id, written_at?}], at, reading}` → one answer per item.
  `written_at` is optional and defaults to 0, a record from before every remap (`Current` ignores it).
- `count_groups`: `{rows, chips, at}` → per chip its groups, `[{votes, heirs, taps}]`. A chip is a list of
  `[member, written_at]`; `votes` are places in it, `heirs` is empty for a vote that counts as recorded,
  `taps` are the members whose tap takes the group away.
- `remap_preview`: `{config, at, presence, chats, inputs, remap}` → the preview
  (`identity::remap::Preview`): `settled`, `rounds`, `members`, `swapped`, `gains`, `losses`, `dangling`,
  `converging`, `handles`, `conflicts`, `bounded`, `fronting`, `past_switches`, `export_first`.
  Every key is always present (`bounded` is null without `until_at`); `gains` are sorted by
  (`what`, `id`, `heir`, `via`) and `losses` by (`what`, `id`, `member`), with `what` in the order
  chat, private_chat, contains, relation, list, group, sticky, notify_rule. A gain's `count` is
  present for `notify_rule` only. `conflicts` list overlaps (in remap order), then `missing`, then
  row conflicts by relation id, then `also_inside` in entry order.
  A chat's gains and losses name everyone of ours who can see it, through the subsystems it lists
  too; `via` is the `from` id that brought the heir in, else the listed member it is reached through.
  `inputs.archive` (member id → bool) is the person's own archive ticks: each wins over the default
  `ticked`, and one for a member without an archive row is ignored.
  `past_switches` has one row per member and set of heirs, by earliest switch.

## A case

```json
{
  "name": "what it is",
  "why": "the rule of docs/IDENTITY.md it pins",
  "config": { ... },           // identity::Config (§1.2)
  "at": 100,                   // the moment, in ms
  "presence": { ... },         // a front_system::System: who is present where
  "chats": { ... },            // identity::access::Chats, for the stage-4 queries
  "reader": null,              // "Read as", devices only
  "expect": {
    "counted": { ... },        // the whole stage-3 value (§1.3)
    "closed": [["a", "b"]],    // §1.6 closed cycles; omitted when there are none
    "queries": [ { "call": "chat", "channel": "dg", "expect": { ... } } ]
  }
}
```

`presence` is the folded `System`, not a `front_projection::Current`: the loader resolves it, which
is what stage 2 does anyway (`presence::resolve` wraps `System::resolve`). A front that should
behave like today's unconfigured Body needs `"authorship_layers": null` and
`"notification_layers": null`; `front_system::Front`'s serde defaults are the *new front* ones.

`expect.counted` is compared whole: `here`, `edges`, `present_edges`, `shown`, `present`,
`authorship_layers_unset`, `hidden_fronts`, `hidden_lists`, `exclusive_set_aside`. Empty maps, lists
and vectors are omitted (`skip_serializing_if`), so `"present"` is always present (Body's five
purposes always are) and `"edges"` may be missing.

`present` is `{front: {purpose: pool}}` for every front the presence resolved: the default speaker
and the readers read a named front's pool as well as Body's.

`authorship_layers_unset` names the fronts whose `authorship_layers` are unconfigured (D-080): today's
default speaker prefers the `front` layer for those and the listed order otherwise, so a consumer
needs that flag beside the pool.

`expect.queries[].call` is one of `chat` (fields: `channel`, optional `reader`), `may_speak`
(`channel`, `member`), `side` (`speakers`), `profile_posts` (`member`), `audience` (optional `listed`;
the value is `"any"` or `{"only": [...]}`).

## Reading an answer

Reason (`§1.5`) objects are `{"here": {front, layers}}`, `{"edge": {relation, reltype, effect,
from, to}}`, `{"listed": {chat, member}}`, `{"default": {rule}}` or the string `"read_as"`. A pool
entry is `{"member", "layers", "primary", "why"}`: recorded seeds first and then breadth-first
discovery (§1.3), each with the layer it is recorded in (none for an inferred entry) and whether it
is primary (never, for an inferred one, §1.4). `layers` and `primary` are written only when set.

`chat_exclude:<channel>` prefs are applied through lineage (`Current`), thread parent chains
(up to D-442's 32 levels) and `inseparable` closure; the hard/soft split is §5.7/D-264. A row's
`condition` is evaluated through `identity::condition` (§5.3 step 1).

An edge is `{from, to, relation, reltype, kind, transitive}`; `transitive` is the deciding type's
flag, because §5.3 step 5 lets a path use at most one edge whose flag is false.

`default` rules stage 4 uses: `hide_private`, `hide_private_off`, `not_limited`, `shared_space`,
`thread_parent`, `malformed`, `archived_channel`, `deleted_channel`, `too_deep` (a thread chain
deeper than D-442's 32 levels; `access/depth.json`).

Edge lists are sorted by `(to, from, relation)`; `side` and `closed` are sorted. `kept` and
`speakers` are in `kept_to`'s order: the listed members as listed, then everyone inside them,
breadth-first (`with_parts`' append order).

## Adding a case

Write what the document says, not what the resolver prints. If they disagree, re-derive from the
document before changing either; a deliberate change to a pinned answer is a decision entry, not an
edit.

## Held changes (`held/`)

`held/ledger.json` pins the I2 held-changes ledger (`identity::held::fold`, `docs/IDENTITY.md` §8,
§4.3, §4.10; slice I2a1). Each case is an account's acked ops as full envelopes and the ledger's
answer: `t_held`, the items (sorted by item id, with reason, detail, `decided_by`, `at_ingest` and
the winning resolution), the ops the front fold leaves out, the replacements it takes in, and the
ops D-262 may erase. They are op-level cases with their own runner
(`crates/chorus-core/tests/suite/identity_held.rs`, which also replays each case reversed and rebuilt from
its evidence); the resolver runner skips the directory, as it does `lineage/records/`. The ids and
clocks are spelled out by a script; the expectations were written by hand from the rules.

The other three are what the held-changes screens say and write (§8.5, both apps). A case's `core` is an account's log and
what the device went through, and its `input.view` and `input.can_erase` are what core then answers: they are taken from
core, never written by hand. `crates/chorus-core/src/replica/held/tests/fixtures.rs` builds each from its log and compares
all of it; to add a case, write its log, run that test and take what it prints. What the apps say to it (`expect`) is
written by hand from the document.

## External `one_shown` and the release planner (`effects/`)

`effects/one_shown_external.json` pins `identity::expand::one_shown_external(r, surface)` (`IDENTITY.md`
§1.3, §1.6 §3 `others`, §5.2-5.3, §5.4.1, §6.7, D-538; slice R2f1). Each case is a JSON `config`
(`identity::Config`), `rows` (the released revision's viewer-eligible relation row ids), `at`,
`front` (the released view per granted front, as `notify::Seen` values; a `someone` entry is
anonymous presence), `surface` (`{"kind": "reveal","front":.,"candidates":[.]}` or
`{"kind":"directory","open":[.]}`) and `expect` (the sorted hidden member ids). The released
snapshot is viewer-scoped: the release builder normalizes an audience the viewer may see to a
public mode (`{"mode":"server"}`; `all` is accepted too) and keeps hidden ends absent/private;
every other audience value fails closed, so a raw friends/followers/buckets value is never treated
as visible. Private relation rows and private remaps are excluded before claims, hidden
member/group/state ends and hidden condition names are ineligible even under `not`, and a condition
reads only `front` (with the `Reveal`'s own front reading its planned `candidates`). Anonymous
`Someone` presence satisfies `present(anyone)` in its layer (including under negation) without a
fake member id, and never a named member/group test. Reveal candidates are expanded through the
released lineage (like the resolver's recorded front entries), preserving recorded entry order
and primary rank across co-heir siblings. Viewer filtering precedes claims: the surviving rows then
go through the canonical `live_rows` + `exclusivity` eligibility and `display_rules`, so exclusive
set-aside, unreciprocated reciprocal units, degenerate rows, D-538 co-heir siblings and connected
Dual components match the account's own resolver.

`effects/release_plan.json` pins `identity::release::plan` (`IDENTITY.md` §10.2, D-197, D-531;
slice R2f1). Each case is a `release::PlanInput` to `release::PlanOutput` JSON pair: caller-supplied
acceptance times, switch `occurred_at`, explicit UTC boundary instants and offset schedule
(`TimeRules`), persisted draws/stored schedules, follow/space paths, fact old/pending/current
eligibility and full `Observable` revisions (`entries` in order, D-267 `LayeredView`, states,
stuck, selector manifest, directory visibility, count partition) on follower and space paths, and
D-531 waiting rows in typed `notify::Seen` / `LayeredView` / status form with per-planned-entry
provenance (`planned_allowed` / `planned_layers_allowed`, including the layer). A `switch` fact's
follow path uses the shared `notify::due_at` occurred-time/late-arrival rule, while identity facts
and the space’s own path use acceptance + settle + delays. Each reader’s follow keeps its
late-arrival draw when the space takes the latest due. `StoredSchedule` is keyed by
`(id, space, reader, path)`; persisted draws are selected before dues, and persisted floors/dues
are lower bounds across paths/spaces/readers and rebuilds. Shared-space withholding is explicit
(`Withheld.space`); a skipped/ineligible space is never in `space_observables` even beside a
permitted follow release. It pins last-row deletion/expiry/privatization cleanup, time-only
boundaries, per-cause/per-front floors, latest-due joining across follow and space paths, persisted
draws (including mismatched `Fact.draws` vs `StoredSchedule.draws`), stale pending/journal schedule
floors never shortening a reveal, loss-only pending preservation with typed layer/Someone/status
narrowing (statuses intersect named narrowed members; an unrelated `Someone` or wrong layer never
anonymizes another planned entry), empty removal vs drop (`removes_released`), state-only,
stuck-only, layered-only and same-members order-only releases, and that no due is shorter than
its applicable schedule. A displayed state stays until its own change is due while the
member remains named. A condition can only use layers shown on the front it tests.

Both files are op/planner-level cases with their own runner
(`crates/chorus-core/tests/suite/identity_release.rs`); the resolver runner
(`crates/chorus-core/src/identity/conformance.rs`) skips them, as it does `lineage/records/` and
`held/`.
