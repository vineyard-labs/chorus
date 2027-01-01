# Chorus — the identity model (track I)

The design for R01–R06 with R08 and R09 (`docs/DECISIONS_REVISIT.md`), turned from
`docs/handoff/revisit-plan.md` §4 into something to build. Phase I0; written 2026-11-15 by
claude-opus-5.5 from the code at `378c607`; revised for I0b by GPT-6.1-sol against the current
checkout, including follow-up `4c7f4df`; revised again for I0c by claude-opus-5.5 after the second
review (2026-11-16); revised 2026-11-17 by claude-opus-5.5 with the owner's answers, D-260 to
D-270 (§15 marks each point Decided). Its decisions are D-180 to D-208 (§14; the draft's
D-180–D-195 numbers are retained), for the
orchestrator to paste into DECISIONS.md.

What the owner chose, in one paragraph (the worksheet is the source): one alter may sit in several
layers of one front, with none, one or several primaries; locks guard our edits and frontstuck is
part of the status; layers follow layers; a late offline switch is held only when it clashes. A
remap is a point in time where lineage breaks and new members map onto old; it confers access, can
be previewed and reversed, and converging members choose merged or split counts. Relations are
hard rules the server enforces (Duality, Equivalent, Overseer as the owner defined them). A blend
is its own member, a reusable state or a preset, and never acts beside its parts. Subsystems keep
today's behaviour, with "parts come with it" a per-subsystem switch. View conditions are soft. A
friend who may see a blend sees an ordinary member, everything new starts "only us", and nothing
new changes for a follower at the real time of a switch. An out-of-date device is read-only once
an account uses the new model. Inside the track: small wins (I1), remap (I3), relations (I4),
blends (I5), layers (I6), views (I7); Android first, then web; Advanced unless obviously Basic.

**Revised 2026-12-11 (D-520 to D-522), claude-opus-5.5.** The owner's system is planning a remap
soon. Remap (I3) is now built before E4 and before I2: heirs use today's plain profile cards and
move to E4's sealed cards when E4 lands (§4.8), and nothing is held until I2 (§4.11). Any number of
members may contain the same subsystem group (§5.3, §5.6). A shipped **Dual** template records the
owner's duals (§5.4.1). The work is split in two steps (§13.1): step 1 records remaps and duals
accurately (dated, previewed, shown correctly in history and lists, on web and Android together);
step 2 makes duals and subsystems change who sees and speaks.

**Revised 2026-12-14 (D-533 to D-540), gemini-4-neon.** Custom relationships are the
universal abstraction for parts; Duals and subsystems are templates (UI sugar) over one engine (§5).
Step 2 (§13.2, full spec and copy catalogue in [IDENTITY_STEP2.md](IDENTITY_STEP2.md)) widens the
engine to act for every type (after the I3f lineage-access bridge), extends Basic name-only custom
types and adds Advanced effects, priority, row conditions and plain-sentence situational previews
(including existing-row previews preserving per-row overrides), wires chat exclusions (§5.7),
per-subsystem switches (`ident1`, keeping D-441 1-level own-device and D-452 external profile posts),
external `others`-scope release (§10.2), I2 held changes (§8, with a pure op-log turn-on watermark
and frozen `front.change` v2 for replacements while I6 takes v3 and keeps `hold_late`), and the
maintainer (§4.5, own capability `ident4m`). Merged reaction counts (I3g, D-564) and the first version of
sharing a remap with friends (I3x, §4.8, D-565 to D-567) are built. Merged poll tallies follow after step 2.

Words used below:

- **Recorded presence** (*P*): who is in which layers of which front at a time, folded from the
  log exactly as switched, with held ops left out (§8). This is what D-102 calls "the front as
  switched".
- **Here**: in Body's `access` pool (§1.4): the layers whose members' private chats show. Today
  that is Fronting and Co-conscious, hard-coded (`chat-list.ts` `hereIn`, `ChatOrganize.here`,
  `access::read::CurrentView::new`, formerly `search_view`); with D-260 its default is the account's fronting layers.
- **Fronting layers** (D-260): the layers that count as "fronting", an account setting naming
  layers (pref `identity.fronting_layers`, §3.2), default Fronting and Co-conscious. Member
  counts, the fronting list and the default `chat_alerts` and `access` pools read it (§1.4).
- **Edge**: one directed pair of the account's own members carrying one effect, made from a
  relation row (§5.3).
- **Counted**: who counts for an effect after edges are applied (stage 3).
- **Heir**: what a recorded member id reads as after remaps (stage 1).
- **On the model**: an account whose `needs` holds an identity level (§11.1).

---

## 0. Where the plan was wrong or incomplete

Checked against the code; each is fixed in the section named.

1. **"Default as today" for subsystems is not "display only".** D-110 (owner, 2026-11-02) already
   makes a chat that lists a subsystem member everyone's inside it, recursively and never upward:
   the server's D-098 speaker rule and DM pings (`access::identity`), its
   current-front search (`access::read::CurrentView::channel_visible`), web `subsystems.ts chatMembers` and
   Android `Subsystems.including`. The plan's Contains template turned on only `side`. Today's
   defaults are `see` and `act` toward the subsystem on and `side` on; of the rest only R05's new
   profile listing is on (§5.6).
2. **One subject once per front.** `front_system::normalize` keeps each subject once and one
   primary, `front_history::apply` treats Add as a move, and `System::resolve` normalizes `own`
   again. Several layers and several primaries need a `front.change` v3 entry shape (`layer_ids`, with `layer_id`
   kept as the first for adapters on upgraded readers), v3 Add/Remove that add or take away layers, and
   a per-front marker so `resolve` does not strip a second primary (§7.1).
3. **New fields can't ride on existing ops.** `op::validate` refuses an unknown field on Create/Set
   kinds and `model::apply_op` then counts the whole op as opaque, so an old core would lose every
   field of a `member.set` that also carried `composition`. `op::CURRENT_V` is global. New fields
   go in separate entity patches at `v: 2`; timeline events carry complete payloads. `KindSpec` gets a per-kind
   version (§3.1).
4. **The SYNC §5.3 cycle guard stays.** It cuts `parent_id` cycles so the group tree, subsystem
   units and D-126 handle paths have a tree. It is not about effects and the bounded iteration
   doesn't replace it. Containment closure is monotone: it always settles, at any depth (D-012),
   so no limit applies to it (§1.6, §5.6).
5. **Lineage needs no fixed point.** Within one remap the entries are one simultaneous
   substitution (a swap is a permutation); across remaps they compose in a total order. Nothing
   loops. The bounded iteration R02 asks for is the whole resolver run with the remap applied
   (`remap::preview`), and two remaps written without seeing each other are held (§4).
6. **"The later one (by HLC) is held" → by `seq`.** The server's arrival order is the only one
   every replica shares for acked ops, it is what "late" means for switches, and it makes holding
   final at ingest. HLC can rank a write that arrived first, which other surfaces may already have
   used (§1.6, §8.2).
7. **The clash test can't be §5.7 without its window.** Without a window every concurrent pair
   with different results would clash: a phone offline all day would clash with every switch made
   meanwhile. The test is narrower and exact (§8.2), and starts only at the account's turn-on, so
   existing review cards are unchanged.
8. **Exclusion had no record.** Stage 4's "an explicit exclusion beats any inclusion" (R01's Chat
   Xa) needs one: `chat_exclude:<channel>`, an account pref (§5.7). It is matched against who is
   **here**, not the expanded `see` set, or any `see` relation toward an excluded member would hide
   chats.
9. **A blend's audience stored as its own goes stale.** A part narrowed on one device leaves the
   copy on the blend wider until some device rewrites it, and two offline devices can disagree.
   The server evaluates widen/narrow and loosen/tighten per viewer from plain fields when it reads
   and when it reveals (§6.4).
10. **`one_shown` for other accounts can't use real presence.** A directory that showed "the half
    who is here" would change at the real time of a switch (R08). For other accounts it is judged
    from what that account was revealed, else a fixed lead half (§5.4, §10).
11. **Cards are one per subject** (ENCRYPTION §4.5). "Cards for an old id resolve to the heir"
    would show the heir to viewers who can't see it. Heirs need their own card variant, delivered
    only where both ends are visible (§4.8).
12. **A dangling D-098 chat must not edit `member_ids`.** An empty list means "unrestricted", so
    dropping an ended member would open the chat to the whole system. Lineage leaves the list
    alone; the kept set empties and the chat closes for us (§4.5).
13. **Message-level `members` audiences are never expanded today** (DATA_MODEL §7.1, UI11b note;
    `CurrentView::audience`, web `hidden.ts`). The resolver keeps them on recorded presence (§1.4);
    the one widening path besides lineage is an explicit `see_messages` effect (D-265, §1.4).
14. **The `access` pool is hard-coded.** Private chats read Fronting and Co-conscious of Body
    directly. It becomes a D-085 purpose (`access`) whose missing value means those two layers,
    which an unknown purpose wouldn't (`front_system::resolve` gives future purposes nobody) (§1.4).
15. **The widget the owner described is the front widget.** The quick-switch widget (D-013,
    D-014: a tap switches at once with Undo) stays as it is; cycling with an idle commit (D-266, default five seconds) is an
    option of the F3.8 front widget, timed with `goAsync` plus a WorkManager fallback (§7.8).
16. **Per-layer following needs per-layer overrides.** D-080's override and Resume are per front
    (`Front.overridden`); a manual edit of one following layer must override only that layer (§7.5).
17. **`front.review_resolve` can't just take new values.** `front::review_resolution` reads v1
    only and `front_review.resolution` has a CHECK. Held items use v2 with `held:` ids and their own
    derived table (§8.5).
18. **Held ops can't use `op.status`.** Status is for ingest refusals and must stay `applied` for
    the op to sync. Held-ness is derived by core from the op set and cached in a rebuildable table
    (§8.3).
19. **`chat.hide_private` covers internal chats only.** D-098 chats ignore it (D-155). The built-in
    view rule that replaces it must keep that split (§9.6).
20. **The version gate is per level and needs no withholding.** `hello.core` can't gate
    (ENCRYPTION §0.12). Old cores already store v2 ops as opaque, so unlike envelopes nothing is
    withheld; only pushes are refused (§11.1).
21. **Shipped templates and migrated rows need stable ids.** Two devices shipping "Duality" or
    migrating the same `member_subsystem:` pref would create duplicates. They use ids derived from a
    name, as D-090 does for profile fields (§3.1).
22. **Remap holds are not only about switches.** An offline remap whose `effective_at` precedes
    switches recorded meanwhile is itself late; R02's "full temporal reconcile or resolve up to
    remap" is how that held remap is applied (§4.10).
23. **Tallies need lineage.** `polls::recount` counts one vote per `poll_vote` row; merged groups
    need lineage, and a closed poll's last tally stays final (D-136) (§4.9).
24. **The first draft's `one_shown` unhide step oscillated on ordinary overlaps.** It is a
    terminating suppression pass over priority-resolved pairs, not a fixed point (§1.6).
25. **An ingest judgment needs a frozen account prefix.** Arrival order on a replica is not
    server sequence order; field winners inside a prefix still use LWW, and chat windows cannot
    participate in the judgment (§1.6, §8.2).
26. **External identity changes need their own reveal state.** Replanning an old switch alone
    either discloses a new fact early or never discloses it. Cards, directories, tallies and space
    status use the same delayed identity revision (§4.8, §10.2).

---

## 1. The resolver contract

### 1.1 Module and purity

`crates/chorus-core/src/identity/` (new), exported to wasm and UniFFI as JSON helpers in
`api.rs`, like `resolve_front_system`:

| File | Holds |
| --- | --- |
| `mod.rs` | `Config`, `Moment`, `Resolution`, `resolve`, `Reason`, `Settle` |
| `lineage.rs` | stage 1, `Lineage`, `Heirs` |
| `presence.rs` | stage 2 around `front_system::System::resolve`: `access` pool, per-layer following, locks |
| `expand.rs` | stage 3: rows to edges, closures, `one_shown`, `shown`, `present` |
| `access.rs` | stage 4: chats, speakers, kept sets, side, profile posts |
| `view.rs` | stage 5 (devices only) |
| `held.rs` | the held fold (§8) |
| `blend.rs` | composition, effective audience and policy, time attribution |
| `remap.rs` | `preview` |
| `fixpoint.rs` | the bounded iteration |
| `explain.rs` | reasons to sentences (English templates, like `notify::describe`, D-177) |

Pure as the rest of core: no IO, no clock, no randomness. Every time is a parameter, every id
comes from the inputs, every collection is iterated in sorted order (`crate::sort`), so the same
inputs give byte-identical output on the server, Android and the web.

### 1.2 Inputs: which state, which time

```rust
/// Everything the resolver reads about one account: structure only, all plain (ENCRYPTION §2).
pub struct Config {
    pub account_id: String,
    pub time_rules: TimeRules,                  // explicit account offset transitions, below
    pub limit: u8,                               // pref `identity.limit`, 1..=32, default 8
    pub members: BTreeMap<String, Member>,
    pub groups: BTreeMap<String, Group>,
    pub states: BTreeMap<String, State>,
    pub types: BTreeMap<String, RelType>,         // §5.1, templates included
    pub relations: Vec<Relation>,                // §5.2, live and tombstoned, sorted by id
    pub lineage: lineage::Lineage,               // §4
    pub layer_follow: LayerFollow,               // §7.5: per (front, layer) link + clock; whole-front links stay on `System`
    pub locks: Locks,                            // §7.3: the lock register the presence fold used (below)
    pub prefs: Prefs,                            // the pref values below, with their HLCs
    pub held: BTreeSet<String>,                  // config op ids held (§8.1), already left out
}
pub struct Member { pub id: String, pub archived: bool, pub deleted: bool, pub is_self: bool,
    pub composition: Vec<blend::Dated>,          // §6.2, every version with its since_at
    pub visibility: Value, pub notify_policy: notify::MemberPolicy }
pub struct Group { pub id: String, pub kind: GroupKind, pub parent: Option<String>, // effective_parent_id (SYNC §5.3)
    pub deleted: bool, pub visibility: Value,    // the group's v1 Audience (`GROUP_FIELDS`)
    pub members: Vec<String> }                   // present memberships, by member id
pub struct State { pub id: String, pub deleted: bool, pub composition: Vec<blend::Dated> } // no audience: never shown to others
pub struct Prefs { pub hide_private: bool,      // `chat.hide_private`, on unless false
    pub fronting_layers: Vec<String>,           // `identity.fronting_layers` (D-260, §1.4); absent → ["front", "cocon"]
    pub member_subsystem: BTreeMap<String, (Option<String>, Hlc)>,  // fallback, §5.6
    pub chat_exclude: BTreeMap<String, Vec<String>> }             // §5.7

/// Stage 4's chat input. Not part of `Config`: channels live in `space:` scopes, so they are
/// cached by their own scope revisions and passed to stage 4 beside `Config` (§1.7).
pub type Chats = BTreeMap<String, Chat>;
pub struct Chat { pub id: String, pub kind: ChannelKind, pub space: SpaceKind,
    pub listed: Result<Vec<String>, Malformed>,  // own members only; malformed is never "unrestricted"
    pub thread_parent_channel: Option<String> }  // a thread is as private as its parent's channel

/// The time the answer is for, and the presence at that time.
pub struct Moment<'a> {
    pub at: i64,
    pub presence: &'a front_projection::Current, // folded with held ops left out (§8)
    pub reader: Option<&'a str>,                 // "Read as"; devices only, the server passes None
}
```

**Which account state.** The account's own ops, folded. A device builds `Config` from its replica
projection (`identity::Config::from_projection(&model::Projection, account)`); the server builds
it from SQL rows (`chorus-server/src/access/identity.rs`) and caches it with `identity_cache`
(§3.3; `ACCESS.md` §4.3), keyed by config and presence `(seq, op_id)` watermarks plus the DB-wide
random 128-bit `server_meta.generation`, as `fronts.rs` caches `front_system_cache`.
Only structure is read: ids, kinds, flags, layers, times, audiences, shares. No name, note or
label, so stages 1–4 work on sealed accounts. `Config` and `identity_cache` track `account:` scope
config and presence revisions; `Chats` is cached per space via `space.(chats_seq, chats_op_id)`.
`layer_follow` is the current link per (front, layer), with its `follow:<layer>` clock; overrides
are front state and come with presence. `locks` is the register in force for `Moment.presence`:
for a current question the latest control per (front, subject, layer) by canonical (HLC, id);
a historical refold passes the register its own fold used at `at` (§7.3), so stage 2 never mixes
one time's presence with another time's locks.

**Which time.** `at`. Current questions pass now. Questions about a message pass the message's
`occurred_at`, as D-085 does for historical mentions and alerts; `fronts::purpose_members`
already refolds presence as it stood then, and the same refold feeds `Moment.presence`. Rows with
`since_at`/`until_at` (relations, compositions, remaps) are filtered by `at` inside the resolver.
Lineage also takes `written_at`, the record's own time (§4.2).

**Time rules.** Callers supply `TimeRules { version, tz, tz_clock?, transitions: [(utc_ms, offset_min)],
covered_until: i64 }`, an account-scoped, plain, versioned schedule. It covers
`[transitions[0].utc_ms, covered_until)`; each offset holds from its boundary to the next one or
to `covered_until`. Devices write the
schedule with `system.set` v2 alongside the v1 `timezone` patch. Core's
`identity::condition::merge_time_rules` binds a renewal to the winning timezone (`tz_clock`, when
present, must also match its field clock), ignores stale-zone renewals and keeps historical
transitions before the renewed coverage. Equal clocks select the same schedule by the ordinary
canonical op-id order.
Core converts UTC with these integers, never with an OS time-zone database. An instant outside
the covered interval is missing coverage, which
makes a relationship's time test false (unknown for a device view); no local-zone fallback.
`zone: device` is allowed only in stage 5, whose caller supplies its own schedule in `view::Ctx`.
Changing the account schedule invalidates timed results; transition boundaries are explicit
cache expiry inputs. `condition::next_time_bounds` also bounds each row's local-time starts, ends
and weekday boundaries; `identity::timed_bounds` includes that window. Graph reuse compares the
row-condition truth vector too, so recorded-presence changes never keep an ineligible graph.
This adds a structural field to track E's field table (§14).

### 1.3 The five stages

```rust
pub fn resolve(cfg: &Config, m: &Moment) -> Resolution;

pub struct Resolution {
    pub presence: Settle<presence::Fronts>,      // stage 2
    pub counted: Settle<expand::Counted>,        // stage 3
    // stage 4 is queried lazily from these two: access::chat(cfg, &counted, id), …
}
```

| Stage | Function | In | Out | Runs on |
| --- | --- | --- | --- | --- |
| 1 Lineage | `lineage::resolve(l: &Lineage, id: &str, written_at: i64, at: i64, reading: Reading) -> Heirs` | remaps | what a recorded id reads as at `at` | server, devices |
| 2 Presence | `presence::resolve(system: &front_system::System, follow: &LayerFollow, locks: &Locks, limit: u8) -> Settle<Fronts>`, passed `cfg.layer_follow`, `cfg.locks`, `cfg.limit` | fronts, layers, follow links, locks | each front's effective entries, purpose pools incl. `access`, issues | server, devices |
| 3 Expansion | `expand::counted(cfg: &Config, fronts: &Fronts, at: i64) -> Settle<Counted>`; for other accounts `expand::one_shown_external(r: &Released, surface: Surface) -> BTreeSet<String>` | stage 2, relations, compositions, stage 1 for every end; a viewer's released revision | edge graph per effect, `here`, `shown`, `present`, own `one_shown` choices per front and for lists; one viewer's suppressed set per surface | server, devices |
| 4 Access | `access::chat(cfg, c: &Counted, chats: &Chats, channel: &str, reader: Option<&str>) -> ChatAccess`; `access::may_speak(cfg, c, chats, channel, member) -> bool`; `access::server_chat_policy(cfg, c, chats, channel) -> ChatPolicy`; `access::side(cfg, c, speakers: &[String]) -> BTreeSet<String>`; `access::profile_posts(cfg, c, member) -> Vec<String>`; `access::audience(cfg, c, listed: Option<&[String]>) -> Readers` (D-265: lineage-read `listed`, then everyone reaching one of them through `see_messages`) | stage 3, chat lists, exclusions | visibility, kept set, speakers, side, profile authors | server, devices |
| 5 Views | `view::apply(rules: &[view::Rule], target: view::Target, items: &[view::Item], ctx: &view::Ctx) -> Vec<view::Outcome>` | stage 4's allowed items, rules | shown / hidden / folded, with reasons | devices only |

```rust
pub enum Reading { Record, Current }             // §4.2
pub struct Heirs { pub ids: Vec<String>, pub recorded_as: Option<String>, pub ended: bool, pub why: Vec<Reason> }

pub struct Fronts { pub fronts: BTreeMap<String, front_system::ResolvedFront> }  // + layer_follow, locks (§7)

/// An ordered pool: recorded seeds first in front order, then inferred ids in canonical order
/// (§5.3 step 5). A map keyed by id would put an inferred "aaron" before a fronting "moss".
pub type Pool = Vec<(String, Vec<Reason>)>;

pub struct Counted {
    pub here: Pool,                                  // Body's `access` pool, recorded
    pub fronting: Pool,                              // Body's recorded entries in the fronting layers (§1.4, D-260)
    pub edges: BTreeMap<Effect, Vec<Edge>>,          // after priority resolution (§5.3)
    pub shown: Pool,                                 // own display: here, then `shown` edges
    pub present: BTreeMap<String, Pool>,             // purpose → its pool
    pub hidden_fronts: BTreeMap<String, BTreeSet<String>>, // `one_shown` scope `fronts`: front id → hidden (§1.6)
    pub hidden_lists: BTreeSet<String>,              // `one_shown` scope `lists` (§1.6)
    pub exclusive_set_aside: Vec<String>,            // relation ids losing an `exclusive` tie (§5.3)
}
pub struct Edge { pub from: String, pub to: String, pub relation: String, pub kind: EdgeKind /* direct | transitive */ }

/// One viewer's last released identity revision (§10.2), as stage 3 reads it for `others`.
pub struct Released<'a> {
    pub cfg: &'a Config,                  // the released structural snapshot, not live config
    pub rows: &'a BTreeSet<String>,       // relation rows eligible for this viewer (§1.6)
    pub front: &'a BTreeMap<String, Vec<notify::Seen>>, // released view per front granted to this viewer, for row conditions
    pub at: i64,                          // the revision's query time
}
pub enum Surface<'a> {
    Reveal { front: &'a str, candidates: &'a [notify::Seen] }, // the front being revealed and its planned view, after the ceiling
    Directory { open: &'a [String] },           // a directory or profile: the members otherwise open to the viewer
}

/// Who a message's `members` audience is for (D-265). `Any` only when the message has no `members`
/// audience (`listed` is None). A `members` audience always gives `Only`, even when it reads as
/// nobody (every listed member ended, or a stored empty list, which today shows to nobody):
/// an empty `Only` is "restricted to nobody", never "unrestricted".
pub enum Readers { Any, Only(Vec<String>) }

/// Display data only: what a chat screen shows (who it is kept to, who is listed as speaking).
/// Its lists cannot say "open" apart from "closed" or "nobody" (an empty list is all three), so
/// no permission or notification decision reads them: those ask `may_speak` (devices) or
/// `ChatPolicy` (the server), which name every state.
pub struct ChatAccess {
    pub visible: bool,
    pub kept: Vec<String>,        // display: members who would see it if here
    pub speakers: Vec<String>,    // display: members listed as speaking in a D-098 chat; never a permission
    pub closed_for_us: bool,      // our listed members all ended with no maintainer (§4.5)
    pub why: Vec<Reason>,
}

/// The decision a consumer acts on. A restricted variant carries a non-empty member list, so an
/// empty answer can never be read as unrestricted; every unknown, closed or malformed state is
/// `Closed`. `Speakers::allows(None)` (an unattributed write) is true only for `Open`.
pub struct ChatPolicy { pub kept: Kept, pub speakers: Speakers }
pub enum Kept { Open, Members(NonEmptyMembers), Closed }          // notifications (D-098, D-264)
pub enum Speakers { Open, Except(NonEmptyMembers), Members(NonEmptyMembers), Closed } // writes
```

### 1.4 Effects

Each relation type (and each relationship, as an override) sets some of these. A directed effect's
value is `{forward, back}`, each `true`, `false` or null: forward is from → to, back is to → from,
and null leaves that direction to the next relation by priority (nothing sets it → off). Short
forms: `forward` = `{forward: true}`, `back` = `{back: true}`, `both` = both true, `off` = both
false. `present` holds one such value per purpose, a missing purpose being null; its `off` sets
every purpose off. In the table, an edge x → y carries the effect.

| Effect | x → y means | Surfaces it changes | Never changes |
| --- | --- | --- | --- |
| `see` | x sees y's chats: while x is here, a chat that lists y shows, and its "while fronting" ping may ring | chat lists, pickers, Home, search on devices and in `CurrentView` (results, context, cards, blob reads), Chat info, D-098 `member_dm` pings | message-level `members` audiences (they stay on recorded presence, §0.13; only `see_messages` widens them); delivery of ops (an account's devices get all its scopes, D-010) |
| `act` | x may speak where y is kept | D-098 speaker check (`access::identity::speaker_denial`), send-as and room speakers in that chat, inline-reply `reply_as` | who authored anything; front purposes |
| `inseparable` | excluding x excludes y | chat exclusions (§5.7) | — |
| `one_shown` | of the row's ends, at most one is shown at once in each chosen scope: `fronts` (our front card, switcher, widget), `lists` (member list, pickers), `others` (follower views, space front views, directories, profiles of other accounts) | those scopes | recorded presence; who may speak or see |
| `side` | x's messages sit on our side when y is a speaker | bubble alignment (D-103) | authorship |
| `shown` | while y is in a front, x shows there with y, at y's layer, never primary, marked "with y" | our own front card, member list here badge, chat here strip, profile "fronting with" | follower and space front views, notifications |
| `present` | while y is in a purpose pool, x is too (after y, never primary); its value is a `{forward, back}` per purpose: `authorship`, `mentions`, `reading`, `chat_alerts`, `access`, each resolved by priority on its own | default speaker, `@front`, per-member reads, "only while fronting" alerts, private-chat visibility | switch notifications and follower views (they keep recorded presence) |
| `listed` | x is listed beside y under the type's name ("Overseer: Dawn") | y's profile and front card | anything another account sees outside the relationship's audience |
| `see_messages` (D-265) | x reads messages kept to y: while x is in the recorded front or co-conscious, a message whose `members` audience lists y shows | message-level `members` audiences on our devices and in `CurrentView::audience` (results, context, cards, blob reads) | chats and their visibility (`see`); delivery of ops; other accounts: an audience names only our members and reaches only our devices |
| `posts` | x's profile lists y's posts beside its own (direct 1-level edges only, D-441) | profile journal on own devices only (D-452: other accounts see only the member's own readable posts) | post audiences; other accounts' view of profiles |

The `access` pool is a D-085 purpose on Body: `purpose_layers.access`, missing or null meaning
the account's fronting layers (below), `[]` nobody, like `mentions`, `reading` and `chat_alerts`.
`front_system::CHANNEL_PURPOSES` gains it, so it keeps that default instead of the "nobody" an
unknown purpose gets. Today's three hard-coded readers become readers of this pool.

**What counts as fronting (D-260).** The pref `identity.fronting_layers` names the layers whose
members count as fronting; absent (an account that never set it) or null, it is
`["front", "cocon"]`, today's answer. Stage 2 reads it in exactly three places, all on recorded
presence:

- `Counted.fronting`: Body's effective entries (members only, held ops left out) that sit in at
  least one fronting layer, in Body's entry order. **Member counts** ("3 fronting") and the
  **fronting list** (the member list's fronting section and badge) read this pool and nothing
  else, on every client; Android's count of every layer goes.
- The default of `chat_alerts`: a front with no explicit `purpose_layers.chat_alerts` selects
  the fronting layers instead of the hard-coded Fronting and Co-conscious, so "only while
  fronting" alerts follow the same choice. The server's unconfigured fallback
  (`activity.rs::fronting`, §2) reads the same layers.
- The default of `access`, because "here" is D-098's "fronts or is co-conscious" (the rule this
  setting generalizes): a member counted as fronting has their private chats shown. A value
  narrower than the default therefore hides chats an old device would show, so it sets `ident1`
  (§11.1).

An explicit per-front `purpose_layers.<purpose>` still wins over the setting, as D-085's
per-front selection (an Advanced choice). `mentions`, `reading` and `authorship` keep their own
legacy defaults: D-260 names counts, the list and chat alerts, and `access` is included only
because "here" is defined as fronting. The front card, switcher, profile layer names and
follower views still show the front exactly as switched, every layer (D-102); D-260 changes who
is *counted* as fronting, never what is shown. A layer id in the setting that the account does
not define selects nobody; the setting never maps a custom layer to a role by name (D-085).

### 1.5 Reasons

Every member in every result carries the shortest chain that put it there, found breadth-first
with ties broken by (relation priority descending, relation id, member id):

```rust
pub enum Reason {
    Here { front: String, layers: Vec<String> },                 // recorded presence
    ReadAs,                                                     // devices only
    Edge { relation: String, reltype: String, effect: Effect, from: String, to: String },
    Condition { relation: String, held: bool },                 // a relation's condition was true / false
    Priority { winner: String, loser: String, effect: Effect }, // a higher relation overrode a lower one
    Listed { chat: String, member: String },
    Excluded { chat: String, member: String, via: Option<String> }, // via an inseparable edge
    Lineage { remap: String, entry: String, from: String },
    Maintainer { remap: String },
    Blend { member: String, part: String },
    Shown { relation: String, scope: ShowScope, picked: String },
    ClosedCycle { members: Vec<String> },
    Unsettled { stage: u8, rounds: u8 },
    Unknown { input: String },                                  // stage 5 only
    Default { rule: &'static str },                             // e.g. "hide_private"
}
```

`explain::sentence(reason, names) -> String` turns each into one line ("Yc shows because Ash sees
what Cedar sees while Ash is fronting"). Names come from the caller (they are sealed), so the
server never builds sentences.

### 1.6 The bounded fixed point

`fixpoint::run(x0, step, limit) -> Settle<T>`:

```rust
pub enum Settle<T> {
    Settled { value: T, rounds: u8, closed: Vec<Vec<String>> },  // closed cycles, for "closed cycle"
    Unsettled { value: T /* the deterministic fallback */, trace: Vec<T> /* round by round */ },
}
```

**What is iterated.** Layer following alone uses bounded rounds:

- **Φ₂, layer following** (stage 2). State: the effective entries and availability of front and
  layer nodes in one dependency graph (§7.5). Round 0: own entries. Round k+1, for every following layer L
  with source S (live, not overridden): `eff[L] = relabel(eff_k[S], L) ∪ locked(L)`, where
  `locked(L)` are L's own entries under a lock or stuck mark (§7.3). Layers that follow nothing
  keep their own entries. All layers read round k (simultaneous), so the order of fronts and
  layers can't change the result; the trace lists the layer just written first in each round, as
  the owner described ("the dependent layer first").
- **Φ₃, `one_shown`** (stage 3) is a single suppression pass. First resolve each unordered pair
  and scope by §5.3's priority (priority descending, type id, row id ascending). Null defers;
  `off` or a value omitting that scope wins with no suppression. Each winning on-pair is visited
  in that same order, then by best-ranked candidate first (the pick order below), then canonical member-id pair. Start with no hidden members. If both
  ends are candidates and neither is hidden, keep `pick` and hide the other; otherwise do nothing.
  Never unhide. `pick` prefers the first primary in front order, then first present in front
  order, then the row's expanded end order (stored end order, member ids sorted within an end).
  Thus A–B keeping A followed by B–C with C absent hides B once and stops; a higher A–B `off`
  leaves both. Suppression is pairwise: an overridden pair may both show even in a larger row.
  Every pair is visited once over finite inputs, so this always terminates, independent of
  arrival order; it cannot produce `Unsettled` and consumes no iteration budget.
  The pass runs once per **(scope, candidate set)**, each with its own front order:
  - `fronts`: once per front F. Candidates are F's effective entries in any layer (stage 2);
    "front order" is F's entry order. Result `Counted.hidden_fronts[F]`: F's card, switcher rows
    and widget hide those members. A member hidden on one front may show on another.
  - `lists`: once. Candidates are every active member (not archived or deleted); "front order"
    is Body's effective entries. For a Dual the first primary, else first present, else first active end is listed. Result `Counted.hidden_lists`.
  - `others`: never in `Counted`; once per viewer and surface, by
    `expand::one_shown_external(r, surface)` on that viewer's released revision (§10.2), never on
    live structure or real presence. Rows: only those in `r.rows`, a row being eligible when its
    audience reaches the viewer and every end is visible to them before priority resolution: a
    member end by its `visibility` (a composite by §6.4's effective audience), a group end when
    the group's `visibility` and every expanded member's are, a `state` end never (§6.7). A row
    whose condition names a member, group, blend state, front or layer the viewer may not see is
    ineligible too (a blend state never is, §6.7). Row conditions read only what this viewer is
    shown, front by front: a `present` test on front X (Body when absent, §9.2) reads the planned
    candidates when X is the `Reveal`'s own front, else `r.front[X]`, the view last released for
    X; an ungranted front or layer and a hidden member are absent, and unknown means inactive. So recorded presence never reaches another account
    through a condition, and the plain condition itself never leaves the account. For `Surface::Reveal`, candidates are
    the members and layers the ceiling allows in the planned view, in its order; suppressed
    entries count as absent. For `Surface::Directory` (directories, profiles, relationship lists),
    candidates are `open` and `pick` is the expanded end order alone (the **lead half**).
  A private row or hidden end suppresses nobody externally, and cannot influence which visible
  row wins. Each call is a pure function of its arguments, so two viewers, or one viewer's reveal
  and directory, can differ, and the same viewer revision always gives the same answer on any
  replica. These conservative choices are §15.23.

Order: Φ₂ to its fixed point, then the Φ₃ pass on that result. Stage 1 composes (no fixed point, §4.2).
The closures of `see`, `act`, `side`, `shown`, `present`, `posts`, `see_messages` and `inseparable` are monotone
reachability over finite graphs: they always settle, at any depth, so the limit does not apply to
them (D-012: any depth; today's `with_parts` has no limit). A cycle found there is reported as a
closed cycle, never as an error.

**The limit.** `identity.limit`, an account pref, integer 1–32, default 8 (owner, R01, R02, R05).
The limit bounds Φ₂, not the suppression pass or monotone closures.

**Stable.** Round k+1 equals round k: entries compared as ordered lists, sets as sorted lists,
availability/issue flags included.
Settled when that happens within the limit; a follow cycle that settled is a **closed cycle**
(each node's ordered entries and availability equal its previous round, after layer relabelling)
and is shown as such, in Advanced.

**A write that would not settle** is refused on the device before it is saved:
`identity::check_write(cfg, moment, candidate: &[Op]) -> Result<(), Vec<Step>>` resolves with the
candidate applied, at the candidate's effective time and at now; if the candidate **causes**
unsettledness (below) at either time the
device saves nothing and shows the trace as sentences ("Round 1: Inner's Fronting follows Body's
Fronting: Kai. Round 2: Body's Fronting follows Inner's: Moss. Round 3: …").

**Judged ops.** One list, shared by `check_write`, the ingest ledger and §8.1's `unsettled`:
`front.define` `follow_layers`, and its whole-front `follow` on an account with an I6 record
(others keep D-080's cut by clock and are never held); `front.change resume` (it reactivates a
link); `front.lock`; `pref.set identity.limit`; `member.set`/`state.set` `composition`;
`remap.create` (through the preview) and `remap.reverse`. Nothing else can change Φ₂'s links,
locked entries or limit, or the composition graph, except history-only corrections, which are
never held (fallback below).

**Causes.** U is always computed with Φ₂ over §7.5's mixed graph, for S and S + o alike, even
when S has no I6 record yet and its display still uses D-080's cut; otherwise the first I6 op
would be compared against a different algorithm and a pre-existing whole-front cycle would hold
it. For a state S and time t, let U(S, t) be the nodes (F[*], F[L], §7.5) of every
dependency component (weakly connected over S's active follow links) that reaches no fixed point
within the limit at t; components are independent, so each settles or not on its own. A judged
op o, applied to S, causes unsettledness iff U(S + o, t) ⊄ U(S, t) at a judgment time (nodes o
creates count as outside U(S, t)), or its composition closes a cycle. A composition cycle is one
in the graph of compositions in force (§6.2) at a single instant, not in the union over time;
the graph is constant between `since_at` boundaries, so testing at every boundary of S + o
(null as −∞) is exact, and a reversal at a later `since_at` is not a cycle. An op touching only a
component that was already unsettled (by a history-only correction or a lower limit used for an
old question) adds no new unsettled node and is kept; the fallback below covers that component.

**Two valid offline writes that together don't settle.** Neither could be refused when written.
Every replica uses an **ingest ledger** over the complete account-scope prefix, in ascending
`seq`. To judge op o, reconstruct only ops with `seq < o.seq`, including resolutions and
corrections in that prefix; compute their field winners by the usual LWW-F `(HLC, id)` replay,
not by seq. Retain each earlier judgment in this ledger, rather than re-testing it against
today's held set. Tentatively add o and run stages 1–3 at `t(o)` (effective time, else
`occurred_at`, else `device_at`) and the prefix's greatest t, with presence and configuration
both from this prefix plus o. Chats and other
space-scope records are excluded. If o is a judged op and causes unsettledness, hold o and
exclude it; otherwise keep it. An unrelated unsettled component in the prefix never holds o.
This is a finite induction on the same ordered ops, using explicit timestamps and LWW winners,
so later backdates, remap reversals, resolutions or a restored op without `received_at` cannot
change an original judgment. It is not a guarantee for every future historical query: fallback
still applies below. A device must have a complete account prefix through o's cursor before
making a final judgment; space windows are irrelevant. Partial prefixes and unacked ops show
tentative own-account results only. Pending ops follow acked ones by `(HLC, id)` and never decide
an acked hold. A prefix correction invalidates ledger checkpoints from that seq onward.

**Always a usable state.** Three guarantees: (1) a held config op is simply absent, so the rest is
what was settled before; (2) if a state is still unsettled (the limit was lowered later, or a
history-only correction changed a layer's own entries inside a closed cycle), the fallback is
deterministic: Φ₂ cuts the active follow link with the highest (clock, front id, layer id) in
each still-changing dependency component and reruns, until settled; a whole-front link F[*] has
no layer id, which orders before every layer id (also for an acyclic chain
longer than the limit). A cut layer displays its own entries with an issue and supplies no purpose
candidates, as an unavailable front does today. Each cut removes a link, so fallback terminates.
Φ₃ always terminates; (3) every other stage is total. So `resolve` returns a `Resolution` for any input,
and an `Unsettled` carries a value consumers use as is.

### 1.7 Cost and caching

The resolver runs on send and switch paths (SPEC §9). Edges change only with config ops, so
`Config` and the edge graph before conditions are cached (server: `identity_cache`; devices: per
projection revision, as `FrontHistoryCache`); a presence change re-runs stages 2–4 only. Budgets and
the 500-member bench are in §13.

`resolve` computes stages 1–3 once per (account config revision, presence revision, evaluation
time interval), for all fronts. Stage 4 is a lazy channel query over that immutable result;
different channels and notification recipients do not rerun the account resolver. Cache channel
lists (`Chats`) separately by their space scope revisions, outside the account-only settling cache;
a `channel.set` invalidates only them. External `one_shown` answers are cached per viewer
revision, beside that viewer's release journal row (§10.2). Timed rows
and account offset transitions bound the cache interval. Server SQL assembly happens on cache
invalidation, never once per send or recipient. Historical folds are explicit reads; current
paths use the maintained projection. This makes the existing cache contract explicit, without
claiming a measured budget (§13).

---

## 2. Every existing call site that becomes a consumer

The migration map for I1 (and the later slices named). "Unchanged" means byte-identical results
for an account with no new record; the fixtures named in §11.5 prove it.

| Where (today) | What it decides today | Replaced by | Must not change |
| --- | --- | --- | --- |
| core `front_system::System::resolve` | effective presence per front, follow state, purpose pools | stage 2 (`presence::resolve` wraps it) | D-080 following, sticky overrides, front-cycle cut by (clock, id); D-085 legacy defaults, except that `chat_alerts` and `access` default to the fronting layers (D-260, equal to today until the pref is set); custom layers never mapped to roles |
| core `front_system::purpose_members` | members of one purpose pool | stage 3 `present[purpose]` | groups/states are not members; deleted front reaches nobody |
| core `speaker::default_speaker_for_front`, `default_speaker` | default author | stage 3 `present[authorship]` into the same `SpeakerContext` | D-103 modes; person's self member; an explicit empty pool selects nobody (FRONTS "Model boundary") |
| core `reading::readers_for_front`, `readers` | who a read marks | stage 3 `present[reading]` | own members only, front order, account row first |
| core `notify::view_layers`, `Audience::member_visible`; new `notify::view_layered` (I6, D-267, §7.1) | what a follower may see (flat list; layered view) | stage 3 `one_shown_external(r, Surface::Reveal)` on that follower's released revision and blend policy (§6.4) applied before the same functions, both of them | D-084 grants, `levels`/`layers`, announce policy, `hidden_subjects` |
| core `poll::tally` | counts per option | stage 1 merged groups (§4.9) | counts only (D-086); archived/deleted votes count (D-161) |
| core `front_history::fold`, `front_projection::Index::append` | own history and current state | the held fold (§8) and v2 semantics (§7.1) | everything for v1 ops; append only for genuinely newest, unlate ops |
| core `front::reviews`, `front_history::own_reviews` | D-037 review cards | the clash test after the account's turn-on `seq` (§8.2) | cards for pairs before it |
| core `handles::member_handles` | default handle paths | not a consumer | D-126 paths come from groups, which Contains doesn't change |
| server `access::identity::kept` | who a D-098 chat is kept to, parts included | stage 4 `ChatPolicy.kept` (lineage-read list, reached back through `see`) | D-098; D-110 recursion, never upward; D-155 DM spaces only; active members only |
| server `access::identity::speaker_denial` | who may speak in a D-098 chat; only an account changes its own listed members | stage 4 `ChatPolicy.speakers` (reached back through `act`, minus exclusions) | the `member_ids` editing rule; refusal text |
| server `access::write::judge` | calls `speaker_denial` outside internal spaces | D-098 restrictions and any applicable `chat_exclude:` rule (D-264, §5.7) | D-155: a shared-space chat still has no speaker list; other accounts unaffected |
| server `access::read::CurrentView::channel_visible` (formerly `search_view`) | current-front search, cards, blob reads | stage 4 `ChatAccess.visible`, using Body's resolved `present[access]`; exclusions hard in D-098 chats and D-264 space chats | never Read as (D-155); malformed membership never unrestricted (UI11b); internal chats' exclusions stay soft |
| server `CurrentView::audience` (`access::item`), `selection`, `find_message_sql` (`access::read`); `search.rs` author filter | message `members` audiences and `from:` | lineage-read audience ids (Current), widened by `see_messages` edges (stage 4 `access::audience`, D-265), matched only against lineage-read recorded front/cocon; author ids use Record at message time; identical mapping before SQL LIMIT and in context/card guards | never `see` or `present` expansion; no cross-account asides; callers `search.rs`, `blobs.rs`, `webhooks.rs` keep the same guard |
| server `activity.rs` (`kept_answer`, `member_rule`, `fronting`) | `member_dm` pings | stage 4 `kept` + stage 3 `present[chat_alerts]` at the message's time, its default the fronting layers (D-260) | D-098 rule defaults; D-147 only what sync would send; D-085 configuration at message time |
| server `activity.rs` notification queue | title "· for Kai", `reply_as` | first kept member for the title, first kept member who can speak for the reply | D-098 wording |
| server `activity::mentioned`, `fronting_at` (`@front`) | who `@front` reaches | stage 3 `present[mentions]` at message time | mentions rule (R22.3) |
| server `fronts::purpose_members` | D-085 pools at a time | stage 3 | legacy accounts read `front_interval` in the fronting layers (front/cocon until `identity.fronting_layers` is set, D-260) |
| server `messages::default_author` | REST default author | stage 3 `present[authorship]` | explicit empty selects nobody |
| server `notifier::front_presence`, `queue_front_change`, `policies`, `changes_policy` | follower views and reveals | stage 3 `one_shown_external` per follower (`Reveal`), blend policies, `stuck` on entries; more kinds re-plan (§10.2); I6 stores the layered view (D-267, §7.1) in `follower_front_view.layers` beside the flat `entries`, and the follower API returns both | D-016, D-084, D-115, D-159 timing; pings, `Diff` and `follower_front_log` stay on the flat list; space front views keep the flat shape |
| server `space_fronts::view_now`, `on_change`, `process_due` (from `notifier::process_due`, run by `app/jobs.rs`), `list` (`GET /spaces/{id}/fronts`, `app/http.rs`) | space front views, one shared row per (space, account) | as the row above, default ceiling; identity content from the per-space revision of §10.2 | NOTIFICATIONS §5 rule 11; D-160 timing |
| server `profiles::Viewer`, `members`, `profile`, `relationships` | directories, profiles, relationships | blend audience (§6.4); `one_shown` lead half (`one_shown_external(r, Surface::Directory)`); relations shown only with every end visible | D-101 parts narrow; D-107 hidden targets omit the relationship |
| server `profiles::names_for`, `pronouns_for`, `reaction_name_for`, `visible_card`, `targets`, `blob_visible`; `posts::for_viewer` (its own `AUTHOR` audience query); callers `posts.rs`, `spaces.rs` author cards, `blobs.rs`, `post_alerts.rs` (`profiles::profile`) | names, pronouns, reaction names, cards, mention targets, avatar/banner blobs and post authors for another account | the viewer's released identity revision with §6.4's blend audience and §1.6's lead half, through one helper all of them call, instead of raw `member.visibility` | D-101, D-147 pronouns rule, D-160; a member not yet released reads as today's unknown author, never as a new name, avatar or count |
| server `spaces::public_author_source`, `spaces::authors` | author cards | heir cards (§4.8) | D-147 pronouns rule; D-160 member names off |
| server `polls::recount` | tallies | merged groups (§4.9) | final after close (D-136) |
| server `owner::foreign_reference` | payload ids must be the author's | also relation ends, composition parts, remap members, exclusions, `follow_layers` | D-119 |
| server `ingest::accept_op`, `store_and_project` | ingest order | gate `upgrade_required` (§11.1); held fold after insert (§8) | D-123 ownership checks inside the restore window |
| core `handover.rs` `delivered_at`, `last_fronted`, `acked`; server `handover.rs` `body_intervals` | next-switch delivery, last here, non-author acknowledgment | held-filtered effective Body intervals, exact `front`/`cocon` layers; authors and acknowledgers lineage-read as records | D-132 delivery times; no relation/blend equivalence grants an acknowledgment; no new layer purpose implied |
| server `feeds.rs` `Fronts::any` | own/revealed `fronting:` filter | own held-filtered stage 2 history, lineage-read authors; other accounts' released views only | D-069 exact `front` layer, no `shown`/`present` inference |
| core `front_effective.rs`; server `api_data.rs` `current_front`, `api_fronts.rs` `switches`, `intervals`, `daily`, `reviews` | owner current, saved/effective history and stats | identity fold, own/effective distinction and any-layer helper in I6 | owner data only; `current_front` is all effective layers, not the `access` pool |
| server `app/http.rs` front routes, `app/sync.rs` live front SSE; `webhooks.rs` front events; `app/jobs.rs` due jobs | current/front event delivery and scheduled reveals | owner current through `api_data`; jobs release §10.2 snapshots | follower events never contain owner current or unreleased identity revisions |
| server `activity.rs` `poll_nudge`, `named_front_text`, `own_switch_text`, inline `notify_chat.reply_as_mentioned` branch | poll reminders, own switch text, reply member | lineage/count grouping; held-filtered stage 2 (own display may use `shown`); unique active mapped reply member only if `may_speak`, else no suggested reply | external text uses released cards; server still validates inline replies; `reply_as_mentioned` is a pref branch, not a function |
| Android `data/Subsystems.kt` `including` | D-110 chat membership | stage 4 through UniFFI | recursion, never upward, active only |
| Android `data/Subsystems.kt` `groupOf`, `holders`, `parts`, `containers`, `wouldLoop`, `linkLoops`, `groupPayload`, `subsystemGroups` (D7, D-521) | a member's subsystem link, its parts and containers, the Basic loop refusal, the link payload, the groups that can be linked; `MemberDirectory` and `SubsystemSheet` depend on them | Contains rows (§5.6) with the pref as fallback; `wouldLoop` asks the resolver's composition and Contains graph | D-092 refusal of loops in Basic; the pref fallback and dual write of §3.6 |
| Android `data/Subsystems.kt` `expand` (via `ChatPresentation.aligned`) | bubble side | stage 4 `side` | D-102/D-103: anyone inside a speaker that is a subsystem |
| Android `data/ChatOrganize.kt` `privateVisible`, `shown` | which chats show | stage 4 + the built-in view rule (§9.6) | D-097 Read as; D-098 never by Read as, ignores `hide_private` |
| Android `data/SearchVisibility.kt` `visible`, `context` (D7) | local search results and context | stage 4 `ChatAccess.visible`; message audiences as `ChatVisibility.memberVisible` with the **space's own kind** | today it applies `memberVisible(…, "internal", …)` in every space; owner default: search matches the chat, so a D-098 or shared-space chat is judged by its kind (a deliberate fix, fixture `contains/` search cases) |
| Android `data/ChatManage.kt` `sides`, `inheritedSides` (D7); `ui/ChatDetails.kt` | chat sides, the sides a thread inherits, Chat info | stage 4 | as above; a thread is as private as its parent's channel (§1.2 `thread_parent_channel`) |
| Android `data/ChatSpeaker.kt`, `data/ReadTracking.kt` | speakers, readers | stage 3 `present` | as core |
| Android `data/ProfilePresentation.kt` `frontStatus` | "Fronting" on a profile | stage 3 `shown` | D-102: no "fronting with" until a `shown` edge exists |
| Android `ui/Members.kt`, `ui/MemberProfile.kt`, `ui/SubsystemSheet.kt`, `data/MemberDirectory.kt` | subsystem labels, parts, linking | Contains rows (§5.6) with the pref as fallback | D-092 refusal of loops in Basic flows |
| Android `data/MemberDirectory.kt` `frontingIds`, `counts`, `candidates` (D7) | who is fronting, member counts, picker candidates | `Counted.fronting` (§1.4, D-260); candidates through the Contains rows | counted **any** layer until S1a; now the account's fronting layers (default Fronting and Co-conscious), on both apps, so some counts dropped for people who changed nothing |
| Android `widget/QuickSwitchWidget.kt`, `data/Front.kt` `tap` | widget switch | unchanged; on an I6 account writes v2 equivalents | D-013, D-014, D-058 |
| Android `data/Front.kt` `tap` layer choice (D7) | which layer a tap switches into: `namedFronts.liveLayers.firstOrNull()?.id ?: "front"` | `FrontScene.layers(model)`, as the rest of the app (owner default: unify) | D-013/D-014 tap and Undo; Body's Fronting layer when the scene has none |
| Android `widget/WidgetTiles.kt` `widgetTiles`, `widgetFolder` (D7) | the root grid's folder rule (which members a tile folds into a subsystem) | Contains rows with the pref as fallback, as `Subsystems` | D-058; the grid unchanged for an account with no Contains row |
| Android `widget/FrontWidget.kt` | F3.8 front widget | gains the cycling option (§7.8) | D-058 |
| Android `data/ChatPresentation.kt` `presence`, `recorded`, `aligned` | room presence, recorded speaker candidates, alignment | stage 2 recorded entries; purpose-specific stage 3 speakers; stage 4 side | recorded and shown entries remain distinct |
| Android `data/ChatPresentation.kt` `layer`, `data/Model.kt` `frontLabel` (D7) | the layer name shown on profiles and chat headers; the front's label | stage 2 entries (v2 `layer_ids`: the first layer by level, as `FrontScene`) | custom layer names never imply roles (D-085); D-102 names exactly as switched |
| Android `data/FrontScene.kt` `layers`, `build` (D7) | the shared front-card renderer behind `LockFront` and `Front.placeAll` | stage 2 with the v2 adapter; own `one_shown` `fronts` scope at rendering (§1.6) | all layers retained in the model; one renderer for card, lock-screen notification and placement |
| Android `data/ChatVisibility.kt` `memberVisible` | chosen-member messages | lineage-read lists widened by `see_messages` (`access::audience`) and recorded front/cocon, as `CurrentView::audience` | no other relation expansion; shared-space audience rules unchanged |
| Android `NotificationIcons.kt` (a private chat's icon from `manager.memberIds`), `MemberDms.kt` (`memberIds` set match), `PrivateReplies.kt` (`member_dm` with exactly two ids), `ChannelCompose.kt` (writes and clears `member_ids`), `MessageSearchApi.kt` and `Model.kt` (a stored `members` audience parsed into `visibleMemberIds`) (D7) | who a chat is for; who is in a message audience | lineage-read lists (Current) for display and matching; stage 4 `ChatAccess.kept` where a chat's members decide visibility; writes keep recorded ids | the stored `member_ids` and `members` are never rewritten by lineage (§0.12); an empty list stays "unrestricted"; no relation expansion of message audiences except D-265's `see_messages` (§1.4, `access::audience`) |
| Android `data/LockFront.kt` `layers`; `data/Model.kt` `current`, `frontLabel` | ongoing own front notification and canonical Body | stage 2 with v2 adapter; own display suppression only at rendering | all layers retained in model; no follower data from own display |
| web `lib/subsystems.ts` `chatMembers`, `expandFront` | D-110 membership; side (`ui/Chat.svelte` `alignedIds`) | stage 4 through wasm | as Android |
| web `lib/chat-list.ts` `privateVisible`, `isPrivate`, `hereIn`; `lib/chat-visible.ts` `chatShown`; `ui/ChatList.svelte`; `ui/HomeDashboard.svelte` | which chats show | stage 4 + built-in view rule | as Android |
| web `lib/search-view.ts` `searchView` | local search guard | stage 4 | server owns delivery |
| web `lib/hidden.ts` `activeViewers`, `memberVisible` | message audiences | lineage-read lists widened by `see_messages` (`access::audience`) and recorded front/cocon, as CurrentView; no see/present expansion | same result without a remap or a `see_messages` edge |
| web `lib/front-view.ts` `bodyPresence`, `bodyAuthors`; `lib/channel-front.ts`; `lib/room-speakers.ts` | Body presence, authorship pool, room speakers | stage 2 and stage 3 `present` | as core |
| web `lib/member-directory.ts`, `ui/SubsystemSheet.svelte` | subsystem labels, linking; fronting counts | Contains rows with the pref as fallback; counts from `Counted.fronting` (D-260) | as Android |

Compatibility note: `activity.rs::fronting` currently ignores `at` on its unconfigured SQL
fallback (`end_at IS NULL`); preserve that branch for accounts not on the model. Configured
accounts use the message-time pool. `reply_as_mentioned` is checked both when suggesting and when
sending a reply; a mapping with no unique eligible member supplies no suggestion.

---

## 3. Records

### 3.1 Versions and ids

- **A version per kind (frozen at first client release, D-536).** `KindSpec` carries
  `v: u32`, the highest payload version this core projects for the kind; `op::validate` returns
  `Known::Opaque` when `op.v > spec.v` instead of comparing with the global `CURRENT_V`. Once a
  client release ships a kind's `v`, that version's shape is frozen; later additions take the next
  `v`. **Shipped v2 relations reconciliation:** deploy 5 (`D1a`) already shipped `reltype.set` v2
  and `relationship.set` v2 with `op::validate` degrading unrecognized v2 relation patches to
  `Known::Opaque` (`op.rs:766-770`); step 2 unlocks only the already-reserved §3.2 v2 encodings
  (`see_messages`, `condition`, starter `template` names), while the genuinely new `"inherit"`
  override-reset wire token (D-537) takes **`relationship.set` v3** (under `ident4`,
  refused on v2). Kinds after step 2: `front.change` v2 (I2 `history_only` single-layer
  replacements carrying `replaces`; I6 multi-layer/locks/blends take **`front.change` v3**),
  `front.define` v2 (I6), `front.review_resolve` v2 (I2), `member.set` v2 (I5), `state.set` v2
  (I5), `reltype.set` v2, `relationship.set` v2–v3, `system.set` v2 (step 2 `time_rules`). New
  kinds start at v1.
- **A v2 entity patch carries only new fields.** `validate_new` refuses a v1 field in a v2
  entity patch (`member.set`, `state.set`, `front.define`, `reltype.set`, `system.set`, v1-compatible
  `relationship.set`). A device editing both versions' fields writes two patches in one batch.
  A relation with no v1 form (n-ary, group or state ends) carries `type_id`, `note`, `to_label`
  and `visibility` in its v2 patches, each with the plain marker `form: "v2"`; `validate_new`
  refuses those four in a v2 patch without the marker, so the test needs no table lookup. The
  server also refuses the marker on a row that has a v1 patch, and a v1 patch on a marked row. The
  four merge with any v1 values by LWW-F per field, as one column each.
  **Event ops** `front.change` (v2 and v3) and `front.review_resolve` v2 carry their complete
  action or resolution, including v1 fields, and are never split or shadowed with a duplicate v1
  event. Their version is dispatched **explicitly** from the validated payload (`held:` review id
  for `front.review_resolve` v2; `history_only` + `replaces` for `front.change` v2; I6 fields for
  `front.change` v3), never by generic field-diff `patch_version`, so ordinary switches and D-037
  resolutions stay v1 and v1 smuggling is refused. Old cores store newer event versions opaque and
  cannot display them (§11.2); `layer_id` is only an adapter for upgraded readers. `validate_new`
  dispatches these rules by kind and version.
- **Stable ids.** `identity::stable_id(account, name)`: a UUIDv8 from the first 16 bytes of
  SHA-256 of `chorus.identity:<account id>:<name>`, with the version and variant bits set (`sha2`
  is already a core dependency; `id::is_valid_id` accepts any UUID). Names: `reltype:dual`,
  `reltype:equivalent`, `reltype:overseer`, `reltype:contains` (the four shipped starter templates,
  D-540), `contains:<member id>`. Two
  devices that ship a template or migrate the same link write the same entity, and LWW-F makes
  their writes one (precedent: D-090's profile field ids).

### 3.2 The records

All in the account's own `account:` scope. "Plain" and "sealed" are ENCRYPTION §2's classes; every
field the server's stages read is plain. Unless said otherwise, ingest validation is
`op::validate_new` (core, run by every client too) plus the server's ownership checks
(`owner::foreign_reference`, extended to every id below: D-119).

| Record | Payload | Merge, and why it converges | Validation at ingest | Classes |
| --- | --- | --- | --- | --- |
| `reltype.set` v2 (entity: the type) | sparse: `arity` (`pair`/`group`), `directional`, `reciprocal`, `transitive` (bools), `exclusive` (`false`; `true`, every end; or one role, `"from"` or `"to"`: only that role's ends are claimed, D-521), `priority` (int −1000…1000), `ends` (`{from: [kinds], to: [kinds]}` or `{peer: [kinds]}`, kinds ⊆ `member`, `group`, `state`), one key per effect: `see`, `act`, `side`, `shown`, `listed`, `posts`, `see_messages` (a direction, §1.4, or null), `inseparable` (bool/null), `one_shown` (null/`off`/`{scopes}`), `present` (null, `off`, or `{<purpose>: direction}` with purposes from §1.4 and each direction as for the other effects), `template` (shipped rows only) | LWW-F per field (SYNC §5.1) on the existing `relationship_type` row: each effect is its own field, so two devices editing different effects both survive | a symmetric type (`is_symmetric`, v1) has `peer` ends, every direction with `forward` equal to `back`, `directional` false; values from §1.4; `present` keys ⊆ the five purposes; `exclusive` names a role only on a directional type | all plain; `name`, `inverse_name`, `icon` stay sealed (v1) |
| `relationship.set` v2–v3 (entity: the row) | sparse: `ends` (≤ 32 `{role: from/to/peer, kind, id}`), `since_at`, `until_at`, `certain` (bool), `priority` (int or null = the type's), `condition` (§9.2, the presence subset, reserved v2), effect overrides (same keys as the type; v3 adds explicit `"inherit"` wire reset per effect / direction / purpose, §5.2), `supersedes` (a row id); and, only for rows with no v1 form and with `form: "v2"` (§3.1), `type_id`, `note`, `to_label`, `visibility` | LWW-F per field; `ends` as a whole (Dual membership changes use fresh rows, §5.4.1; explicit legacy Contains link target persisted separately from migrations, §3.6) | every end id is the author's own (effects are intra-account; a relation to another account's member stays v1 and descriptive); end kinds allowed by the type; directional types need a `from` and a `to`, symmetric ones `peer` only; `since_at` < `until_at`; condition ≤ 64 nodes, depth ≤ 8; `"inherit"` allowed only on v3 (refused on v2 and on `reltype.set`). Not refused at ingest: exclusivity, reciprocity, settling (the resolver decides them the same everywhere, §1.6, §5.3) | all plain; `note`, `to_label` sealed (Audience `visibility`), as v1 |
| `member.set` v2 | `composition`: §6.2 (empty `parts` un-blends from its `since_at`; null is refused, having no `since_at`) | **not** plain LWW-F: one version per `since_at`, the greatest (HLC, smaller op id) winning within it; the version in force at t is §6.2's fold, so a later technical edit of an earlier period never replaces a later one | parts are own members; ≤ 64; `share_pm` 1–1000, sum ≤ 1000; no part is the member itself | plain |
| `state.set` v2 | `composition` (forms `state`, `preset`) | as `member.set` | as `member.set` | plain |
| `front.change` v2 (I2; entity: the front) | v1 `history_only` single-layer presence action carrying `replaces` (≤ 100 `held:` item ids, §8.5); frozen at step 2 | TL (SYNC §5.6); stays out of every fold until selected by a `replaced` resolution (§8.1, §8.5) | `history_only` must be true; `replaces` non-empty ≤ 100 valid `held:` ids; single-layer v1 entry shape only (I6 fields refused on v2); subjects owned (`owner::foreign_front`) | plain; `note` sealed (Private) |
| `front.change` v3 (I6; entity: the front) | v1 actions with v3 entries `{subject_type, subject_id, layer_id, layer_ids?, is_primary, blend_id?, annotation?}`; `remove` takes `layer_ids?`; `resume` takes `layer_id?`; every presence action takes `break_locks`, `break_stuck` (bools); a `history_only` change may also take `replaces` (held item ids, §8.5) | TL (SYNC §5.6) with write-ordered controls, as v1 (FRONTS "Event contract"); v3 semantics in §7.1 | `front_history::validate_new` extended: `layer_ids` 1–16 unique, first = `layer_id`; `blend_id` an own state; `annotation` a string ≤ 200 (readers check an envelope's length); `replaces` only with `history_only`, ≤ 100 `held:` ids; subjects owned (`owner::foreign_front`) | plain; `note`, `annotation` sealed (Private) |
| `front.define` v2 | `follow_layers`: sparse `{<layer id>: {front, layer} or null}` | LWW per key (clock `follow:<layer id>`), as `purpose_layers` | own fronts (Body is the account id); no link to itself; cycles accepted (held by the resolver if they don't settle) | plain |
| `front.lock` (new; entity: the front) | `{subject_type, subject_id, layer_id, strength: none/lock/stuck}` | LWW per (front, subject, layer) by HLC, the smaller id winning an equal clock (canonical, like `front.review_resolve`) | subject owned; values | plain |
| `front.review_resolve` v2 | `{review_id: "held:<item>", resolution: apply/discard/hold/replaced/erase, by?: [op ids]}` (`erase`: D-262, §8.7) | LWW per `review_id`, canonical (HLC, id), as v1 | prefix and item shape (§8.5); `by` only with `replaced`, ≤ 100 ids of this account's ops | plain |
| `remap.create` (new; entity: the remap; v2 with a `plan`, D-548) | `{effective_at, until_at?, scope: full/partial/local, root?, entries: [{id, from: [ids], to: [ids], mode, past, counts, handles}], maintainer?, visibility?, note?, companion_ids?, plan?}` (v2: `plan`, below) | APP: immutable once made (a second create for the id is refused, like a message's); changes are a reversal plus a new remap | ≤ 500 entries; ids own (unknown ones pass, offline); a member in at most one `from`; `to` empty exactly for dormant, unknown and ended, and `past` is `keep` for those three (they have no separate heir, so an earlier record never reads as nobody); `counts` equal across entries sharing an heir; `until_at` > `effective_at`; `scope: full` names every live member the server knows; v2: the plan's rules below | plain, visibility default Private; `note` sealed (Private). Step 1 (D-520): `visibility` is always Private and `note` is not offered (§4.8, §4.11) |
| `remap.reverse` (new; entity: the remap) | `{reversed: bool}` | LWW by canonical (HLC, id) | the remap is this account's | plain |
| `remap.unpacked` (D-548; server-only) | `{remap_op_id, part: edits/trash, outcomes: [{result: superseded/refused, why?, indexes: [entry]}]}` (one outcome per result and why, so 5,000 refusals fit one op); `why` (refused only) `taken`, `deleted`, `gone`, `id_taken` or `unprocessable` | APP: one per unpacked part, its id derived from the header (`UUIDv5(header id, "<part>:marker")`); never projected | refused from a device (`ServerOnlyMarker`) unless a preserved restore copy of the server's own; codes only (`identity::plan::unpacked_problem`) | plain |
| `card.set` (E4's kind, next version; heir selectors, §4.8; never written before E4, D-520) | E4's fields plus `variant` (an opaque id), `read_from`, `read_until?`, `written_from?`, `written_until?`, `as_ids` (≤ 32, in order), `source` (`[{remap, entry}]`, the mappings the selector composes); `card` null evicts | LWW-F per field on the row keyed `(space, of_type, of_id, variant)`, length-prefixed (§4.8); a variant absent keeps E4's three-field key | `of_type: member`; `of_id`, `as_ids` and every `source` remap are the author's; half-open intervals with `from < until`; at release the server checks the rectangle against **every** applicable remap of the account, not only those in `source`, and withholds a selector that disagrees (§4.8) | `card` sealed (Card, as E4); the rest plain, `source` read only by the server and never forwarded |
| `view.rule` (new; entity: the rule; an upsert like `feed.set`) and `view.delete`, `view.restore` | `target`, `enabled`, `name`, `condition`, `result`, `mode`, `on_unknown`, `sort_key` | LWW-F per field; delete is a tombstone (SYNC §5.4a) | shape only on the server (the rest is sealed): `target` in the set, `enabled` a bool; devices check the grammar (§9.2) | `target`, `enabled` plain; the rest sealed (Private): the server never reads them |
| `pref.set` `chat_exclude:<channel>` (new key) | `[member ids]` or null | LWW (pref) | own members (D-119, like `member_status:`) | plain (the server reads it; add it to ENCRYPTION §2.2's list of server-read keys) |
| `pref.set` `identity.limit` (new key) | integer 1–32 | LWW (pref) | range | plain |
| `pref.set` `identity.fronting_layers` (new key, D-260) | `[layer ids]` (1–16, unique, in the order shown in Settings) or null (= `["front", "cocon"]`) | LWW (pref) | shape only: an empty list is refused (a setting naming no layer would silently empty counts, alerts and `access`); unknown layer ids pass (offline) and select nobody. Any of the account's devices may set it, like every account pref (D-010): Settings › Advanced › "What counts as fronting"; an account that never sets it reads the default; a value omitting `front` or `cocon` sets `ident1` (§11.1) | plain (the server's `chat_alerts` and `access` defaults read it; add it to ENCRYPTION §2.2's server-read keys) |
| `pref.set` `identity.holds_on` (new key, I2) | bool (`device: ""`, account-scoped): first `true` permanently sets the I2 remap/lineage hold watermark `T_held` (§8.2); a later `false` is ignored | first `true` seq is immutable | a bool, account-scoped | plain (the server's ingest ledger reads it; register in `seal/classes.rs`) |
| `pref.set` `identity.hold_late` (new key, I6) | bool: hold late offline switches (§8.2) | LWW (pref) | a bool | plain (the server's clash test reads it) |
| `pref.set` `member_subsystem:<member>` (existing) | group id or null | LWW (pref) | unchanged | plain (already in E §2.2) |
| `pref.set` `view.active` (I7) | list of manual-view names | LWW (pref) | envelope on server; devices check list of strings | sealed (Private); fixed key, never names in keys |
| `system.set` (v2 structural patch) | `time_rules: {version, tz, tz_clock?, transitions: [[utc_ms, offset_min]], covered_until}` | LWW-F bound to winning `system.timezone` (`tz` must match current winning zone; renewals preserve historical transitions and stale-zone renewals are ignored) | sorted unique UTC boundaries, bounded integer offsets, valid IANA `tz`, explicit coverage (initial ≥ 365 d forward + history; renewed by first `ident4` readers when < 90 d remain) | plain; §1.2, no local time-zone lookup |

`remap.create` also carries `companion_ids: [op ids]`, an immutable same-account manifest (ids
unique, ≤ 5000) of the ops written beside it. A **v1** remap (step 1, §4.11) lists every companion
there: creations, archives, handle edits, group additions, written as ordinary ops in its batch.
Under `ident3` a remap is **v2** (D-548; `op::event_version`: a `plan` key makes it v2) and lists
only its heirs (`member.create`, audience only us) in `companion_ids`. Everything else rides in
`plan: {edits, trash}` and is written by the server, once, when the remap first folds applied and
not reversed:

- `edits` (≤ 250): `{kind, entity_id?, payload}` with `kind` `member.archive` (`entity_id` the
  member, payload `{}`), `group.add_member` (`entity_id` the group, payload `{member_id}`) or
  `handle.move` (no `entity_id`, payload `{handle, from, to}`: intent, rebased on the rows the
  server finds).
- `trash` (≤ 5,000): op ids of switches to move to Trash (`front.change {action: retract}` when the
  target has a front entity, else `front.retract`, chosen by the server).
- No ids in the plan: entry *i* of part *p* gets `UUIDv5(header id, "<p>:<i>")` on the server (a handle
  move writes two ops, the second at `"<p>:<i>:to"`). Every id
  is a valid id, no edit or target appears twice, and no op moved to Trash is also in
  `companion_ids` (`identity::plan::plan_problem`, on every device and at ingest). An edit names
  members and groups, not ops, so it may name an heir. While held review is off, on the
  server or for the account, a device's v2 header is refused `upgrade_required`, as the turn-on is on a
  server without it: nothing would unpack it. The device keeps it and sends it again at a later Welcome;
  one that states `ident3` sends no remap before its turn-on is acked (§8.2). A server with held review off refuses
  a restore copy too (D-556); one that has it on takes the copy, and the turn-on may come later.
- A remap that was undone before it was ever sent is not sent; its heirs and its reversals are (D-551,
  `replica/remap_batch.rs`). A reversal that is there first keeps the remap from ever applying, held or
  not: no part of its plan is made (`a_remap_after_its_own_reversal_changes_nothing`). A v1 remap with
  companions that is still unsent when the device first meets `ident3` is kept back with all that was
  written with it but its new members, as one Sync issue: "Made before the update: make this remap again."
- Each unpacked part ends with a server-only `remap.unpacked {remap_op_id, part, outcomes}` listing
  the entries not made (`superseded`, or `refused` with a code), codes only. Devices may not push it.
  Each device shows the refused ones of a remap as one Sync issue (D-551; the words:
  `docs/REMAP_SHEET.md` §10).

**The unpack** (`remap/plan.rs`, the only module that turns entries into ops). Every live ledger write
ends by asking which of the account's plans are due: the header folds applied and is not reversed, or it
was discarded with `companion_action: "release"` (edits only, reversed or not). A plan that is due and
has no record is made there, in the same transaction, and its ops go out with the op that caused it. A
restore push, an import, a rebuild and a quarantined account make nothing; a server that starts looks
once more (32 headers or 2 s, the rest in `/admin/health`) for what a repair or a crash left, the
accounts the last start left first. An unpack that fails as a whole refuses nothing: it is counted in
`/admin/health` and tried again by the next start or a new decision about that remap (applied,
discarded, reversed), not by every switch.

- Each op has device `server`, the header's times and offset, and one stamp: the header's time and
  counter with the server's node. That is after the header and before the device's next write, also when
  the device's clock is ahead and it only counts up, so anything the person changed after confirming
  wins and is recorded `superseded`. Entries need no order among themselves: no two write one field.
  Handle moves are the exception to both, below.
- `handle.move` entries of `edits` are judged together on their end state (D-552) so handle swaps and
  cycles at the 5-handle limit succeed whole: (1) each entry is judged alone first (`id_taken`,
  `superseded` when `from` no longer holds the handle, `gone`, and `taken` by `handles::taken_unless`, not
  counting a holder giving the handle up in this same plan); (2) over the entries left, net handle counts are computed and while any
  member exceeds 5 the last entry in plan order adding to an over-limit member is dropped
  (`unprocessable`) and the counts are made again; (3) in one savepoint all removals are
  written and then all additions, in plan order, each op judged by `access::write::judge` and stamped
  strictly above its own member's fresh `handles` clock and never below `at`; (4) a non-transient write
  refusal or failure rolls back the savepoint, records that entry's code and restarts without it (a
  transient error still fails the push); (5) a half lost in a restore rebases on its member's current
  list and stamps strictly above that member's clock, never taking the other half's stamp.
- Every other entry (`member.archive`, `group.add_member`, Trash) stands alone: judged as a pushed op
  (`access::write::judge`) and stored in a savepoint of its own before the next is judged. What can't be
  made is recorded by code: `gone` (no such member or group in this account, or a deleted group),
  `deleted` (a deleted member archived or added to a group), `taken`, `id_taken` (another op has the
  derived id), else `unprocessable`. Only a lock or a full disk fails the push, which is sent again.
- After a restore, the server's own ops that a device pushed back are passed over, and only what is
  missing is made, with the ids it had (handle-move halves rebased and stamped strictly above their
  member's fresh `handles` clock, D-552).
- The Trash part is made on a fold only, never by a release, after the edits. Each switch is moved as by
  hand: `gone` when the account has no such switch, `superseded` when the person moved it to Trash, took
  it out or amended it later (the amendment by the orchestrator's default of 2026-12-24, which the owner
  can change). An amendment saves a switch only if it reaches the server before the unpack: one from an
  offline device that syncs after it leaves the switch in Trash with its correction and is not counted in
  the outcomes, while an `unretract` brings it back in either order. Nobody is pinged about them, and what
  a follower was still waiting for is withdrawn; a handover that waited for the next switch rings if,
  without them, that switch has been made.
- The rows of an entry are written at once, so the next is judged on them. What a part changes as a
  whole (the ledger, the fronts, the releases of relations, what followers and spaces see) is worked
  out once, when its record is stored (`ingest::close_unpacked`).

The earlier design
that staged companions in `identity_companion_stage` is replaced; that table (0048) stays, unused.
Existing ordinary edits outside a manifest retain today's rules.

`relationship.set` v2 also permits `migration_source: <pref op id>` for §3.6's materialization,
plain and immutable on that materialization; it is not an explicit user link edit. `front.change`
annotation coordinates are independent of action shape: table `named_front`, row the originating
front id, path `entries.<subject_type>:<subject_id>.annotation`, account scope. `seal::coordinates`
maps `entries[i].annotation`, `entry.annotation` and update `annotation` to those same bytes.
Projected and historical entries retain these coordinates through following (the originating
front is retained privately for opening); no op id or shifting array index is required. An
annotation is never copied to a different subject's coordinates: devices reseal it when needed.
Cards' new mapping variants and their coordinates are specified in §4.8.

`front.review_resolve` v2 additionally permits `companion_action: release` only on discarding a
held remap with a companion manifest; absent means keep the companions staged. This is an
explicit request to release their ordinary effects through the fact schedule, not to apply the
discarded mapping. Compensation instead writes ordinary inverse edits, which retain both values
in the log. Per-field replay and the resolution's canonical LWW winner decide this identically.

What replaces the `member_subsystem:` pref is a Contains relation row (§5.6), not a new kind.

### 3.3 Tables and migrations

Projected like every row (DATA_MODEL §4), rebuildable from the log. Migration numbers are taken
when written: tracks G and E run first and will have used the next numbers, so this is the order,
not the numbers.

| Slice | Migration | Adds |
| --- | --- | --- |
| I1 | `identity_relations` | `relationship_type`: `arity`, `is_directional`, `is_reciprocal`, `is_transitive`, `exclusive` (null, `all`, `from` or `to`; D-521), `priority`, `ends`, `template`, and one column per effect (`see`, `act`, `inseparable`, `one_shown`, `side`, `shown`, `present`, `listed`, `posts`, `see_messages`); `relationship`: `ends`, `since_at`, `until_at`, `is_certain` (default 1), `priority`, `condition`, the effect columns, `supersedes_id`, migration-source provenance; `relation_end (relationship_id, idx, role, kind, end_id)` WITHOUT ROWID, derived from `ends` for SQL readers; `identity_cache (account_id PK, version, config_seq, config_op_id, presence_seq, presence_op_id, config)` + `server_meta.generation` (128-bit random token) + `space.(chats_seq, chats_op_id)` (introduced earlier if `ACCESS-0` / Slice 0 lands first; `ACCESS.md` §4.3); minimal `account.needs` if E2 has not added it |
| I2 | `identity_held` | `front_held (account_id, item_id, op_id, front_id, reason CHECK IN ('late','locked','unsettled','lineage'), detail, resolution, resolved_hlc, PK (account_id, item_id))`; ledger checkpoints, extending I1's minimal gate and E2's account.needs |
| I3 | `identity_remap` | `remap (id, account_id, effective_at, until_at, scope, root_id, maintainer_id, visibility, companion_ids, reversed_at, created_at, hlc, clocks)`; `remap_entry (remap_id, entry_id, mode, past, counts, handles)`; `remap_member (remap_id, entry_id, side CHECK IN ('from','to'), member_id, position)`; private ingest-ledger checkpoints; `identity_release` journal per (source account, viewer), staged/released snapshots, due floors and selector manifest; card variant keys and view-specific open-poll tally cache (§4.8–§4.9) |
| I4 | `identity_time_rules` | system offset schedule (plain JSON, field clocks); release-journal support for relation and condition changes |
| I5 | `identity_composition` | `composition_version (account_id, owner_kind CHECK IN ('member','state'), owner_id, since_at, op_id, hlc, composition, PK (account_id, owner_kind, owner_id, since_at))`, one row per `since_at` holding its winner (a null `since_at` stored as the minimum integer); readers select the row in force at `at`, never a "current" column |
| I6 | `identity_layers` | `front_lock (account_id, front_id, subject_type, subject_id, layer_id, strength, hlc)` WITHOUT ROWID; `named_front_presence.layer_ids` (JSON, null = `[layer_id]`); `named_front_layer_follow (account_id, front_id, layer_id, source_front_id, source_layer_id, is_overridden)`; `follower_front_view.layers` (JSON `LayeredView`, null until the first I6 reveal; D-267) |
| I7 | `identity_views` | `view_rule (id, account_id, target, is_enabled, name, condition, result, mode, on_unknown, sort_key, deleted_at, clocks)` |

**Step 1's two (D-520, D-522).** Step 1 builds two of these first, reserved in the numbers ledger:
`0042_identity_remap` (slice I3a: `remap`, `remap_entry`, `remap_member` only; the release journal,
card variant keys and tally cache wait for I3g/I3x. As built: `remap_entry.position` keeps the
payload's entry order, and the reversal's winner is `reversed_hlc`/`reversed_op` beside
`reversed_at` instead of a `clocks` column, as migration 0028's pairs; DATA_MODEL §4.1c) and `0043_identity_relations` (slice D1a: the I1
row's relation columns and `relation_end`; `identity_cache` is already 0039). A slice that merges
second renames its file to follow the integration's highest, as the ledger says.

`scripts/projection-check.py` reads DATA_MODEL's catalogue; each slice adds its kinds there with
their columns (or `HANDLED` entries: `ends` → `relation_end`, `entries` → `remap_entry`/`remap_member`).

### 3.4 `PROJECTION_VERSION` and caches

`projector::PROJECTION_VERSION` (now 17, which added `reaction_at`, §4.9; 10 is D-488 phase 2C's whole-copy snapshot digest, see SYNC
§7.3; 11 is I3a remaps; 12 is D1a relations v2 and Dual groups; 13 is I2a1's explicit event versions; 14 is R2a1's v3 `"inherit"` overrides and relation provenance) goes up once in each slice that changes what core
recognizes: I1 (relationship and type v2), I2 (the held set inside `front_systems`, review v2), I3
(remaps), I4 (general effects and time_rules), I5 (compositions), I6 (v3 front changes, locks, layer following), I7 (view rules). Saved
web projections then rebuild from their retained ops (FRONTS "Saved web UI projections"); nothing
is lost. `fronts.rs` `CACHE_VERSION` goes 1 → 2 in I2 and 2 → 3 in I6. `identity_cache` has its own
version, bumped whenever `Config`'s shape changes.

### 3.5 How a v1 client's ops are read

- v1 front ops keep v1 semantics in the fold: one layer per entry, Add moves, one primary
  (FRONTS "Compatibility"). On a front that has v2 state, a v1 Add or Update replaces that
  subject's entry with a single layer, as it always did; old devices can't write to such an
  account anyway (§11.2), so only history and pre-gate outboxes produce these.
- v1 relationships are descriptive pairs and gain effects only through their type: editing a type
  to add effects gives them to every row of that type, so the type editor lists how many rows it
  will change before saving.
- v1 `member_subsystem:` prefs keep working as the fallback described in §5.6.
- v1 `front.review_resolve` keeps closing D-037 cards; v2 ones are opaque to old cores.

### 3.6 The `member_subsystem:` pref is migrated, never deleted

**Nothing is written until a person turns a switch (D-559).** Until then the pref `member_subsystem:<m>` = G reads as
a Contains link with no overrides, which is what the row below would say. The first switch turned for `m` (§5.6)
writes, in one unit: `reltype.set` for the Contains template (stable id,
v1 and v2 ops, if absent) and the row `relationship.set` `{form: "v2", type_id, ends: [{role: from, kind:
member, id: m}, {role: to, kind: group, id: G}]}` (a member→group row has no v1 form, §3.1) at id `stable_id(account, "contains:" + m)`.
It is v3 there, with every effect. An older pref copy, or an API token's, may be v2 with no
overrides: the type's defaults equal today (§5.6). The pref stays.

The row records `migration_source`, the exact pref op copied. It is a materialized fallback,
with **no new link clock**: its effective link value/clock is the current winning pref, not its
own creation HLC. An old device may still edit while the account needs no identity level (§11.1);
a later-arriving old pref edit therefore still wins. Do not manufacture a
user edit to repair a stale migration; the projected row follows the pref while it is fallback.
The materialization is the whole row: a `migration_source` write that does not itself name the
Contains type and the exact pair at the stable id (a sparse edit, or a row of another type there)
is an ordinary link control with its own clock, so the answer never depends on arrival order
(R2a1 r4). Because such a write can point the row away from the pref that an old device reads, it
sets `ident1` (§11.1), so projection, the resolver and the gate read it alike (R2a1 r5).

New clients **write both** on an explicit link/unlink: an ordinary (non-migration) ends edit or
tombstone/restore and the matching pref value in one batch. Projection persists the winning
**explicit** link target/tombstone (`explicit_ends`, `explicit_deleted`, `link_hlc`, `link_op_id`)
**separately** from migration writes, so a delayed higher-HLC migration materialization can never
overwrite an explicit user target or tombstone; the winning explicit control maps onto
`Relation.link_clock` and `Relation.link_op`. Among explicit row link controls (ends, delete,
restore) and pref writes, select the greatest HLC, smaller op id breaking a tie (the existing
canonical LWW replay rule); an unlink yields null. Migration controls never compete. Keep effect
overrides independently by LWW-F; an old pref edit does not erase them. Concurrent migrations all
reference the same stable row; their source ids are provenance only. From the same ops these
candidates and their total order are identical; arrival order and the migrating device's clock
cannot replace a newer user intent. Additional Contains rows are ordinary rows; this bridge applies
only to the stable legacy link: a row of the Contains type at that id whose ends are exactly the
`from` member and one `to` group, in either order (R2a1 r4). Core answers that in one predicate,
`identity::is_stable_bridge`, which projection, the gate and the resolver all ask (D-443). Any other
row at that id (another type, an extra end) is an ordinary row in all three: the pref never
competes with it, so it never takes the pref's group, an unlink never hides it and a newer pref
never restores it once deleted. The pref then acts as though no row were there and adds its own
Contains link under the same id beside that row (R2a1 r5).

**Whose switches count (S1a).** Switches act only on a link the pref decides. The link and the effects of the stable
row are won by different writes: a pref copy never moves an explicit link, yet its effects win the row's by LWW-F. So
the effects of a row that names a `migration_source` count only while the pref wins the link **and** the row's `ends`
as last written, by anyone, are exactly this member and the pref's group. While a write of the row's own decides the
link, whatever member or group it names, the same pair and one that is no bridge included, the row is as its type
ships it. The switches count again once the subsystem is chosen again for that group. A row without a
`migration_source` is an ordinary relationship: its effects are its own, and only a newer pref for another group sets
them aside with the link. Core has the one rule (`relation_from_fields` sets `Relation.effects_for`, `expand` asks
it); the server's loader and a device hand it the same stored fields: `ends` as last written and `migration_source`
beside `explicit_ends`.

**Several members, one group (D-521).** Prefs are keyed by member, so two members may name the same
group G (the halves of a dual sharing their subsystem, §5.4.1). Each migrates to its own stable row
`contains:<m>`, and both rows act, because Contains is exclusive on the `from` side only (§5.3).
Nothing that worked through the prefs stops working after migration; until then the pref fallback
answers the same, on the server (`perms::with_parts`, keyed by member) and in core.

---

## 4. Lineage and remap (R02)

### 4.1 A remap and its entries

A remap is a point in time (`effective_at`, optionally ending at `until_at`) where some members'
lineage breaks and others map onto them. `scope` says what kind (owner: full, partial, local;
`root` is the member whose own lineage or submembers a local remap covers); `full` must name every
live member, which the device checks and the server checks against the members it knows. Each
entry maps a group of members (`from`) onto others (`to`) in one **mode**:

| Mode | Owner's words | Heirs (what `from` reads as now) | Default `past` | The device also writes, by default |
| --- | --- | --- | --- | --- |
| `dormant` | go dormant, archived | itself | `keep` | `member.archive` |
| `recreated` | created again, keeping lineage, history and visibility | `to` | `heirs` | the `to` members (`member.create`), with the same profile audiences when "Same people can see them" stays ticked |
| `replaced` | replaced fully, a new member takes over the lineage | `to` | `heirs` | `member.archive` of `from` (ticked) |
| `shared` | replaced partially, convergent lineage | `from` and `to` | `both` | — |
| `unknown` | in an unknown state, keeping lineage | itself | `keep` | — (shown "unknown since 1 Dec") |
| `ended` | lineage ended, nobody mapped | nobody | `keep` | `member.archive` (ticked) |

**Swapped members** (D-525, owner: "Ask each time"): a `from` member that is also a `to` of the
same remap (replaced A→B with B→A) goes on as the other's heir, so the table's `member.archive` does
not apply by default. The sheet asks "Archive the swapped members?" (default no) whenever the
preview's `swapped` is not empty; the answer goes back as `Inputs.archive_swapped`, and then they
are archive companions like any other (§4.11's tick rule).

`past` (per entry, the user's choice in the preview): what records written **before** the remap
read as. `keep`: their original member. `heirs`: the heirs. `both`: the original and the heirs.
`counts` (`merged`/`split`) is chosen per converging group (§4.9); `handles` (`keep`/`pass`) per
entry (§4.4).

### 4.2 Resolving a recorded id

Applicable remaps: not reversed (§4.7), not held (§8), in the total order (`effective_at`, `hlc`,
`id`). A remap applies at time `at` when `effective_at ≤ at` and (`until_at` is null or
`at < until_at`), or, for `Reading::Record` only (D-270), when `until_at ≤ at` and the record
was written within the bounded epoch, `effective_at ≤ written_at < until_at`.

```
lineage::resolve(l, id, written_at, at, reading) -> Heirs:
  ids := [id]
  recorded_as := None
  for each remap R applicable for (at, written_at, reading) (above), in order:
      ids := ids with every x named in some entry e of R replaced, all at once, by:
          reading = Record and written_at < R.effective_at:  keep → [x], heirs → heirs(e), both → [x] ++ heirs(e)
          reading = Record, mode = shared, written_at ≥ R.effective_at:  [x]   (D-530)
          otherwise:                                         heirs(e)
  dedupe ids keeping first positions; ended := ids is empty
  recorded_as := if ids = [id] then None else Some(id)
```

- **Epochs.** Between two applicable remaps that touch an id, its reading doesn't change: a date
  resolves against the last remap before it and holds until the next (owner).
- **Shared lineages carry on separately** (D-530, owner). After a `shared` change both sides are
  still here, so a record written from the remap on reads as whoever wrote it, with no "recorded
  as". Only records from before it follow `past`; Current still reads as both.
- **Swaps.** All entries of one remap replace at once, so A → B with B → A swaps them: a
  permutation, applied once. Nothing inside a remap is mapped twice.
- **Across remaps** the steps compose in the total order: a finite fold, so no fixed point and no
  limit is needed. "Cycles" across remaps (A → B, later B → A) are just two steps.
- **Time-bounded mappings** (D-270, owner). **Current** expires at `until_at`: after it, A is
  A again for access, presence and every "who is this now" question. **Record** keeps the
  mapping for records written within the bounded epoch, `[effective_at, until_at)`, at every
  later query time; records written before `effective_at` or from `until_at` on read as if the
  remap had expired (their `past` no longer applies once `until_at ≤ at`). Records written as the
  heir meanwhile stay the heir's. No history is rewritten: the stored ids never change, only the
  reading. Example: A→B on [100,200) (`past: heirs`), B→C from 200 (`past: heirs`). Before 200, A
  reads B (both readings). At 250: by Current a stored A reads A and a stored B reads C; by
  Record a record of A written at 150 reads B through the kept step and then C through B→C
  (written before 200, so B→C's `past: heirs` applies), `recorded_as: A`; a record of A written
  at 50 or at 220 reads A. The preview (§4.6) shows both readings before the remap is written.
- **Provenance.** `recorded_as` is the original input id, decided once after the fold, never an
  intermediate heir. A→B then B→C gives `[C], recorded_as: A`, including a record from before
  A→B with `past: heirs`. A swap back to the original gives no badge, but `why` and the stored
  reference still expose the full path to our devices. All are finite ordered substitutions;
  neither arrival order nor wall-clock state is an input.
- **`Reading::Current`** answers "who is this now" (access, current presence); **`Record`** answers
  "whose is this record" (authorship, history, reactions, votes) and honours `past`.

### 4.3 Concurrent remaps

Two remaps neither of whose devices had seen the other (`seq`/`seen_seq`, as §8.2) and whose
member sets touch (a `from` of one meets a `from` or `to` of the other) are a clash: the later by
`seq` is held `late` (§8). Disjoint concurrent remaps both apply.

### 4.4 Access through the mapping

Mapping confers access (owner), and the preview says so before anything is written. Nothing is
rewritten: every reference keeps the id it was written with and is read through stage 1.

| Reference | Read through lineage? | Reading | Notes |
| --- | --- | --- | --- |
| Chat lists `member_ids` (D-097, D-098, D-110) | yes | Current | heirs see the chat, may speak where the list allows; dormant and unknown keep it; ended → §4.5, the one place that reads the maintainer (D-560) |
| Chat exclusions (§5.7) | yes | Current | an ended member's exclusion drops |
| Message-level `members` audiences | yes, the list only | Current | still matched against recorded presence; widened only by `see_messages` edges toward a listed member (D-265), never by `see` or `present`; a list whose members all ended reads as nobody (`Readers::Only([])`), never as unrestricted |
| Relation ends | yes | Current | an end resolving to nobody makes the row inactive (listed in the preview); never the maintainer |
| Composition parts | for time and overlap only | Current | attribution and the overlap prompt read heirs (§6.5); a blend's audience and announce operands are its recorded parts, never heirs, as `visibility` and `notify_policy` never move (§6.4); never the maintainer |
| Group membership (effects: `@group`, Contains parts, chats listing a subsystem) | yes | Current | for every effect a group's members are its stored members read through lineage, active ones only (§5.3 step 3), so an heir is inside the subsystem without being written into it. The stored membership itself never changes: the preview offers to add heirs to the groups as real ops, for display and D-126 handle paths only |
| Member lists (`list.*`) and feeds' `from:` | yes | Current | |
| Sticky speakers (`autoproxy:` `member`/`members`), room speakers | yes | Current | |
| `notify_member:<id>` rules | yes, as fallback | Current | the heir's own rule wins when set |
| Post alerts (D-106 `post_alert`) | one heir only | Current | for `recreated`/`replaced` with one heir, and only while the subscriber may open the heir's profile (D-101) |
| Authorship of messages, posts, switches | yes | Record | `past` decides; the original is always inspectable ("recorded as Wren") |
| Mentions | display yes | Record | pings already sent stay; a new `@Wren` after the remap pings the heirs' rules |
| Reactions, poll votes | yes | Record | counts per §4.9 |
| Read marks (`reader_member_id`) | yes | Record | a heir's position is the furthest of its own and its lineage's marks |
| Current presence | yes | Current | a fronting Wren reads as Ember from `effective_at`; followers see it only at a reveal (§4.8) |
| Claimed handles (D-126, D-146) | no | — | stay on the member, reserved (D-146); `handles: pass` makes the device write `member.set {handles}` removing them from `from` and then adding them to the heir, in that order in one batch, through the ordinary conflict check |
| Member states, profile parts, field values, `visibility`, `notify_policy` | no | — | the heir's own; `recreated` offers to copy audiences (ticked) and field values (unticked) |
| Follows, buckets, channel and space permissions | no | — | account-level; a remap never changes another account's access |

A `notify_member:` rule is the stored rule of the member it names; lineage only supplies a
fallback for an heir that has none. So after a swap A ↔ B a mention of A pings B under B's own
stored rule whenever B has one, not under A's; A's rule applies to B only while B has no rule
of its own (I3f r2 finding 10 records this as the current behaviour, not a new decision).

### 4.5 The maintainer, dangling references, and "no longer present"

A reference is **dangling** when its Current reading is nobody (an `ended` entry).

- **With a maintainer** (`maintainer`, a member the remap may also create, owner: "a temporary
  member"; D-560): a chat kept to certain members that would otherwise close, because every one of ours it lists
  has ended, stays open for the maintainer (`Reason::Maintainer`): they see it, speak in it, and it rings for them.
  Nothing else reads the maintainer: not member lists, sticky speakers, the ended member's own notification rules, chat
  exclusions or message audiences, and never relation ends or composition parts: a maintainer must
  not become someone's duality. Chat info says who keeps it ("Kept open by Moss after Kai's remap.").
  Only a member of ours who exists and is not deleted can stand in; an archived one
  does as an archived listed member would. That is asked of the member the chain ends at, not of those on the way: one
  who is gone may still read as somebody, or have ended naming another. A candidate who falls away leaves it to the
  next generation, and with none left the chat is closed. One function answers it (core's `lineage::stand_in`), for
  the chat, the preview and, on the server, notifications (`access::identity::chat_heirs`).
- **Without one:**
  - an internal members' chat (D-097) that nobody of ours can see any more, listed or inside a
    listed subsystem, stays hidden for us, and Chat info says "Kai is no longer present";
  - a D-098 chat whose kept set on our side becomes empty is **closed for us**: hidden, nobody of
    ours may speak (the server refuses), no pings. Its `member_ids` are never edited, because an
    empty list would make it an ordinary DM that the whole system sees (§0.12). Our timeline
    derives a centred notice, "<shown name> is no longer present", linked to the remap and chat;
    it is not a `message.send` op. The other side receives that notice only through §4.8's
    released identity view, with the member name only if all required ends may be shown; otherwise
    no notice. It grants no chat or history access. The private source remains in the log.
- **Reviving** the lineage later means reversing the remap that ended it (§4.7): that reopens what
  was closed, and nothing else needs writing. A later remap of the ended member does not: once the
  ending applies the fold (§4.2) has nobody left for a later change to start from.

### 4.6 `remap::preview`

```rust
pub fn preview(cfg: &Config, m: &Moment, remap: &Remap) -> Preview;

pub struct Preview {
    pub settled: bool,
    pub rounds: Vec<Round>,                 // the whole resolver re-run with the remap, round by round (≤ limit)
    pub members: Vec<MemberChange>,         // per entry: from, to, mode, past (default), will archive / create
    pub swapped: Vec<String>,               // D-525: from-members that are also a to of this remap, sorted;
                                            // kept unless the sheet's answer (Inputs.archive_swapped) archives them
    pub gains: Vec<Gain>,                   // heir, what (chat, private chat, relation, list, group effect,
                                            // notify rule, post-alert subscribers: a count), via which from-id;
                                            // for chats, everyone who can see them, through subsystems too (D-110)
    pub losses: Vec<Loss>,                  // what dormant, ended or replaced members stop reaching now
    pub dangling: Vec<Dangling>,            // reference, fate: Maintainer(id) | NoLongerPresent | Inactive (relations)
    pub converging: Vec<Converging>,        // heir, from-ids, open polls: tallies merged vs split; reactions:
                                            // counts merged vs split; default Merged
    pub handles: Vec<HandleChoice>,         // claimed handles on from-members; default Keep
    pub conflicts: Vec<Conflict>,           // overlapping remaps, exclusive relations broken, one_shown groups
                                            // changed, a scope `full` that misses members; each with its default
    pub bounded: Option<Bounded>,           // D-270, only with `until_at`: what Record keeps and Current expires
    pub fronting: Vec<String>,              // from-members fronting now: "followers see this at their next reveal"
    pub export_first: bool,                 // always true: the screen asks for a full export (D-068) first
}
```

`Bounded { until_at, kept: Vec<Kept>, expires: Vec<Expiry> }` lists, for a remap with
`until_at`, the record kinds written within the epoch that keep reading as their heirs in
history after `until_at` (messages, reactions, votes, switches: counts per kind and heir), and
what returns to the original member for access then (chats, speakers, relations, groups). The
screen says it in one line ("After 1 Mar, history written between 1 Dec and 1 Mar still reads
as Kb; access goes back to Kit") beside the date field (D-270).

The sheet's own answers go back in and it previews again: `Inputs.archive_swapped` (D-525) and
`Inputs.archive`, the person's archive ticks (member id → bool, each over the default tick), so
what it shows is what confirming would write (I3b).

The remap screen is built from it and writes nothing until confirmed. If `settled` is false the
remap is refused with the rounds shown as sentences (owner: "reject, roll back, and inform user,
showing the result of each step"); nothing was written, so there is nothing to roll back. The
export (the D-068 bundle) is a safety copy, not something the app restores from (interview).

### 4.7 Reversal

`remap.reverse {reversed: true}` makes the remap stop applying at every time. Everything written
since stays and reads through the earlier lineage again (interview); members the remap created
stay (they are ordinary members now), and the device offers to unarchive those it archived
(ordinary ops). `reversed: false` re-applies it (LWW). Poll tallies are recounted (§4.9).

Heir selectors, derived closure notices and grouped counts depend on the active mapping, so
reversal withdraws/replaces them in the same released revision (§4.8); readers never use a stale
heir card merely because they still hold its ciphertext. New members, copied audiences, group
edits and passed handles are ordinary user-approved ops, and remain: reversal is mapping-only
(R02). The confirmation lists them and offers compensating unarchives/handle transfers, subject
to today's handle conflict checks, never automatic overwrites. The closure notice is absent once
the channel reopens, with its private historical explanation still inspectable. All dependency
checks use the canonical remap/reverse LWW fold; no physical deletion is needed.

### 4.8 What other accounts see, and when

**The first version (D-565, D-566, D-567, owner, 2026-12-29)** shares simple names only: one member who became one other
member, in effect, without an end, `past: heirs`, neither member in another live share. It lives in a
server-only register (`remap_share`, `remap_share_reader`, outside the op log, sync and exports;
`remap.visibility` stays private). Sharing and stopping need a connection (`GET /remaps/sharing`,
`PUT`/`DELETE /remaps/{id}/sharing`), Stop always wins, and a restore or move starts with nothing shared. Readers admitted
together wait for the slowest delay in their group; archiving or deleting either member, reversing the
remap, or Stop ends sharing at once in the changing transaction. It is on by default; an operator can switch it off,
which hides the names and keeps what was set (OPS.md, "Sharing remaps"). The server puts the name on the cards friends
already read, so their apps need no update. Only the two apps of the person who shares have new screens
(REMAP_SHEET.md). The rest of this section is the later design.

- **A remap sends nothing.** No notification, no follower or space view change at the remap's real
  time (R08).
- **Records**: after release, other accounts see the current reading (owner: Account Y sees Aa
  sent the message), respecting each record's `written_at` and each remap's `past`. A **heir card
  selector** is an extension of E4's cards, not an overwrite of A's ordinary card. Our device
  writes `card.set {space_id?, of_type: member, of_id: A, variant: <opaque selector id>,
  read_from, read_until?, written_from?, written_until?, as_ids, source, card}` (§3.2). Intervals are
  half-open; missing bounds are infinite. A selector's `as_ids` is the composed Record answer
  for that rectangle of query time × written time, not just one remap's `to`. `both` names the
  original and heirs in order. Devices partition at all effective/until and record-time
  boundaries of applicable remaps, so chained and bounded mappings have disjoint selectors;
  uncovered rectangles use A. `card` seals the shown cards for the selected ids; it contains no
  composition, raw remap id or reason. A selector carries no merge policy: a policy is a property
  of each final heir, decided per viewer (§4.9), and a scalar on a selector naming several heirs
  could not carry it. Plain selectors have source provenance privately, so the
  server validates their eligible mapping and scope before release. The check uses every
  applicable (unreversed, unheld) remap of the account: no `effective_at` or `until_at` of a
  remap naming an id on A's composed path may fall strictly inside the read interval, nor an
  `effective_at` or (D-270, Record keeping the bounded epoch) an `until_at` strictly inside the
  written interval; then `lineage::resolve(A, w, t, Record)`
  is constant on the rectangle, and it must equal `as_ids` with `source` listing exactly the
  entries it used. A selector made stale by a later remap (R2 mapping H onward inside a
  selector's open read interval) therefore fails and is withheld until devices rewrite it. Invalid/stale selectors are
  withheld, never used as an authorization fallback. Every endpoint and every mapping on the
  path must be shared to that viewer by the remap's `visibility` (default only us) and have an
  otherwise eligible ordinary card. A hidden end or private mapping gives A's ordinary card.
  Space selectors additionally require member names on and current membership/history access;
  they never create a card grant by themselves.
  Track E's card row key is extended to `(space, of_type, of_id, variant)` for new selectors;
  encode it with length-prefixed fields, never an ambiguous delimiter. Existing ordinary cards
  retain E4's old three-field AD row key (absent variant), so their ciphertext still opens.
  The sealed `card` path stays `card`. Selectors are
  staged in the owner's account, never forwarded raw as ops to another account. Delivery,
  replacement and null eviction are atomic at §10.2's identity release, as are author-card REST
  answers, post cards and offline view sync. The external reader selects only within the last
  released revision, at that revision's query time; local clock passage cannot expire/reveal a
  mapping early. Effective/until boundaries schedule new facts at the server. Reversal replaces
  the selector manifest, including nulls, at a reveal. Cached old selectors are ineligible then.
  These are explicit amendments to ENCRYPTION §3.3/§4.5, not features E4 already supplies.
  **Before E4** (D-520, owner, 2026-12-11; replaces D-268's "I3 waits for E4"): I3 ships first.
  An heir is then shown with **the heir's own ordinary card**, today's plain profile card
  (`profiles::visible_card` under the heir's `visibility`), never a copy and never a widened one.
  The selector itself carries no card: it is `as_ids` per rectangle, and before E4 it is derived
  by the server from the plain remap rows it already projects (`remap`, `remap_entry`,
  `remap_member`), with the same rectangle check and the same eligibility (every endpoint and
  mapping shared to the viewer, each heir's ordinary card eligible), served only through §10.2's
  release. When E4 lands, heirs move with every member: the heir's card becomes its E4 card, and
  devices write the sealed `card.set` variant above only if E4's grants cannot already give an
  eligible viewer the heir's own card (E4 decides). Until a variant exists the derived selector
  keeps serving, so nothing falls back to A's card at the switch. **Step 1 shares no remap**
  (§13.1): `visibility` is always Private, so every external reader keeps seeing recorded authors
  with A's ordinary card, exactly as today, until slice I3x builds the release; companion ops
  reach other accounts only as the ordinary ops they are, and the remap screen says so (§4.11).
- **Follower and space front views**: a remap of a fronting member is queued as a new identity fact
  (§10.2) and due no sooner than settle + the ceiling's delay after the server accepted it (the
  D-159 `states_due` rule); the revealed entry names the heir only if the heir is announced to
  that follower, else follows `hidden_subjects`.
- **Profiles and directories**: the heir shows under its own audiences, but an identity-derived
  creation/archive/visibility change is held to the same release, including counts, avatars,
  errors, validators and view-seq updates. No new card or copied public profile can bypass it.
  Widening can wait indefinitely if the viewer has no permitted reveal (§15.25).

### 4.9 Poll tallies (D-086) and merged or split counting

**What is built (D-564, owner, 2026-12-29):** reactions only, on our own devices, worked out by the device. Polls
keep their recorded totals for everybody, and other accounts see recorded counts. The rest of this section is
the later design; its poll part needs one absolute result per reader, held by the server.

- **Whose a reaction is comes first**, by the account of the member who reacted (never the message's author). Only our own
  go to core. Another account's, named or "Someone" (D-154), is always a count of its own, and nothing about it (its
  time neither) can change how ours count.
- **One function decides**: core's `identity::counting::groups`, for web and Android alike (`countGroups`;
  `fixtures/identity/lineage/count_groups.json`): which reactions count together, and whose tap takes a count away. It is
  asked per message or post and emoji, so hearts on two messages never become one. Each app asks for all its chips in one call when a
  reaction or a remap changed, not at all without remaps, and makes **one list of chips** from the answer
  (`reaction-count.ts`, `ReactionCounts.kt`): every number, name, button, sheet and tap reads that list.
- **When a reaction was written** is the `Op::time()` of the add that wins, projected as
  `reaction_at` (`{at}`, under the key of the `reaction` set). Removed and added again: the later add's.
- **Whose policy**: each reaction goes by the entries that apply to it. It reads as its heirs under Record at its own time; for
  each heir H, the last entry in canonical order that lists H in `to`, among the remaps applicable to **that reaction**,
  says merged or split. No such entry (H's own reaction, usually): it joins those that count as one on H and
  decides nothing. Reactions that share such an heir are one count, directly or through others. This holds for a chain,
  a swap, a bounded remap that has ended (D-270: it still decides for what was written in it) and an heir who has since moved on with `past: keep`.
- **Where this differs from the later design below.** Below, H has one policy for the whole partition, from the entries whose
  `to` *resolves* Current to H. Here it is asked per reaction, so none decides for another and taking one count away can't
  split or join the rest. And `to` must *list* H: a swap is one simultaneous substitution, so in A → B merged with B → A split,
  A's old reaction reads B and is merged there; resolving the destination again would wrongly ask B → A. Whoever builds the poll part chooses one of the two
  for both, or says why they differ.
- **Decided here beats the server's list.** A post read from the server lists our reactions too, perhaps from before a tap. If this
  device holds a decision about a member's reaction, given or taken back, that stands; what only the server lists is added once.
  In a thread every post of ours (the post, what it answers, replies, quotes) uses the list read with it, an empty one too; only
  without one the activity on our posts.
- **Who reacted** reads `Ember (from Wren and Kai)`; a single reaction that counts as somebody else reads `Ember (from Wren)`.
- **A tap** on a count that holds the speaker's own reaction, or that a reaction of theirs written now would
  join, takes away every reaction in it, and the chip goes down by one. Any other tap adds the speaker's own, and the chip goes up by one. (Taking away
  only one of Wren's and Kai's would leave the count where it was, as if the tap had failed.)
  - *Ambiguous*: a speaker who became both H and J would join H's count and J's, and adding theirs would make one of the two.
    The tap takes away one of them: the one with the fewest reactions, then the one with the smallest member id. The
    order they arrive in changes nothing.
  - *One change*: several removals by one tap are one sync unit (SYNC §6.5): saved, sent and refused together. This
    assumes a server that knows units (D-547); an older one ignores the field and could take one removal and refuse another. The sheet
    for several members (D-142) lists each recorded member and writes what the person changed in it, over who has reacted by then, one op each.
  - *Who may*: taking back is judged as the server does, by who the recorded members read as (core's `recorded` query), so what
    Wren and Kai left in a private chat of theirs is Ember's to take back though neither can write there. An heir who is
    kept out of the chat stays out. Adding still needs a member who may speak there. If one of them may not,
    nothing changes and the person is told. Held messages and archived chats take no reactions.
- **Nothing is written, sent or stored on the server** beyond those ordinary ops; REST and exports keep recorded reactions.

- `polls::after_op` also runs for `remap.create`, `remap.reverse` and their held resolutions:
  every **open** poll with a vote by a member of a converging group is recounted. A closed poll's
  last tally stays final (D-136).
  Recount identity **views**, not an unfiltered shared `message.poll_tally`/`post.poll_tally` op: the parent's ordinary
  derived tally continues to count recorded ballot rows. Own-account grouped results and each
  viewer's grouped result are separate server-derived read/view records, published only by the
  identity release path. No private/reversed/staged partition is serialized into a space op,
  socket digest, webhook or global counter. Upgraded readers prefer their eligible tally view;
  older readers retain recorded totals, without receiving lineage they cannot interpret. This
  is an explicit D-086 extension, not a new client-computed authoritative tally.
- A **converging group** is a partition of active ballots, not of raw remap entries. A ballot is
  a register's current vote (one per poll and member, or account), kept only if `poll::tally`
  would count it: a withdrawn (`choices: []`) or invalid vote is dropped **before** the graph is
  built, so it neither links to a token nor competes for a component's winner. First
  resolve each ballot's voter with `Record(voter, vote.written_at, at)`; votes retaining their old
  id under `past: keep` have no link to an heir merely because the entry lists them. For each
  final heir H, choose the last applicable entry in (`effective_at`, HLC, remap id, entry id)
  order whose `to` resolves Current to H; its `counts` sets H's merge policy. With none, split.
  A vote whose resolved ids include a merged H links to token H (including a vote written as H).
  Connected components of this bipartite vote/token graph are the groups; rows with no token
  are singletons. This handles an A vote resolving to both H and J without duplicating it; a
  bridge may merge several components, which the preview lists (§15.26). A later split policy
  disables that heir token, not a vote's retained original authorship. **Merged**: retain one
  ballot per component, greatest `(HLC, op id)`; **Split**: each original vote row counts once.
  Account-only ballots retain their account key and never merge with member ballots. With no
  applicable mapping the graph has no tokens and today's tally is identical. The sorted finite
  graph and total tie order are pure functions of the same ops, independent of arrival order.
  `poll::tally_grouped` consumes this partition; no HLC-only tie or duplicate vote for a split.
  Tally projection retains the winning vote op id and written timestamp alongside HLC for these
  rules; it does not filter a vote because its recorded member is now archived/deleted (D-161).
- **Reactions** have no server tally. Our devices count a merged group once per (target, emoji);
  use the same partition over active reaction rows and their written times. For another account
  the same rule runs on that viewer's released revision: the released selectors resolve the
  ballots, and each final heir's policy comes from the last entry, in the same order, among only
  the mappings released and eligible for that viewer (every endpoint and the mapping shared). A
  private later entry therefore neither changes that viewer's policy nor withholds an earlier
  visible mapping's selector. The revision carries the resulting `merged_heirs` set; the viewer's
  devices count reactions with it, and the server computes that viewer's
  open-poll tally view from the same released partition; ordinary voting still updates it, but
  an unreleased/private mapping cannot change a public count or version early. Our own grouped
  tally can differ until release; the external default remains recorded votes (§15.27). A closed
  poll freezes its last external partition and result; reversal never reopens it (D-136).

### 4.10 Offline devices writing with old ids

- An out-of-date device can't switch or post once the account needs `ident2` (§11.1); its outbox
  waits.
- Once updated, its queued ops go up unchanged (they are never rewritten). A **front op** naming A
  with an effective time at or after a remap that maps A: one heir → it folds as the heir, marked
  "recorded as A before the remap reached this device" (`Heirs.recorded_as`); several heirs or none
  → held `lineage` (§8), to be placed by us (owner, R09). **Messages, reactions and votes** are never held, because they reach other accounts
  (directly, or through tallies): they read through lineage (one
  heir → the heir, marked; `past: both` → original and heirs; an ambiguous post-remap old-id write
  with no unique author stays A, marked). External readings always use the released selectors,
  never our live remap. An op does not change its stored author or ballot key.
- **An offline remap that arrives late**: if switches recorded meanwhile name its `from` members
  after its `effective_at`, the remap is held `late`. Its options are the owner's: **apply** (full
  temporal reconcile: those switches read through lineage, and any with no single heir become held
  `lineage`), **apply up to the remap** (apply it and discard those switches into Trash,
  restorable: R02's "drops all succeeding operations"; those switches were applied, so they are
  never erased, D-262), or **discard the remap** (a held remap was never applied, so it may also
  be erased, §8.7).
  "Up to" writes a `front.change {action: retract, target_op_id}` (or legacy `front.retract`)
  for each affected switch, alongside the remap's apply resolution. The preview lists those ids;
  the original ops and retracts remain. Trash restores with unretract, then any still-applicable
  lineage/lock hold is shown. It does not pretend a previously ordinary switch was already held.

### 4.11 Step 1: remap before I2 (D-520)

I3 is built before I2 (§13.1), so step 1 holds nothing. Each rule below is what the fold already
gives; I2 later judges only ops after its turn-on watermark (§13, I2), so nothing step 1 decided is
judged again.

- **The level.** Remaps set `ident2` (§11.1; I2's and I3's levels swap because I3 ships first).
  E2a's gate makes a device below it read-only, so an old device cannot switch or post with an id a
  remap moved.
- **Concurrent remaps** (§4.3) are not held: both apply in the total order (`effective_at`, `hlc`,
  `id`), which composes (§4.2). The remap list shows every remap in that order, each with Reverse.
- **A date in the past** is allowed. The preview lists the switches recorded after `effective_at`
  that name a `from` member (a count per member, first and last time) with two choices: **Read
  them as <heirs>** (default; the fold, §4.2: each switch as `Record` at its own time, seen now, so
  when another remap also applies a member's switches are listed per set of heirs) or **Move them
  to Trash** (a `front.change {action:
  retract}` per switch in the remap's batch; restorable with unretract, as §4.10's "apply up to").
  Messages, reactions and votes are never moved: they read through lineage (§4.10).
- **A device that had not seen the remap** and writes with an old id after it: the op is stored
  unchanged and read through lineage like every record. One heir: the heir, marked "recorded as
  Wren before the remap reached this device"; several heirs: all of them, marked the same; an
  `ended` member: nobody, and history keeps it as recorded. I2 later holds such front ops
  (`lineage`, §4.10) from its watermark on.
- **Who may speak** (D-098, D-264): a write's stored speakers (a send's authors and segments, an
  edit's folded attribution, a reaction's `member_id`) are each read through Current at the
  write's time, by one core rule (`Speakers::allows_recorded`, which the server's
  `speaker_denial` and the reference's G7 both ask). A speaker list admits a recorded id that is
  itself listed (a live choice is never mapped twice: after a swap A ↔ B, B speaks in A's chat) or
  whose heirs all are (the heir edits and un-reacts the old member's records, and an old device's
  send stands); an `ended` id has no heir and stays refused. An exclusion is hard on the recorded
  id and on every heir, so excluding Wren also refuses an offline send recorded as Wren after
  Wren → Ember. Nothing is rewritten and no privilege is added: the account could write as the
  heir anyway.
- **One kept set** (D-097, D-098, D-443): whether a reader's front holds a kept chat is core's
  `kept_open`, which shares `chat_at`'s kept set (listed members read through lineage, then
  `see`), for every account, with remaps or without; there is no second (SQL) copy. A chat that
  can keep nothing (`may_keep`) is answered without resolving anyone.
- **Cost** (SPEC §9, ACCESS §4.3): the server's readers take stages 1–3 from the identity cache
  (`ChatReader` asks `access::identity::identity`, its chats one space at a time), and
  `access::identity::lineage` keeps an account's `Lineage` per config revision (every remap op
  bumps it), so a page, a fan-out or a delivery run reads the remap rows once per revision per
  thread. An account without remaps pays one indexed lookup to learn that.
- **The batch** (I3b; `fixtures/remap_batch/`, the words in `docs/REMAP_SHEET.md`): creates,
  archives, handle removals, handle additions, group additions, the `remap.create` naming them all
  in `companion_ids`, then the retractions of switches moved to Trash (not companions). The device
  checks every op before it adds the first (`Replica::create_batch`), so a refusal there leaves
  nothing behind; the switches moved are exactly those the preview counted. An account without
  named fronts writes the legacy `front.retract`. The server judges each op on its own: a remap it
  refuses afterwards leaves the companions it already took, and *Sync issues* says so.
- **Companions** are the ordinary ops they are, with today's timing. A `recreated` heir is created
  with audience only us ("Same people can see them" is not offered in step 1: R08, nothing new
  reaches a friend at the remap's real time). Archiving a `from` member who is visible beyond only
  us is unticked by default, with the line "Friends who can see Wren will see Wren archived as soon
  as you confirm." Passed handles are ordinary `member.set` ops (§4.4). A swap's members
  (`Preview.swapped`) are kept by default and the sheet asks whether to archive them (D-525, §4.1).
- **A partial remap of a subsystem** is scope `local` with `root` the subsystem member; its entries
  name members inside. When the group is shared (D-521), the preview adds "Also inside San Tiago"
  for each entry whose member another container holds.
- **Converging groups**: the preview asks "Count as one in polls and reactions?" (default yes,
  §4.9) and stores it. While it is on, the line under it says "Reactions count as one on your devices. Polls
  still count each vote, and friends see separate counts." (D-564); while it is off there is no line.
- **Not in step 1:** merged poll tallies (§4.9), the maintainer (§4.5; built in step 2,
  I3m: until a remap names one, an `ended` member's D-098 chats follow "no longer present" on our side, I3f), sharing a remap with
  other accounts (§4.8; its first version is built since, I3x), remap notes (E3).

---

## 5. Relations with effects (R03) and subsystems (R05)

### 5.1 Relation types

A type is the existing `relationship_type` row (v1: `name`, `inverse_name`, `is_symmetric`,
`color`, `icon`) plus the v2 fields of §3.2. Nothing is hard-wired to a type's name; a template is
an ordinary type the account can edit.

| Flag | Meaning |
| --- | --- |
| `is_symmetric` (v1) | one row reads the same from every end; ends are `peer`, every effect applies both ways |
| `directional` | the row is read from → to (each end has a role); `forward`/`back` are meaningful. A type that is neither symmetric nor directional has asymmetric labels (`name`/`inverse_name`) but its effects apply both ways |
| `reciprocal` | a pair counts only when a row of this type exists in each direction between them |
| `transitive` | the type's edges chain: paths may use any number of them (§5.3) |
| `exclusive` | an unexpanded `(kind, id)` endpoint is claimed by at most one live row of this type; canonical greedy selection in §5.3, others set aside, not deleted |
| `arity` | `pair` (exactly two ends) or `group` (any number) |
| `priority` | which type decides an effect when several relations on one pair set it (higher wins) |
| `ends` | which kinds each role may be: `member`, `group` (its present, active members), `state` (members whose recorded entries carry that blend state as `blend_id`, §6.1) |
| effects | §1.4, one field each |

A `state` end stands only for a blend state: ordinary custom states are used through member states,
whose tags are sealed (D-159, ENCRYPTION §2.2), so the server could not enforce a rule on them and
the device refuses such an end (open point 9).

### 5.2 Relationships

A row (`relationship.set`, v1 plus v2) has a type and **ends**: `{role, kind, id}`, roles `from`
and `to` for directional types, `peer` otherwise. A pair of two members without `form: "v2"` (§3.1) also keeps its v1 fields
(`from_member_id`, `to_kind: member`, `to_id`) so older readers show it; `ends` is authoritative
when present, and writers keep both in one batch. A `form: "v2"` row stays v2-only even if an
edit leaves it two member ends; old readers never show it.

- **Time**: `since_at`/`until_at` (null = always). Rows are in force for `at` in
  `[since_at, until_at)`.
- **Uncertain** (D-261): `certain: false` is a label, not a switch. The row keeps every effect its
  type and overrides give, and is shown with an "uncertain" label. The relation editor warns
  while the row is uncertain and has any effect on: "Marked uncertain, but it still changes who
  sees and speaks: <the effects, as sentences>". Explanations name it too ("Ash sees what Cedar
  sees, through an uncertain Duality"); the resolver itself never reads `certain`. To make a
  relation do nothing, turn its effects off (`off` overrides) or end it.
- **Condition**: an expression over recorded presence and time only (§9.2's `present`, `time`,
  `all`/`any`/`not`), so it can't depend on stage 3 and can't loop. R01's "attach viewing settings
  to people for when they front" is a `see` row with a presence condition: A sees what C sees
  while A fronts.
- **Priority and overrides (D-537)**: `priority` overrides the type's for this row;
  any effect field on the row overrides the type's value for this row only (this is how
  per-subsystem switches are stored, §5.6, and how per-row overrides survive edits to the type's
  effects, D-535). Four-state sparse wire contract (`relationship.set` v2–v3; `"inherit"` uses v3,
  refused on `reltype.set`):
  - **absent key** in a patch = **unchanged** in LWW-F (leaves any previously stored override
    intact; an untouched row inherits from its type);
  - **`"inherit"`** (top-level effect key, or `{forward: "inherit"}` / `{<purpose>: "inherit"}` /
    `{<purpose>: {forward: "inherit"}}`, v3 only) = **explicitly reset** that effect, direction, or
    purpose back to following the row's type (clearing a previously stored override, including
    `inseparable`);
  - **`null`** (top-level, direction, or purpose) = **defer** that effect, direction, or purpose to
    lower-priority relations (ignoring the type's value);
  - **`false` / `"off"`** = **veto** lower-priority relations.
  Because LWW-F merges per top-level effect key (`see`, `present`, `inseparable`, etc.), writing a
  nested directed object or `present` map replaces that effect field as a whole (the writer emits the
  intended subkey states using `"inherit"` / `null` / explicit value, or top-level `"inherit"` to
  clear the whole effect). SQLite and both clients preserve absent/`"inherit"` vs `null` vs
  `false`/`"off"` distinctly so untouched type effects never collapse into priority vetoes or
  deferrals across rebuilds. Directed effects merge per direction (`forward` / `back`); `present`
  merges per purpose and per direction inside each purpose, with `present: "off"` vetoing all five
  purposes unless a row explicitly overrides a single purpose over a type-wide `off`.
- **Visibility**: the v1 `visibility` audience. A viewer is shown a relation only if the audience
  reaches them **and** every end is visible to them (D-107; R08: a hidden end hides the relation).
  A group end is visible when the group's own `visibility` and every expanded member's are; a
  `state` end is never visible to another account (§1.6, §6.7).
- **Other accounts**: effects apply inside the account only; a relationship naming another
  account's member stays descriptive (v1), as today.

### 5.3 From rows to edges

At time `at`:

1. **Live rows**: not deleted, not held (§8), in force at `at` (`certain` is not read, D-261), condition true on
   stage 2's recorded presence (for our own surfaces; another account's are §1.6's), type live; member ends read through lineage (Current), retaining
   `(kind, id)` keys for group/state ends without expanding their contents. A member end reading
   as nobody makes the row inactive. A row whose ends, after lineage, name fewer than two
   distinct keys (a pair, or a directional group row, reading as H–H after a merge) is **degenerate**: inactive, and it
   claims nothing in step 2. Others' display first applies §1.6's viewer eligibility, before
   step 2: for that test only, a group end's members are expanded to check that each is visible
   (§5.2); the claims below still use unexpanded keys. So a row with a hidden member inside a
   group end is gone before it can claim, and cannot set aside a visible row for that viewer.
2. **Exclusive types**: visit rows by (first accepted creation seq, row id), pending last by
   (creation HLC, row id). For each type start an empty claimed-endpoint set. Keep a row iff none
   of its unexpanded endpoints in a claimed role (below) was claimed; then claim all of those. Otherwise set it aside and
   claim none. A–B, B–C, C–D keeps the first and third. For a `reciprocal` type, a row and the
   rows of that type naming the same endpoint set (its reverse) form one unit, visited at its
   first row's position: the unit is kept or set aside whole, and only a unit with a row in each
   direction claims anything, so A→B alone claims nothing and B→C with C→B is kept. A unit has a
   row in each direction when every pair one of its rows gives is given reversed by another of
   its rows. A unit without that is set aside, not carried to step 3, and step 3's reciprocity
   for an exclusive type counts only rows of the same kept unit. Only the ends of the roles the type names are
   claimed and tested (`exclusive: true` every end; `"from"` or `"to"` that role's ends, D-521).
   Groups/states claim their own keys, never their parts: Contains is `exclusive: "from"`, so M→G
   reserves M alone. M has one subsystem group, while any number of members may contain G (a dual's
   halves share one, §5.4.1); a part may be in many subsystems and a subsystem may itself be a part. Unknown creation seq is tentative until the complete prefix arrives.
   Now expand surviving ends in stored end order, members sorted by id within each group/state,
   retaining first occurrences; a group gives its direct members read through lineage (Current,
   §4.4), then the active ones of those; Contains excludes its own
   `from`. Empty expanded ends make the row inactive but do not restart exclusivity selection:
   claims depend on rows, never on group contents, so adding or removing a group member never
   changes which row holds an endpoint (the set-aside row shows in Advanced, and a remap that
   makes two rows collide is listed in its preview's conflicts).
   The ordered greedy pass is deterministic, and set-aside rows stay in the log and appear in
   `Counted.exclusive_set_aside` with their winning endpoint, never as deleted rows.
3. **Pairs**: a directional row gives every from × to pair of distinct members (never x → x); a
   symmetric or peer row every ordered pair of distinct ends. `reciprocal` types keep a pair only if rows exist both ways.
4. **Priority**: for each ordered pair (x, y) and effect, the row with the highest priority (the
   row's, else its type's) whose value for that direction is not null decides, ties by (type id,
   row id) ascending. `present` is resolved per purpose: each of its five purposes is its own
   effect here (§1.4), so a higher row can add `chat_alerts` or turn off `access` alone. The direction is read relative to the row: `forward` when x is its `from`
   and y its `to`, `back` the other way round, either for `peer` ends. A higher row whose condition
   is false or that is inactive decides nothing. An explicit `off` from a higher row removes what a
   lower row would give: that is how R01's "Ag keeps their chats to themselves while away" is
   written (§7.9).
5. **Closures** (monotone, §1.6): with T = edges of transitive types and N = the others, **x
   reaches y** when a path from x to y uses at most one N edge. Overseers therefore apply once;
   Contains and Equivalent chain to any depth.
   - `see`: the kept set of a chat listing L is everyone who reaches some member of L; it shows when
     a kept member is in `present[access]`, seeded by recorded `here` (§5.7 for exclusions).
   - `act`: the speakers of a D-098 chat are everyone who reaches a listed member through `act`
     edges, minus exclusions.
   - `side`: members who reach a speaker.
   - `shown`, `present`: members that reach someone in the recorded front or purpose pool by
     the same path rule, preserving the original seeds first, inferred ids in canonical order.
     `Counted` stores these pools as ordered lists (§1.3), so the order survives to the default
     speaker and read marks.
   - `posts`: direct edges only, own devices only (D-441: one level down; D-452: other accounts see
     only the member's own readable posts). A profile M on our own devices lists M's own posts and
     posts by active members M reaches by a single `posts` edge.
   - `see_messages` (D-265): a message whose `members` audience lists L (lineage-read) is also
     for everyone who reaches some member of L by these edges, `access::audience`, in L's order
     then canonical order, returned as `Readers::Only` (empty when L reads as nobody; §1.3). It shows while any of them is in the recorded front or co-conscious,
     the same match as today; exclusions do not apply (an audience is not a chat).
   - `inseparable`: first resolve unordered pairs by step 4's priority (explicit `false` from a
     higher row overrides a lower `true` and leaves no edge), then take connected components of the
     surviving undirected edges.
   - `listed`: direct edges only.
6. **`one_shown`**: resolve unordered pairs per scope in step 4, then Φ₃'s suppression pass
   (§1.6), not a walk of raw rows. Opposite directed pair choices are not separate constraints:
   this effect is symmetric even on a directional type.

### 5.4 The shipped templates (D-540)

Four editable starter templates ship built in: **Dual** (detailed in §5.4.1), **Equivalent**,
**Overseer**, and **Contains** (D-540; no separate built-in Duality template — a pair-only
non-`present` duality type is easy to make in the custom type editor). Values match the owner's
definitions (accepted 2026-11-17 except Equivalent's `present`, D-263; Dual added in D-520/D-522/D-523).

| | Dual (§5.4.1) | Equivalent | Overseer | Contains |
| --- | --- | --- | --- | --- |
| Owner's words | alternates of one another; only one visible at a time; essentially equivalent while each can be excluded | fully equivalent, differ only in appearance; one can't be excluded without the other; one is the other | sees (doesn't act in) the other's spaces; listed beside them as overseer; looks over, can't act as | a subsystem and who is inside it (R05) |
| Ends | `peer`: 2–32 distinct members | `peer`: members (any number) | `from`: member (overseer); `to`: member or group (overseen) | `from`: member (the subsystem); `to`: group (who is inside) |
| `is_symmetric` / `directional` | yes / no | yes / no | no / yes | no / yes |
| `arity` | group | group | group | pair |
| `reciprocal` | no | no | no | no |
| `transitive` | no | yes | no | yes |
| `exclusive` | no (overlapping rows combine, D-523) | no | no | `from` (one group per subsystem member; any number of members may contain one group, D-521) |
| `priority` | 25 | 30 | 10 | 0 |
| `see` | both | both | forward | back (a chat with the subsystem is also its parts', D-110) |
| `act` | both | both | off | back (D-110: they may speak there) |
| `inseparable` | off (one alternate may be excluded) | on | off | off |
| `one_shown` | `{scopes: [fronts, lists, others]}` | off | off | off |
| `side` | both | both | off | back (D-102, D-103) |
| `shown` | off | off | off | off (D-102) |
| `present` | both for `mentions`, `reading`, `chat_alerts`, `access`; `authorship` off | both, every purpose (`authorship`, `mentions`, `reading`, `chat_alerts`, `access`): one is the other (D-263) | off | off |
| `listed` | off | off | forward ("Overseer") | off |
| `posts` | off | off | off | forward (direct 1-level on own devices, D-441, D-452) |
| `see_messages` | off | off | off | off (D-265: never on in a template; only an explicit row or type edit turns it on) |

With A–B a pair-only custom type (like R03's duality example) and B–C an Equivalent, Chorus infers only what §5.3's paths
give: A reaches C through one non-transitive step and then the transitive Equivalent, so A sees and may
act where C may, because B is C. It never infers that A and C are equivalent or inseparable
(`inseparable` classes use only inseparable edges, so A can still be
excluded alone), that A and C share `one_shown` (`one_shown` pairs are direct: A and C may show together),
or that a relation reaches another account. An uncertain relation acts like a certain one
(D-261); only its label and the editor's warning differ.

### 5.4.1 The Dual template (D-520, D-522, D-540)

The owner's description, verbatim (2026-12-11): "e.g., Foxglove has a dual named San Tiago. they
are listed as one or the other in any given list (depending on who is 'active') and default to
being essentially equivalent. one or the other can be explicitly excluded, but generally are
treated as though they are the same fragment, acting as alternates of the other. foxglove and san
tiago share the same subsystem members, but they act differently (but are ok being treated as
equivalent to their foxglove/san tiago versions, even if they can diverge)."

One of the four shipped templates, **Dual** (stable id `reltype:dual`, §3.1, D-540), editable like
the others: `one_shown` alternates plus `present` (except `authorship`) without inseparability. Each
value, the words it comes from, and the step that makes it act (§13.1):

| Field | Value | From the owner's words | Step |
| --- | --- | --- | --- |
| ends, `is_symmetric` / `directional`, `arity` | `peer`: 2–32 distinct members, yes / no, `group` | "Foxglove has a dual named San Tiago"; "alternates of the other" | 1 (recorded) |
| `exclusive` | `false`: overlapping rows combine (D-523) | "a dual" | 1 |
| `transitive`, `reciprocal` | no, no | — | — |
| `priority` | 25 (below Equivalent's 30) | — | 1 (`one_shown` pairs are resolved by priority) |
| `one_shown` | `{scopes: [fronts, lists, others]}` | "listed as one or the other in any given list (depending on who is 'active')" | `fronts`, `lists`: 1; `others`: 2 |
| `see`, `act`, `side` | both, both, both | "default to being essentially equivalent"; "treated as though they are the same fragment" | 2 |
| `present` | both for `mentions`, `reading`, `chat_alerts`, `access`; `authorship` off | "essentially equivalent", "they act differently" (Q71) | 2 |
| `inseparable` | off | "one or the other can be explicitly excluded" | 2 (exclusions are §5.7, I4) |
| `shown`, `listed`, `posts`, `see_messages` | off | — (`see_messages`: D-265) | — |
| shared subsystem | not an effect: when one alternate is a subsystem, making the dual offers "San Tiago shares Foxglove's subsystem" (ticked), which links the other alternates to the same group (D-521) | "foxglove and san tiago share the same subsystem members" | 1 |

- **Several alternates (D-523).** One ordered group row preserves the usual choice and every
  peer without pair duplication. Always use `form: "v2"` for Dual, even with two members.
  Change membership by §5.5's dated replacement with a fresh row id, never by overwriting
  `ends` in place. Two devices adding different alternates offline keep both successor rows.
  For display combine live Dual rows sharing an active member transitively into one group,
  visiting rows in §5.3 priority order and keeping each active id at its first occurrence.
  Use the leading row's priority and scopes for that group. This converges in either arrival
  order without dropping an addition. Archived and deleted ends neither compete nor join rows.
  A lone active end stays visible. Keep the stored ends for history and restoration.
- **Heirs of one end (D-532, D-538).** Expand each member end through Current
  lineage. In the combined Dual group (and, from step 2, in every `one_shown` row of any type,
  §13.2) skip any pair whose ids occurred together in one expanded **member** end (this includes
  two heirs of a split and the continuing members of a shared remap; unrelated members expanded
  from a **group** end still compete normally). Both co-heirs may show together. Each
  still competes with the other alternates. A pair skipped here makes no priority claim.
- **Who is shown** (Q68). In each scope visit the best candidate's pairs first (§1.6). One
  alternate wins unless D-532 or a higher rule intervenes. Pick the first
  primary, else first present in effective front order (any layer, Body for lists), else first
  active end. "Usually shown" reorders the ends as a technical edit (§5.5).
  Read every effective member entry through Current lineage, including repeats on other
  layers. A primary on any entry counts, in primary-entry order. Hide the stored front id
  only when every active current member it represents is hidden.
- **Device contract.** Call `identityShown(projectionJson, accountId, atMillis)` in wasm or
  UniFFI. Pass the account's projection subset, with `rows` for `member`, `member_group`,
  `relationship_type`, `relationship`, `pref`, `remap`, `remap_entry`, `remap_member`,
  plus `sets.group_membership` and `front_systems[accountId].resolved` (or legacy
  `fronts[accountId].current`). Omit unrelated tables, especially messages. The JSON result is
  `{groups: [{rows: string[], members: string[]}], hidden_lists: string[], hidden_fronts: Record<string, string[]>}`.
  Each group lists live Dual row ids in priority order, leading first, and distinct active
  current ids in end order. Groups of fewer than two active ids drop out. A leading off
  row still belongs to its group. Use all row ids when editing a combined group. Lists
  filter current ids. Fronts filter stored member ids by front id, with missing keys meaning
  no suppression. Search and records keep their own rules. Neither client rebuilds groups.
- **Writing it (D1b, D1c).** `dualTemplate(accountId)` in wasm or UniFFI gives `{id, patches}`: the
  type's id and the two `reltype.set` payloads (v1, then v2), sent with the first dual only, in the
  same batch. A membership change of a combined group ends every one of its rows and its fresh row
  supersedes the leading one; changing who is usually shown edits `ends` in place, unless the one
  chosen is only in a later row. Every stored end is carried through an edit as stored, also one that
  rests because it reads as someone already in the dual (shown by who was recorded); only taking
  someone out drops an end, and never below two.
- **The rows are the record (D1b round 2).** A device writes only to rows it names on screen.
  *End* and *Bring it back* act on one set: the live group core gives, or the rows that ended at one
  moment and are connected through a shared member (one entry under Ended, on each of their pages).
  *Remove* tombstones only the rows of the dual on screen; the duals it took the place of (our rows
  that ended when it started and share a member with it) are named in the question, ticked, and are
  brought back until the removed one's end; unticked they stay under Ended. Before any write the rows
  on screen (ids, ends, start, end, deleted) are compared with the latest projection, and a member of
  the draft must not be in a live dual the write does not name; otherwise nothing is written and the
  sheet says so. Bringing back is refused while a live dual holds one of its members.
- **Dates are per person.** A profile dates each alternate by since when *they* have been an
  alternate of that member: one interval over the combined duals that hold both, joined where
  they touch (so consolidating combined rows keeps the earlier start). Ended keeps every completed
  pair interval at its end time, even when the row ending it does not contain the member or combined
  rows end separately; displayed membership and dates are separate from the exact stored row set of
  that member that ended then, and entries with no such row have no actions. Someone taken out is
  under Ended with their own dates; while a continuing later dual of the same people goes on there
  is nothing to bring back.
- **What a number counts.** A number beside a list counts that list's rows, so a dual counts once
  (Members, Fronting, folders, groups, who is here, Away). Search, pickers, Select, Reorder, Quick
  switch and the switcher list and count everyone; so do the Members chips while searching or
  selecting.
- **Permanent template ids.** A live `reltype.delete` cannot delete this account's stable Dual
  or Contains type. Editing those templates remains possible.
- **Every alternate stays reachable** (open point 5): a list row shows the chosen alternate with a small
  "⇄ San Tiago" control that opens the other alternates; search, pickers' search and the switcher's search
  match all names. Switching a hidden alternate in is ordinary. History (the switch log, Insights,
  message and post authorship) shows exactly who was recorded: `one_shown` changes display, never
  records.
- **Other accounts in step 1** see every alternate as today, each under its own `visibility`; the
  `others` scope needs §10.2's release (step 2). The Dual row's own audience defaults to only us,
  as every relationship's.
- **Effects are recorded in step 1 and act in step 2.** The template is written with all its
  values. Until step 2, core's acting set (§13.1) lets only Contains rows act and other types only
  through `one_shown` in `fronts` and `lists`, so a Dual row changes no chat, speaker, ping, read
  mark or search result. The dual sheet lists the step 2 effects read-only under "Coming in a later
  update". When step 2 ships, existing rows start acting with the values they carry; the server
  derives `ident4` from them (§11.1), so a step 1 device becomes read-only until it updates, and the
  release notes name the change.
- **No separate built-in Duality template (D-540):** Step 2 ships four built-in starter templates (Dual, Equivalent, Overseer, Contains); a pair-only non-`present` duality type can be created in the custom type editor.
- **The members inside** are one set shared by all alternates (one group, D-521): a part is one member
  whether Foxglove or San Tiago fronts. Separate "Foxglove version" and "San Tiago version" members
  would be ordinary members with their own Dual rows; nothing ships for that (Q70).

### 5.5 Technical and semantic changes

- **Technical** (destructive, owner): edit the row in place. History keeps only the ops.
- **Semantic** (recorded in history): the device writes `until_at = now` on the old row and a new
  row with `since_at = now` and `supersedes` = the old id. Locked view rules and historical
  questions then read the relation in force at the item's time.
- **Announced**: a semantic change may also post to the Journal: the device writes an ordinary
  `post.create` (a note, sealed text it drafts, "Moss and Wren are now a duality"), with the
  audience the person picks, default only us (R08). No new server logic; the post is the record.

### 5.6 Containment replaces the pref

- A subsystem member M is the `from` of a Contains row whose `to` is its subsystem group (§3.6
  migrates the pref). Who is inside stays ordinary group membership (D-092). Several members may
  contain the same group (D-521), each through its own row.
- **Parts**: the group's present memberships whose member is active (not archived or deleted),
  excluding M (each row excludes its own `from` only); recursion runs through members who are themselves subsystems (Contains is
  transitive). Not through nested subgroups: that is today's `with_parts`, `chatMembers` and
  `Subsystems.including` exactly. A **subsystem group fronting as a unit** (D-011) keeps its own
  path (nested subsystem groups' members, `expandFront`'s group branch) for side alignment only.
- **Per-subsystem switches** are effect overrides on that subsystem's row, in its subsystem sheet
  (Advanced disclosure). Defaults are the template's, which equal today:

| Switch | Effect | Default | Today |
| --- | --- | --- | --- |
| Messages by anyone inside sit on our side | `side` back | on | D-102, D-103 |
| A chat with M is everyone's inside (they see and speak there) | `see` back, `act` back | on | D-110 |
| M's profile lists posts by direct members inside | `posts` forward | on, own devices only, one level down (D-441, D-452) | D-441, D-452 |
| Chats of everyone inside come with M ("parts come with it") | `see` forward | off | — |
| M may speak in chats of everyone inside | `act` forward | off | — |
| Everyone inside shows as fronting with M | `shown` back | off | D-102 superseded D-092's display list |
| Everyone inside counts for M's speakers, `@front`, reads, alerts | `present` back, chosen purposes | off | D-092: as switched |

- **Turning a switch** writes the whole stable row as one unit (`fixtures/subsystem_switches`): the pref's member and
  group as `ends`, every effect, and always `migration_source`, the pref's winning op. So it never chooses a link: a
  move or an unlink that another device wrote meanwhile stands, and the switches wait for their own group (§3.6).
  What is turned is `"inherit"` when the type already reads as asked, else `true` for on and `null` for off (off gives
  nothing and vetoes nothing). Everything else is written exactly as the row had it, `false` and `null` told apart,
  or `"inherit"` when the row's effects do not count.
- **When it cannot be turned.** Core's `subsystem_link` says what the switches would act on, and both apps ask it
  first: `{"group": id}`, the pref's, when the pref decides the link and it is in force, and they can be turned;
  `{"unlinked": true}`, a newer unlink or a group that is gone; `{"relationship": id}`, a relationship decides it: a
  newer write of the row's own (to the same group too), a row that is over or yet to begin, something else at the
  stable id, or a second Contains row of this member that isn't over. The last blocks also where exclusivity (§5.3)
  would pass it over: too careful is right here, and removing it helps. Blocked, nothing is written.
- **A tap that waits** for its device warning is for one account, member and group. It is forgotten when any of them
  changes or the switches are blocked, also when the link comes back. A switch turned on and off again before Save,
  judged by what it shows, writes nothing, also when other switches wait beside it.
- **Cycles**: closure is monotone, so a containment cycle always settles and is shown as "closed
  cycle" in Advanced. Basic flows keep refusing to put someone inside a member who is inside them
  (D-092, `Subsystems.wouldLoop` and the web equivalent).
- **SYNC §5.3 stays**: `parent_id` cycles still cut the latest-clock edge so the tree, units and
  handle paths have a tree. The plan's "replaced by the bounded iteration" is withdrawn (§0.4).
- **Handles** are unchanged: D-126 default paths come from groups.
- **Where the switches are not** (D-559): the stable row isn't listed under Relationships, and the picker there doesn't
  offer the account's Contains type. The type itself stays editable under Relationship types, and a changed default
  reaches every switch left at `"inherit"`.
- **Several containers (D-521).** Every rule that assumed one member per subsystem group, and what
  it does now:
  - **Selection** (§5.3 step 2): Contains claims its `from` only; every container's row acts.
  - **Pref migration** (§3.6): one stable row per member; all act.
  - **Chats (D-110)**: a chat listing any container includes everyone inside G, recursively; never
    upward, so a chat with someone inside includes no container, and a chat with Foxglove does not
    include San Tiago (that is the Dual's `see` and `act`, step 2).
  - **Side (D-102, D-103)** and **profile posts** (§5.9, D-441): per container; G's parts' posts are
    listed on every container's profile.
  - **A subsystem group fronting as a unit** (D-011): its expansion leaves out every live container
    (today the one holder), and the switcher offers G as a unit only while no live member contains
    it, as today.
  - **Labels**: "in Foxglove" and "Part of Foxglove" name every live container after the `lists`
    pass, so a dual's halves read as the shown half ("in Foxglove"); two unrelated containers read
    "in Foxglove and Ash".
  - **Loop check** (Basic, `wouldLoop`): putting X inside G is refused when X is, or reaches, any
    container of G.
  - **Linking**: the subsystem sheet's "Existing" lists every subsystem group; one already
    contained reads "Shared with Foxglove" and may be linked (Basic).
  - **Server**: `perms::with_parts` is keyed by member and already follows each container's pref;
    unchanged, with a test for two containers.
  - **Export**: §11.4.
  Code that answers "the member of this group" today and must answer "the members": web
  `subsystems.ts` (`expandFront`'s `holderOf`), `member-directory.ts` (`subsystemOwner`,
  `candidates`), `SubsystemSheet.svelte` (`existing`); Android `data/Subsystems.kt` (`memberOf`,
  `unlinkedGroups`, `groupMembers`), `data/MemberDirectory.kt` (`candidates`), `ui/MemberProfile.kt`
  ("Part of"), `ui/Members.kt` ("in X"), `ui/Switcher.kt` (units), `ui/SubsystemSheet.kt`
  ("Existing"); core `RelType::contains()` and `expand::exclusivity`. Slice C1 made them plural:
  web `subsystemOwners` and `nameList` ("Foxglove and San Tiago", the members' own order), Android
  `Subsystems.holders`, `subsystemGroups` and `nameList` (the same words); core `Exclusive` with
  `RelType::exclusive_valid` (a role only on a directional type) for the v2 type writer.

### 5.7 Chat exclusions

`chat_exclude:<channel>` (account pref, plain): our members a chat is closed to. Read through
lineage (Current) and closed under `inseparable`. **An exclusion beats any inclusion**: the chat is
hidden while any excluded member is **here**, whoever else is. Matched against who is here
(recorded presence in the `access` pool), not the expanded `see` set. "Read as" doesn't bypass it.

Inclusion uses `present[access]`; exclusions still use recorded `here` only, as the owner's Xa
example does. Inferred presence can open a chat but never invent an excluded member's actual
arrival. In D-098 `member_dm` pings, require both this same channel-visibility/exclusion guard
and the member rule evaluated against `present[chat_alerts]` at the message time; `see` alone
does not synthesize alert-purpose presence. This conservative split is §15.28. With no new
`present` effects, both pools equal their recorded seeds and existing behavior stays identical.

- **Hard in D-098 chats** (DM spaces, D-155): the server leaves excluded members out of the
  speakers (`may_speak`), sends no `member_dm` ping while one is here, and hides the chat from
  `CurrentView`.
- **Hard in a space chat with an explicit exclusion** (D-264): a chat in a space other than the
  system's own (a `dm` or shared space, `Chat.space` ≠ internal) for which our
  `chat_exclude:<channel>` names at least one member. The explicit exclusion rule is that
  pref entry itself; there is no separate space-level switch (the smallest reading: a space chat
  has no other "rules" record, and a chat with no exclusion has nothing to enforce). There the
  server does for our account what it does in D-098 chats: `may_speak` refuses an excluded member
  (closed under `inseparable`) as author of `message.send`/`forward`, edit segments and reactions
  in that chat (`forbidden`, D-098's text); it sends our account no notification for that chat
  while an excluded member is here; and `CurrentView` hides the chat (search, context, cards, blob
  reads) meanwhile. Everyone else of ours may still speak (an ordinary shared-space chat has no
  speaker list, D-155). Only our account is affected: other accounts' delivery, notifications and
  view of the chat never change, and a refusal goes only to our device.
- **Soft elsewhere** (internal channels in the system's own space): our lists and composer follow
  it; the server doesn't refuse, as for every internal chat (D-010, D-097).
- **Threads**: a thread is as private as its parent's channel (§1.2 `thread_parent_channel`), so
  its exclusions are its parent channel's `chat_exclude:<parent>` together with its own
  `chat_exclude:<thread>` if any, and they are hard or soft exactly as the parent channel's are.
- It is our side's business only: the pref lives in our scope, so the other account never learns
  who is excluded (as D-098 keeps `member_ids` changes to each account).

### 5.8 Where the server enforces relations

Relations are hard rules (interview): wherever the server already decides by member, it decides
through stages 1–4, natively, from `identity_cache`:

| Server path | Uses |
| --- | --- |
| `access::identity::speaker_denial` (D-098 speaking) | `ChatPolicy.speakers` (`act`, exclusions, lineage) |
| `access::write::judge` in a space chat with an explicit exclusion (D-264) | `ChatPolicy.speakers` (exclusions only: no speaker list) |
| `activity.rs` `member_dm` pings, title, `reply_as` | `ChatPolicy.kept`, `present[chat_alerts]` at the message's time |
| `access::read::CurrentView` (search, context, cards, blob reads) | `ChatAccess.visible` with resolved present[access] for inclusion, recorded here for exclusions (D-098 chats and D-264 space chats) |
| `activity.rs` notifications to our account for a D-264 space chat | none while an excluded member is here (recorded `here`, §5.7) |
| `notifier` and `space_fronts` | `one_shown_external(r, Surface::Reveal)` per viewer, blend policies, `stuck` |
| `profiles` (`Viewer`, `members`, `relationships`) | blend audiences, lead halves (`one_shown_external(r, Surface::Directory)`), relations only with every end visible |
| `CurrentView::audience` (`access::item`; message `members` audiences) | `access::audience`: lineage, then `see_messages` (D-265); recorded front/cocon match unchanged |
| `polls::recount` | merged groups |
| `owner::foreign_reference`, `owner::foreign_front` | ends, parts, remap members, exclusions, layer links are own |

The server never runs stage 5 and never reads a sealed field.

### 5.9 A subsystem's profile and the status line (I1)

- **Profile posts (D-441, D-452)**: M's Journal tabs (Posts and Replies, plus post count) on our
  own devices list M's own posts and posts by active members reached by a **direct (one-level)**
  `posts` edge (default for Contains: direct active members inside M's subsystem group; a nested
  subsystem member counts as a direct member, its own members do not, D-441), each marked with its
  author. Other accounts opening M's profile see only M's own readable posts (D-452), even if a
  Contains or custom relation row is shared.
- **The status line** is the existing member state note (D-122, D-138, D-159, D-527; ≤ 200 characters,
  clears on leave, has an audience) shown as one line beside the name on member rows, the front
  card, switcher rows and the profile header (agent's reading, kept). No new record. Friends see it
  only where states already reach them (the follower front view, D-159).
  Built (web and Android): one reader per platform turns the member states and the front history into
  the line (`member-status-line.ts` with `statusLineFor`; Android `rememberStatusLines` with
  `FrontingDisplay.statusLineFor`), so the label and the clear-on-leave rule stay in the formatter;
  *where it sits:* one quiet ellipsised line under the name, full text as the title / content
  description. *When it clears (D-527):* a state marked "Clear when X stops fronting" goes once X has
  left after it was set (core `member_state::last_leave` and `shown_own`), not before and not only
  until they leave: set while they are away, it stays through their next stretch. Every one of our
  screens (member list, profile, switcher, front card, place sheet) asks over **all of our fronts
  together**, whichever front it is showing, so a member has one answer everywhere and being in any
  front counts as still fronting; a friend's view asks only about the front that friend is shown
  (NOTIFICATIONS §5 rule 10). **Set status works for any member** who is not archived (owner's
  request, 2026-12-12), fronting or not: the one state editor opens from a member's profile (web
  *Set status* beside Message / Edit profile; Android's profile menu) and from a row of the member
  list (web ⋮ menu; Android long-press menu), as well as from the front rows as before. The
  switcher's tiles have no menu (a long press there already takes someone out of the pick), so no entry
  there. No friend-facing surface changed.

---

## 6. Blends (R04)

### 6.1 Three forms

All three are defined by one `composition` (§6.2):

| Form | Lives on | Switching it in | It speaks | Time |
| --- | --- | --- | --- | --- |
| **Its own member** (`form: member`) | a member (`member.set` v2) | X's own entry | as X, never beside its parts | X's own; attributed to parts by share in Insights (§6.5) |
| **A reusable state** (`form: state`) | a custom state (`state.set` v2) | each part's entry carries `blend_id: X`; each stays themselves (PluralSpec D5 spans) | the parts, as themselves | each part's own; "as X" is a facet of those intervals |
| **A preset** (`form: preset`) | a custom state | its parts as plain entries, one transaction | the parts | the parts' own |

Membership can change over time (owner): the parts of X now are the composition in force now.
Members and presets work with today's front ops and ship in I5; a blend state needs `blend_id` on
v2 entries, so its switching arrives with I6 (it can be defined from I5).

### 6.2 `composition`

```json
{"form": "member",
 "parts": [{"member_id": "…", "share_pm": 600}, {"member_id": "…"}],
 "audience": "widen",
 "alerts": "loosen",
 "on_overlap": "ask",
 "since_at": null}
```

- `share_pm`: per-mille integers (no floats, so every platform agrees). Missing shares split what
  is left evenly; the remainder of the integer division goes to the first missing part in order.
  None given → even split (owner's default).
- `audience` `widen` (default) or `narrow`; `alerts` `loosen` (default) or `tighten` (D-269,
  owner: a new blend's audience and permissions are the union of its parts'). The device always
  writes both fields; a composition missing one reads it as the default. The defaults are a
  deliberate exception to "everything new starts only us" (R08, §10.1 invariant 1), bounded as
  that invariant now says: a widened blend reaches only viewers who may already see one of its
  parts (or X itself), only through its identity release (§6.4), and the follower's ceiling
  still caps every announcement (D-115). I read "permissions" as the announce policy, so
  `loosen` is the default with `widen`; "narrow and tighten remain choices" in D-269 says the same.
- **The editor warns** while a composition is `widen` or `loosen`, before saving and on the
  blend's sheet: "Anyone who may see Moss or Wren will be able to see Ember-glow, and Ember-glow
  is announced as widely as the widest of them (within each follower's limits)", with the
  viewers or buckets it adds over X's own audience, and a one-tap "Narrow to who may see all of
  them" (`narrow` + `tighten`).
- `on_overlap`: `ask` (default), `take_out`, `keep` (§6.3).
- `since_at`: a **semantic** change sets it to now; a **technical** change keeps the previous one,
  rewriting that period. The composition at time t is, among X's composition ops with
  `since_at ≤ t` (null counts as −∞), the one with greatest since_at, then HLC, smaller op id
  breaking a tie: a fold over the
  op set, so it converges. Projection keeps every `since_at`'s winner (§3.3), never one latest
  value, so this fold and the stored state agree for any arrival order. Un-blending is a version
  with `parts: []`: from its `since_at` X is an ordinary member again.
- Degree of blending is a note or a member state; no app support (owner).

### 6.3 Switching a blend in beside a part

When X goes into a front where one of its parts is present (or a part goes in beside X), the switch
sheet asks "Take Moss and Wren out?" with **Take out**, **Keep both** and "Don't ask again for
Ember" (writes `on_overlap`). Nothing is refused (interview). Take out is one transaction (an add
of X and removes of the parts, v1 or v2 as the account uses), undone together. Kept together, the
front card says "with Moss" quietly and send-as offers X first. `take_out` and `keep` skip the
question. Old history with both present is a non-standard state with a note, never an error
(§7.7).

### 6.4 Audience and alerts, computed on our side

Computed from plain fields in core (`blend::visible`, `blend::policy`). Our account reads current
structure; other accounts read their released identity revision (§10.2), including directory,
profile, avatar, search/card and cached view answers, through the helpers §2 lists for `profiles`
and `posts`. Live computation plans the next reveal;
it never grants an early read. A new blend or a widening of its effective audience, even without
a pending switch, queues a silent fact release. At delivery recheck current restrictions: loss
of access withdraws/withholds immediately, but a new entitlement still waits for its reveal.

- **Operands.** The parts of the composition in force at the evaluated time, as recorded: a part
  remapped or ended keeps its own `visibility` and `notify_policy` as an operand (they never move
  through lineage, §4.4), so a remap can never widen a blend. A part that is itself a composite
  (form member) contributes its **effective** audience and policy, computed by these same rules,
  never its raw fields. The composition graph in force at one time is acyclic (§1.6, §6.6), so
  this recursion ends; evaluate it memoized per member, children first, which makes it one pass
  over finite sorted inputs and identical everywhere.
- **Who may see X's profile** (D-101's `Viewer::allows`, profile parts then narrowing as usual):
  - `narrow`: `allows(X.visibility) ∧ visible(p)` for every part p;
  - `widen`: `allows(X.visibility) ∨ visible(p)` for some part p;
  where `visible(p)` is `allows(p.visibility)` for a plain part and the composite's own result
  for a composite part.
  Once that gate opens, profile parts use **X's own** field audiences, narrowing its effective
  profile audience as D-101 does. No part's profile fields are copied, intersected or exposed.
- **X's announce policy** (NOTIFICATIONS §2 step 4), over the operands X's own `notify_policy` and
  each part's (a composite part's effective policy):
  - `announce`, ordered `nobody` < `buckets[…]` < `everyone`: `tighten` takes the meet (`everyone`
    ∧ a = a; `buckets(a) ∧ buckets(b)` = `buckets(a ∩ b)`, empty = `nobody`; `nobody` ∧ a =
    `nobody`); `loosen` takes the join (`buckets(a) ∨ buckets(b)` = `buckets(a ∪ b)`; `everyone` if
    any is);
  - `announce_leaving`: `tighten` all, `loosen` any;
  - `extra_delay_range`: `tighten` (largest `min_s`, largest `max_s`) over operands, a missing
    range counting as 0–0; `loosen` (smallest `min_s`, smallest `max_s`), none if any operand has
    none.
- The result is what `notifier::policies` returns for X. The **ceiling then applies unchanged**
  (follow override → buckets → account default, D-115): a member policy can only narrow inside the
  ceiling, so `loosen` can never show more, or sooner, than the follower's ceiling allows.
- A part's change re-plans pending reveals like any policy change (§10.2), so narrowing a part
  narrows X at once for everything not yet revealed.
- Forms `state` and `preset`: nothing to compute; each part keeps its own policy and nothing says
  "blend" to anyone else.

### 6.5 Time by share, never counted twice

- **Recorded** (default, as today): time belongs to whoever is in the entry; X counts as X.
- **Attributed** (Insights, Advanced): at each instant a member counts 1000‰ if they are present
  themselves in any layer of the front; otherwise the sum of their shares in the composites present
  (nested composites multiply, in per-mille integer arithmetic, floored), capped at 1000‰.
  `attributed_ms = Σ interval_ms × share_pm / 1000` over composite time not overlapping the member's
  own presence. A member present beside X is therefore counted once (owner: once per member).
  Start one traversal at each directly present composite, once across all its layers. When a
  path reaches a composite Y that is itself directly present, stop that path before contributing
  to Y or descending: Y's root traversal supplies its own shares. Other paths multiply shares
  using integers, flooring each multiplication. Attribution is defined for every member,
  composites included; direct presence always wins at 1000‰. Thus X=(Y 500, A 500),
  Y=(B 500, C 500), both X and Y present: X=1000, Y=1000, A=500, B=C=500, not 750.
  The active direct-root set and dated acyclic graph are the same on every replica; finite
  sorted traversal, the same depth bound and integer arithmetic make the result identical.
- **Parts through lineage.** Time reads each part at the instant (Current, §4.4). A part with
  k heirs gives each `share_pm / k`, the remainder to the first heir in order; an ended part
  contributes to nobody (that share stays unattributed); an heir that is already a part adds its
  shares, capped at 1000‰. So no split raises the total above what the composition gave.
- Exports and analysis views get both (§11.3).

### 6.6 Blends of blends

Parts may be composites (form member). Cycles in the composition graph are refused on the device;
two offline writes that make one are held `unsettled` by `seq` (§1.6), and attribution stops at a
nesting depth of the account's limit.

### 6.7 What other accounts can and can't learn

A friend who may see X but not its parts sees X like any member (interview): no sign it is a blend,
no part count, no "with someone". `composition` never appears in a view, card, profile, directory,
notification, history, stat, export of another account, feed or SSE event (privacy case a57). With
`widen` (the default since D-269; the editor warned, §6.2), a viewer who may see a part but not
X's own audience sees X after the permitted release. Before release, no directory count, card grant or response validator changes.

### 6.8 Acting

X can't act beside its parts (owner). The composer never makes X a co-author with one of its parts:
an annotation naming both keeps X and drops the parts, with a quiet "Ember speaks alone" note. The
server doesn't refuse such a message (own-account authorship is the account's own, like D-010's
soft privacy); open point 8. A blend state's parts speak as themselves.

---

## 7. Layers, locks, following and the widget (R01)

### 7.1 Several layers in one front

A `front.change` **v3** entry (I6; v2 is frozen to I2 `history_only` single-layer `replaces`,
§3.1) is one per subject, with its layers in order:

```json
{"subject_type": "member", "subject_id": "…", "layer_id": "front", "layer_ids": ["front", "aware"],
 "is_primary": true, "blend_id": null, "annotation": null}
```

`layer_id` is always `layer_ids[0]`, for adapters on upgraded readers; an old core skips the whole
v3 event and cannot see this switch. `layer_ids` is omitted when it has one element. `front_system::Presence` gains `layer_ids`
(serde default, skipped when single), `blend_id` and `annotation` (opaque to the resolver).

| v3 action | Effect on the front's own set |
| --- | --- |
| `switch {entries}` | own set := entries, except locked layers (§7.3) |
| `add {entry, position?}` | subject present: its `layer_ids` gains the entry's layers (appended in order); `is_primary`, `blend_id`, `annotation` change only if given, and a new primary doesn't clear the others. Absent: inserted at `position` (default the end) |
| `remove {subject, layer_ids?}` | takes those layers away (all if absent); an entry with none left leaves; locked layers stay |
| `update {subject, layer_ids?, is_primary?, position?, blend_id?, annotation?}` | sets what is given; a locked layer dropped from `layer_ids` stays |
| `resume {layer_id?}` | front-level Resume (D-080), or one layer's (§7.5) |

Changing one layer leaves the others alone (owner). **Replace** is `switch`: it resets the whole
front except locked layers. **Add** and **Remove** act on any part of the status. A v1 op on such a
front keeps v1 semantics (Add moves the subject to one layer and clears other primaries).

`front_system::normalize` keeps one entry per subject; for v2 it also keeps every primary.
`Front` gains `multi: bool` (serde default false, skipped when false), set by the fold once a v2
presence op applies; `System::resolve` then uses the v2 normalize for that front and today's for
every other, so existing fronts and fixtures resolve byte for byte as now.

Purpose pools: retain only the entry's layer memberships selected for that purpose, preserving
order; omit an empty result and set `layer_id` to its first retained layer. Authorship and
notifications use the existing separate `authorship_layers`/`notification_layers` fields; other
purposes use `purpose_layers`, with their explicit legacy defaults (§1.4). For follower views, intersect the
notification pool with the viewer's granted layers **before** assembling anything. Never fall back
to an unselected layer. From that one filtered pool come two shapes:

- **The layered view** (D-267, owner): what the follower *sees*, the layered structure the person
  sees in their own Fronting view, limited to what this follower is granted. A member in several
  granted layers appears in each, as on the person's own front card:

  ```rust
  /// notify.rs. One front as a follower sees it; stored beside today's entries (§10.2).
  pub struct LayeredView { pub layers: Vec<SeenLayer> }   // granted layers with ≥ 1 entry, in the account's
                                                          // layer order (`front_layer` order, as Android's `FrontScene.layers`)
  pub struct SeenLayer { pub layer_id: String,            // a layer id, as `Seen.level`; named as follower views name levels today
                         pub entries: Vec<SeenEntry> }     // this layer's members in front entry order
  pub enum SeenEntry {
      Subject { subject_type: SubjectType, subject_id: String,
                is_primary: bool,                         // the front's primary flag (per front, R01), on every occurrence
                stuck: bool },                            // this (subject, layer) is stuck, §7.4
      Someone,                                            // ceiling `hidden_subjects: someone`, at most once per layer
  }
  pub fn view_layered(pool: &[front_system::Presence], layer_order: &[String], a: &Audience) -> LayeredView;
  ```

  `pool` is the notification pool already trimmed to granted layers and by
  `one_shown_external(r, Surface::Reveal)` (§2), the same input `view_layers` gets, so
  `view_layered` applies no suppression itself. It sets every `stuck: false`; `notifier` then
  sets `stuck` per (subject, layer) as it does for the flat entries (§7.4). A layer id absent
  from `layer_order` (not in `front_layer`) goes after the listed layers, ordered by id.

  Ungranted layers, unannounced members (`Someone` or nothing, by the ceiling), the person's own
  display options (`fronting.display` styles, layers hidden on their own card), locks, blend
  parts, annotations and anything `shown` or `present` adds are never in it (§10.1 invariants 3,
  11, 13, 14). It is per follower: two followers with different grants see different layers.
- **The flat list**, today's `Vec<Seen>` (`notify::view_layers`): each subject once, at its first
  remaining layer in entry order. Switch notifications, `Diff`, `follower_front_log` (history and
  stats) and every old client keep reading it, so D-267 changes what a follower sees in the view,
  not when or what they are pinged. A change visible only in the layered view (a member gaining
  or losing a second granted layer, or a reorder) is delivered like a state-only reveal (§10.2). Metadata from following
is likewise assembled only from retained contributions (§7.5), so an ungranted contribution
cannot donate its primary flag or ordering. A stored primary is per front (R01), not a claim that
any particular hidden layer is primary. Own per-front primaries otherwise retain their meaning.
This is filtering of canonical finite lists; the same inputs give the same layers and flags.

### 7.2 Primaries

Primary is per front; none, one or several (owner). The star in the switch sheet makes one primary
(it writes updates for the others in the same transaction); Advanced adds "Also primary". The
default speaker is the first primary in front order, which `speaker::default_speaker` already
picks, else the first member of the authorship pool.

### 7.3 Locks and frontstuck

- **Register**: per (front, subject, layer), the latest `front.lock` by canonical (HLC, id).
  Tapping a member's lock in the switch sheet cycles none → lock → stuck → none.
- **What a lock guards**: that (subject, layer) stays in the front's own set, against **live**
  presence changes (switch, add, remove, update without `history_only`). History corrections
  (amend, retract, unretract, `history_only`), Resume and following are never guarded. Primary and
  position stay editable.
- **The fold** (every replica, deterministic): first apply §8.2's unseen-lock test, even when L
  predates the lock in human time or HLC. For changes not held there, resolve the register from
  lock controls preceding L in canonical `(HLC, id)` write order, never by human-time sorting.
  A live change L is applied; then every (subject,
  layer) that was present before L and that L took away is put back if that register
  is `lock` and L carries neither `break_locks` nor `break_stuck`, or `stuck` and L doesn't
  carry `break_stuck`. A subject that had left returns at its previous position with only its
  guarded layers. Each restoration is a held item, reason `locked` (§8): applying it means "fold L
  without the guard for **that item only**, not every lock on the op". The register is read in
  write order while presence folds in human time, as following controls are (FRONTS). A lower-HLC
  removal received after an unseen lock cannot make the lock dormant: its original ingest
  prefix holds the removal. Both tests use only canonical ops/prefixes, not a local clock.
- **Remove** asks first ("Kai is locked in Fronting. Remove anyway?", or "frontstuck") and then
  sends the matching flag. **Undo** always goes through: it retracts the last transaction's ops
  (FRONTS: several as one undo), which locks don't guard; undoing a lock writes its previous
  strength.
- **Break** in the Switch menu: "Break front locks" (`break_locks`) and "Break frontstuck"
  (`break_stuck`, which also breaks locks), shown only while that front has a lock or a stuck mark.
  A device that breaks a lock also writes `strength: none` for it in the same batch; a lock whose
  layer is empty guards nothing until the subject is back.
- **Following layers**: a following layer's effective entries are its source's plus its own locked
  and stuck entries (Φ₂, §1.6), which is what can make a follow cycle unstable.
- **Where it shows**: `lock` syncs to our devices only and is never part of the status (interview:
  agent's reading, kept). `stuck` is part of the status (§7.4).

### 7.4 Frontstuck is visible, at reveals only

A shown member's entry in `follower_front_view` carries `stuck: true` (in the layered view, per
layer occurrence, D-267) when the layer they are shown in is stuck and the follower may see that member and layer (owner: visible to whoever the layer
and member are visible to); the same in `space_front_view`. Timing follows member states
(NOTIFICATIONS §5 rule 10, D-159): a stuck change queues a silent reveal due no sooner than settle +
the ceiling's (or the space's) delay after the server accepted it; a member switched in already
stuck rides on that switch's reveal under the same rule. `lock` never leaves the account.

### 7.5 Layers following layers

- `front.define {follow_layers: {L: {front: G, layer: M}}}` on front F: F's effective entries in L
  are G's effective entries in M, relabelled to L (an entry in several of G's layers brings only its
  M membership), plus F's locked entries in L.
- **Front-level following wins**: while F follows a whole front (D-080) and isn't overridden, its
  `follow_layers` are dormant. A manual edit that overrides the whole-front follow also marks every
  configured layer link of F overridden, with the same snapshot as baseline, so no dormant link
  wakes over the edit. A per-layer Resume then reactivates one link; a front-level Resume resumes
  the whole-front follow, under which the layer links are dormant again.
- **Overrides are per layer**: a live manual change that touches layer L of F overrides L only;
  `resume {layer_id: L}` resumes it; a front-level Resume resumes all. History corrections neither
  pause nor resume (D-083).
- **Renames keep the link** (ids). Deleting a front or layer at either end asks first ("Inner's
  Fronting follows this layer and will stop following"); a deleted or missing source makes L keep
  its own entries with issue `source_unavailable`, as D-080 does for fronts.
- **Cycles** run Φ₂ (§1.6): settled → "closed cycle" (Advanced); not settled → refused on the
  device with the rounds shown; two offline links → the later by `seq` held `unsettled`; anything
  still unsettled → the deterministic cut.
- Purposes: F's pools use F's own selections over the followed entries (FRONTS).

**One dependency graph.** Accounts with no I6 record retain `front_system::System::resolve`
unchanged, including D-080's whole-front cycle cut. For I6, include a whole-front node F[*] and
nodes F[L] for the finite union of configured, stored and referenced layer ids. An active
whole-front follow makes F[*] copy G[*], and F[L] extract L from F[*]; F's layer links are
dormant. Otherwise F[L] is own L or its active layer source (plus own locked/stuck entries), and
F[*] assembles its F[L] nodes. Only source reads cross a round boundary: whole-follow F[*] reads
G[*] from round k; layer-follow F[L] reads its source from round k. Extraction from that newly
copied F[*], or assembly from that front's newly computed layers, is combinational within the
step, not another delayed edge. Initialize F[*]/F[L] consistently from own entries. An independent
front is already stable in round 0; assembly alone cannot exhaust the limit with no link to cut.
Source reads are simultaneous, including availability, so mixed
whole-front/layer cycles cannot hide behind a separate legacy resolution. The configured
whole-front source still takes precedence, including when unavailable; it never silently falls
through to a dormant layer link. The limit and fallback of §1.6 cover this graph. No recursive
stack or mutable map iteration determines a winner.

**Assembly.** F[*] starts from F's own entries in their own order (subject order and each
entry's `layer_ids` order, as v2 `normalize` keeps them; a front owns its order,
`front_system::normalize`), keeping only memberships in layers that do not follow, plus guarded
ones. Then visit following layers by `(level, layer id)`, a layer missing from `system.layers`
taking the greatest level, and their source entries in source order: a subject already present
gains the layer at the end of its `layer_ids`; a new subject is appended. So a front with no
active layer link assembles to exactly its own entries, which is why it is stable in round 0.
`is_primary` is any retained contribution's flag; `blend_id` and `annotation` come from the
first contribution (including its private seal coordinates), with a non-standard note for
conflicting values. Keep the per-layer contributions privately until purpose/view filtering,
then assemble from only those retained. Whole-front following copies G[*]'s order/metadata as a
whole, preserving D-080 behavior. Unknown/deleted sources and cut nodes display own fallback
with an issue; that membership and all dependents supply **no** purpose candidates. The mark is
per membership, not per front: `front_system::Presence` gains `fallback_layers` (serde default,
skipped when empty), the memberships held only as recovery fallback, and `ResolvedFront` gains
`layer_issues` (layer → issue) beside today's front-wide `state` and `issue`. Assembly, extraction
and whole-front copies carry both unchanged, so J following all of F keeps F's usable layers
usable and F's fallback layer unusable; purpose and view filtering drop every fallback membership. Independent
or manually overridden layers remain usable, as today's overridden fronts do. Following cannot
convert a recovery fallback into authorship, alerts, access or a follower-visible presence.

**Manual override.** During canonical write-order control replay, derive each live edit's touched
layers from the effective snapshot of the strictly earlier write prefix, at the edit's record
time. It is computed from known prior ops only, not a speculative final configuration: Replace
touches all destination layers; Add its supplied layers; Remove without layers every membership
of that subject in this snapshot; Remove with layers those named; Update touches old and new
memberships, or the subject's current memberships if no layers are supplied. A metadata-only
edit thus has a defined layer set. Before the edit, copy the effective contents of every touched
following layer into its independent baseline (all members, not just the named subject); mark
only those links overridden, then apply the delta. These baselines are derived checkpoints
keyed by op id, never new authored ops. Presence replays them at the edit's human time; control
override/Resume precedence remains write-ordered. Whole-front override uses the same snapshot
copy for the entire front and marks every configured layer link of F overridden with that
snapshot as baseline; later edits follow normal per-layer controls. Corrections and held/replaced
ops invalidate affected checkpoints, not the original log. A source unavailable in that prefix
seeds only its confirmed entries (empty for a pure fallback), and shows the issue. This avoids
dropping other followed members on a one-member Remove; replay over the same total write order
always yields the same baselines and touched layers. The UI explains these choices (§15.29).

### 7.6 Time in a front counts once per member

Intervals stay per (subject, layer): `transition_intervals` keys open intervals by (subject, layer)
instead of subject, which gives identical results for one-layer entries (a layer change closes one
interval and opens another, as now). `front_history::any_layer_intervals(intervals) -> Vec<Interval>`
merges each subject's layer intervals within one front, overlaps counted once (owner). Insights'
"time in a front" and day totals use it; per-layer charts are unchanged. Exports gain
`named_front_presence_intervals` (§11.3).

### 7.7 Never "invalid", only non-standard

`identity::nonstandard(front) -> Vec<Nonstandard>` lists: a member in several layers, several
primaries, no primary while someone is in the innermost layer, a blend beside one of its parts, a
closed cycle, an entry kept by a lock. Each shows as a gentle note ("Kai is in two layers") with
"Add a note", which writes the entry's `annotation` (sealed). No screen says a front state is
"invalid", "not allowed" or an "error" (owner). The fronting strings sit in one resource group per
client, and a test fails on those words there (Android `FrontingWordingTest`, web
`fronting-wording.test.ts`). Errors remain for things that aren't front states: a refused sync, a
lost connection.

### 7.8 The widget

Within what RemoteViews allow (D-058: plain `AppWidgetProvider` + `RemoteViewsService`; D-014: no
long-press on items).

- **The front widget** (`widget/FrontWidget.kt`, Figma F3.8) gains a per-widget option, "Tap members
  to change their layer" (Advanced › Widget), off by default, so today's widget is unchanged.
- **With it on**: the header shows the front's name with ‹ and › (cycle through fronts in
  `fronting.display` order); the body is a collection of the front's members (and those recently
  away), each row showing their innermost layer. A tap on a row (a fill-in intent) moves that
  entry's first layer to the next layer in the front's order, past the last to Away, then back to
  the first; a member's other layers stay. A locked or stuck row shows its mark, and a tap only says
  "Locked: open Chorus to change it"; the widget never sends break flags.
- **The idle commit** (D-266, owner): taps are gathered, and the front change is written once the
  person has been idle for the **idle time**, so a run of taps is one switch. The idle time is a
  per-widget option beside the cycling switch, "Save after a pause of" 3, 5 or 8 seconds,
  **default 5**; it lives in the widget's own SharedPreferences (device-local, like the widget's
  other options; never synced). The choices stop at 8 s so the wait always fits inside the ten
  seconds a receiver may take. Taps change a draft in SharedPreferences (per widget: front, the
  op id it started from, each subject's target) and redraw at once with "Saving in N s"; SPEC
  §9's 150 ms budget applies to that redraw. Each tap restarts the idle time. When it passes
  with no tap, the draft becomes one transaction of v3 `front.change` ops sharing the last tap's
  time as `effective_at`, undoable together through the existing Undo row (10 s shown, 30 s
  accepted, `WidgetState`), so followers' collapse rules see one change. The tap's broadcast
  keeps `goAsync()` open and waits the idle time; a tap counter in SharedPreferences lets only
  the last waiter commit. If the process dies, a WorkManager one-time job at the idle time
  commits instead, with the same `effective_at` when it runs late. Opening the app or pressing
  Switch commits the draft first.
- **Switch** opens the switch sheet, as now.
- **The quick-switch widget** (D-013, D-014) is unchanged: a tap switches at once in Replace, Add
  or Remove with Undo; on an account using v3 fronts it writes v3 ops with the same meaning.

### 7.9 The R01 example, resolved step by step

The owner's example, with the settings their words describe. Ids are names for readability.

**Inputs.**

- Members A, B, C; Af, Ag, Ah, Aj inside A (group GA); Bt, Bu, Bv inside B (group GB).
- Contains rows `CA` (A → GA) with "Chats of everyone inside come with A" on (override
  `see: both`), and `CB` (B → GB) with defaults.
- Layers `front` (Fronting), `cocon`, `present`, and the custom `sleeping` ("Sleeping").
- Body: A in `front`, primary; B in `front`, primary; Ag in `sleeping`. Body's `access` pool is the
  default (`front`, `cocon`).
- `R1`: a custom type "Shares view" (directional, `see: forward`, priority 5), from A to C,
  condition `present(A, front: Body, layers: [front])`: Member A's front settings include
  everything visible to C.
- `R2`: a custom type "Keeps to self" (directional, `see: {back: false}`, priority 50), from Ag to
  [A, GA], condition `not present(Ag, front: Body, layers: [front, cocon, present])`: if Ag isn't
  fronting, co-conscious or present, chats only theirs don't show for A or anyone inside A.
- Internal chats: `Xa` lists B, `chat_exclude:Xa` = [A]; `Yc` lists C; `Pf`, `Pg`, `Ph`, `Pj` list
  Af, Ag, Ah, Aj; `Qt` lists Bt; `Kab` lists A and B. A D-098 chat `Df` with a friend's account,
  kept to Af.

**Stage 1.** No remaps: every id reads as itself.

**Stage 2.** Body's effective entries: A (`front`, primary), B (`front`, primary), Ag (`sleeping`).
Here = {A, B}. Non-standard notes: "A and B are both primary". Default speaker: A (first primary).

**Stage 3.** Conditions: R1 true (A is in Fronting); R2 true (Ag is in Sleeping only). Edges:

| Effect | Edges | From |
| --- | --- | --- |
| `see` | A→Af, A→Ah, A→Aj | CA forward (A→Ag is removed: R2, priority 50 > 0) |
| `see` | Af→A, Ag→A, Ah→A, Aj→A; Bt→B, Bu→B, Bv→B | CA, CB back |
| `see` | A→C | R1 |
| `act` | Af→A, Ag→A, Ah→A, Aj→A; Bt→B, Bu→B, Bv→B | CA, CB back |
| `side` | parts → their subsystem | CA, CB back |

**Stage 4.**

| Chat | Kept set (reaches a listed member through `see`) | Here ∩ kept | Excluded here | Shown | Reasons |
| --- | --- | --- | --- | --- | --- |
| `Xa` | B, Bt, Bu, Bv | B | A | **no** | `Excluded{Xa, A}`, `Here{A, Body, [front]}` |
| `Yc` | C, A, Af, Ag, Ah, Aj | A | — | yes | `Edge{R1, see, A→C}`, `Condition{R1, true}`, `Here{A}` |
| `Pf`, `Ph`, `Pj` | the part, A, and A's other parts (through A: Contains chains) | A | — | yes | `Edge{CA, see, A→Af}` (likewise Ah, Aj), `Here{A}` |
| `Pg` | Ag | — | — | **no** | `Priority{R2 over CA, see}`, `Condition{R2, true}` ("Ag is in Sleeping, not Fronting, Co-conscious or Present") |
| `Qt` | Bt | — | — | **no** | `Default{"not_here"}` ("Bt isn't here, and nobody here sees Bt's chats") |
| `Kab` | A, B, and everyone inside either | A, B | — | yes | `Listed{Kab, A}`, `Here{A}` |
| `Df` (D-098) | Af, A, A's other parts | A | — | yes | `Edge{CA, see, A→Af}`; speakers: Af only (`act` forward is off), so A reads but may not speak, and the composer says so |

Side: a message by Af, Ag, Ah or Aj sits on our side when A is a speaker; by Bt, Bu or Bv when B is.

**Own screens.** Front card: Fronting A ★ B ★ (the two-primaries note), Sleeping Ag, with Ag's
status line if set; A and B tagged as subsystems; nobody listed "with" A or B (`shown` off).

**A follower** with the default ceiling (`levels` front and co-conscious, no `layers` grant) and A
and B announced to everyone sees, at the reveal: "A & B are fronting", both primary. Ag is not
shown (custom layer, D-084). Nothing names a part, a relation, an exclusion or a lock. If Ag's
`sleeping` entry were stuck and the follower had a `layers` grant for `sleeping`, the entry would
carry `stuck: true`, timed as §7.4. Their layered view (D-267) is
`[{front: [A ★, B ★]}]`; with a `layers` grant for `sleeping` and Sleeping in the notification
pool it gains `{sleeping: [Ag]}` after Fronting, in the account's layer order, as the person's own
card shows it, while the flat list and the ping still name A and B only once each. Member counts
read 2 fronting (A, B): Sleeping is not among the default fronting layers (D-260).

Re-derived under the revised rules: CA reserves (member A, group GA), CB reserves (member B,
group GB), so no part loses membership through exclusivity. There are no present effects:
`present[access] = here = {A,B}`, and no one_shown on-pairs; all table visibility results remain
as shown. R2 removes every back-direction candidate into Ag before closure, so no path from A
or another part reaches Pg. The notification pool contains A/B but not Sleeping Ag under the
default selection/grants; granting Sleeping alone still cannot reveal Ag if notification_layers
excludes it. A lock-only edit changes none of this, and stuck changes only a later allowed reveal.

---

## 8. Held changes

### 8.1 What is held

| Reason | What | Item id | Decided |
| --- | --- | --- | --- |
| `late` | a late offline presence change that clashes (§8.2); a remap that arrives after switches recorded meanwhile name its members (§4.10); the later of two concurrent remaps (§4.3) | `held:<op id>` | at ingest, final |
| `locked` | the part of a live change that a lock or stuck mark kept out (§7.3) | `held:<op id>#<subject_type>:<subject_id>:<layer_id>` | in the fold |
| `unsettled` | a judged op (§1.6's list: layer or I6 whole-front link, Resume, lock, limit, composition, remap or its reversal) that causes stage 2 nodes to become unsettled or closes a composition cycle (§1.6); an already unsettled, unrelated component never holds it; `one_shown` cannot cause this | `held:<op id>#unsettled` | original ingest ledger judgment, final; explicit resolution may release it |
| `lineage` | a front op naming a member with no single heir at its time (§4.10) | `held:<op id>#lineage` | at ingest, or when a held remap is applied |

Nothing else is held: messages, posts, reactions and votes live in spaces or reach other accounts,
so they read through lineage instead (§4.10).

One op may carry several items: a late switch that also names a member with two heirs is both
`held:<op id>` (`late`) and `held:<op id>#lineage`; a late remap that would also unsettle is
`held:<op id>` and `held:<op id>#unsettled`. Each item is judged, stored and resolved on
its own, so neither verdict hides the other. The op's outcome combines its whole-op items
(`late`, `unsettled`, `lineage`) in this precedence: an accepted `erase` (D-262, §8.7) purges the op,
so nothing below applies to it; any `discard` → the op and its replacements
stay out (it is in Trash); else any item waiting or on `hold` → out, waiting; else any `replaced`
→ the replacement ops in `by` fold instead (several `replaced` items with different `by`: the
one with the greatest (resolution HLC, item id)); else, all `apply` → the op folds as itself.
Since `lineage` offers no `apply`, an op with a lineage item never folds under its old id. A
replacement (an op carrying `replaces`, §8.5) is out of every fold, like a held op, unless this
combination selects it. An item that appears on an op already in Trash (a lineage item once a
held remap is applied) starts in Trash with it, never in "Waiting for you". `locked` items are
per key and only bypass a guard. Each item's state is an LWW register over its own resolutions,
and the combination is a fixed function of those registers and the op set, so the result does
not depend on the order they arrive in.

### 8.2 The clash test (replaces D-037's window)

```
An acked presence op L of an account (front.change switch/add/remove/update of any version, or a
legacy front.switch/add/remove/update; not history_only) is held `late` iff
    L.seq > T                                   T = the account's turn-on seq (below)
and some presence op M satisfies all of:
    M is on the same front                      (legacy ops are on Body)
    M participates in the working fold in L's frozen ingest prefix
    M.device ≠ L.device
    L.seen_seq < M.seq < L.seq                  recorded meanwhile, unseen by L's device
    either:
      M precedes L in (time, HLC, id), and
        (M is a switch, or L is a switch, or their edits overlap)
    or:
      L precedes M, and inserting L changes the confirmed state immediately after M
        or at the prefix frontier, compared with folding the same prefix without L
    or:
      M is an active lock/stuck control in the prefix, and L would remove its guarded
        (subject, layer) without the corresponding break flag, regardless of their times
where time(x) is x's effective time (effective_at, else occurred_at) as amended by corrections
    in L's frozen prefix (seq < L.seq), the same times the comparison folds use; and two edits
    overlap when they touch the same subject and either share a layer, or either is subject-wide
    (a v1 Add or Remove, a v3 Remove without layer_ids, or any Update, which replaces the
    subject's whole layer list and needs it present), or either sets an entry-level
    field (is_primary, position, blend_id, annotation).
```

- **Identical on every replica.** Ops are judged in `seq` order and M's participation concerns only
  smaller `seq`s, including only resolutions/reversals/corrections accepted before L, so the answer
  reads nothing newer than L (§1.6's ledger). Never consult M's held status in today's projection.
  Compare canonical subject/layer/primary/order values, not names or cache state. The earlier-L
  comparison folds twice with the same frozen configuration, controls, held mask and human-time
  order; it does not recursively rejudge any op. A later resolution can release L explicitly but
  cannot change this original verdict. Complete-prefix replay, not replica delivery order, is
  authoritative. The branch test and both comparison folds read the same times: corrections
  accepted before L apply to all three, later ones to none, so a later amend cannot change the
  verdict and an earlier one cannot make the branch disagree with the folds. Example: the PC adds
  Moss at 09:30 (seq 11) and amends it to 10:30 (seq 12); the phone, which saw seq 10, adds Kai at
  10:00 (seq 13). Moss is at 10:30 for the test, so L precedes M, and inserting Kai changes the
  state after Moss's add: held.
- **Unseen lock M** extends the presence-M definition above: use the winning lock/stuck control
  for that key in L's prefix, `L.seen_seq < M.seq < L.seq`, from another device. Even a removal
  before M's HLC is held; an unseen intervening unlock makes that key unguarded. A break flag is
  intentional permission, not an accidental bypass.
- **Server-made/token ops** (`ingest.rs::op_as`/`make_op`): use the account scope's current max
  seq as `seen_seq` in the same serialized writer transaction that creates and accepts the op.
  The current `seen_seq: 0` is not valid for these online writes. A caller explicitly backdating
  still gets history semantics, not fabricated offline concurrency. Restore keeps original
  stamps/cursors and supplies no clock; no restamping of imported history to bypass holds.
- **A late switch that clashes with nothing merges by real time as now** (interview).
- **Examples** (`fixtures/identity/held/`): the phone, offline, switches to Kai at 10:00 while the
  PC switches to June at 10:30; the phone syncs at 11:00: Kai's switch comes before June's, so it
  merges (Kai 10:00–10:30, June from 10:30). The phone's switch at 10:40 instead: held. The phone
  adds Rin at 10:40 after the PC added Moss at 10:30: no common subject, neither a switch, so both
  apply. The phone removes June at 10:40 after the PC moved June to Co-conscious at 10:30: held.
  Earlier Replace [Kai] 10:00 before PC Add June 10:30 is held when it changes the post-Add state;
  earlier Replace before PC Replace [June] merges when the latter resets the difference. An
  earlier Remove Ash likewise holds if Ash's loss survives a later Add. A removal with
  `seen_seq=40`, HLC 09:50, received at seq 51 after a seq-50 lock at 10:00 is held, not applied.
- **Turn-on (two immutable watermarks).**
  - **I2 remap & lineage holds (`T_held`, step 2 / `ident3`):** `T_held` is the `seq` of the
    account's first accepted account-scoped `pref.set identity.holds_on = true` (`device: ""`);
    a later `false` is ignored, so the watermark is permanent. Every op with `seq ≤ T_held` is
    never retroactively held, preserving step 1's accepted remaps and switches (§4.11) — even if a
    late split is applied after `T_held`, a pre-cutover switch keeps its recorded pre-cutover
    reading rather than becoming retroactively held — while still participating as frozen prefix
    evidence when judging ops after `T_held`. Backup/restore preserves original `seq`/verdict
    evidence; any record whose pre-restore ordering or verdict cannot be proven stays out of D-262
    erase and unconfirmed publication until reconciled. An `ident3` client writes
    `identity.holds_on = true` and waits for the server-acknowledged activation barrier before
    draining queued post-upgrade switches or its first step-2 remap (including on prior-split
    accounts), so a queued old-id switch cannot outrun `holds_on`. It does so once, and only if the
    server's evidence shows none (D-551, `replica/turn_on.rs`; the wait is one more dependency of
    the send order, SYNC §6.5). When placing a `lineage`-held
    switch on a legacy Body account (no `front.define` yet), "Place this change" writes the Body
    `front.define` first in the same batch before the `history_only` `front.change` v2 `replaces`
    op.
  - **I6 late offline switch clash holds (`T`, I6 / `ident6`):** `T` is the `seq` of the account's
    first op at level `ident6` (§11.1): any `front.change` v3, `front.lock`, `front.define` v2, or
    the Advanced switch "Hold late offline switches for me" (`pref.set identity.hold_late`). Before
    `T` (including all of step 2, even when `T_held` is set), late offline switches are never held
    by the clash test and D-037's review cards are computed as now (`front_history::own_reviews`,
    `front::reviews`). Holding switches needs Body on named fronts: the first `ident6` feature
    configures Body with a `front.define`, asking first, as FRONTS says the first added front does.
  - **Which program may use the data (D-556).** The first release that runs held review writes
    `server_meta.held_activated_seq` at its first start, before there can be any evidence (below). It is the
    server's, not an account's: neither a watermark nor a switch, and never taken away. A program with held review
    off refuses data that has it, whatever it says, before it writes, copies, checks or restores anything;
    `held::may_use` alone answers (D-443). While held review is off, a server stores nothing that only held review
    understands: a turn-on or its tombstone, a `remap.create` v2, a `front.review_resolve` v2, a `front.change` v2.
    It answers `upgrade_required`, to a restore copy too, and refuses an import that has one
    (`held::waits_for_held_review`). The device keeps the op and sends it again at a later Welcome. So the first
    start with held review finds none of them.
  - **The first start with held review (D-558, `held::begin`).** Before the server serves anything, one immediate
    transaction writes what every account needs under this release's capabilities (§11.1) and the key, whose value is
    the log's last op number. A stop before the commit leaves neither, and the next start does it; after it no start
    writes the key again, moves it or takes it away. It comes after the migrations and after a purge that was cut
    short, and before the ledger is read. A rebuild that the same start swaps in, before it or after it, keeps both.
    **Nothing is worked out for the past:** no checkpoint is seeded. If data without the key has anything that only
    held review understands (one of the ops above, or a row of the ledger's own tables), no release made it, and it is
    refused before any write (`CannotUse::NeverBegan`). A checkpoint that is missing once the key is there is damage,
    as on any other day (D-544).
  - **Only a server begins it.** A command (`rebuild`, `migrate`, `check`, `backup`, `purge`, an import) on data
    without the key says to start the server once, and changes nothing. A backup without the key is checked as
    the release that wrote it would check it, with held review off for that check alone, stays as it is, and the
    restored copy gets the key at its first start.
- Not judged: ops without a `seq` (they show provisionally on the device that wrote them and move
  to "Waiting for you" if their ack says held).

### 8.3 Where held ops live

- **In the log**, as ordinary applied ops (`op.status` stays `applied`, §0.18). Nothing is dropped
  or rewritten, except that an op which was never applied may be erased on request (§8.7).
- **Derived**: `identity::held::fold(account, ops, resolutions) -> Vec<HeldItem>` over the op set;
  the server keeps it in `front_held` (rebuilt by `chorus-server rebuild`), devices in their
  projection beside `front_systems`.
- **Out of the timeline**: the front fold takes the held set, skips ops whose §8.1 combination
  keeps them out (`late`, `lineage` and `unsettled` items), skips every replacement that
  combination has not selected, and applies `locked` restorations (§7.3). `Config` leaves `unsettled` config
  ops out (§1.2). `front_projection::AppendGuard` keeps per-front maximum presence/control seq
  **per device** (or the two largest from distinct devices) and a ledger watermark. If an incoming
  op has not seen the maximum from another device, rebuild/judge it; update the map after each
  op, so a harmless first op in one offline batch cannot hide a second op's clash. Locks, layer
  links, remaps, resolutions and their dependents use the identity-aware projection path,
  never today's `Index::append` which knows none of them. That path maintains baselines and
  ledger checkpoints incrementally; until it is implemented and proven equal, use the full
  reference fold for those accounts and do not ship the slice if §13's hot-path budgets fail.

### 8.4 Every follower surface leaves them out

They read the server's fold, which already leaves held ops out: `follower_front_view`,
`follower_front_log` (history, stats), the inbox, `space_front_view`, shared feeds' `fronting:`,
`@front` at a message's time, handover delivery (`handover::delivered_at`), own-switch
notifications, and the `front` events of SSE and webhooks (own account). Held ops are never
revealed. The reveal property test (`follower_surfaces_only_change_at_reveal_times`) gets held and
resolved ops in its generator (case a51), remaps with plans among them; `privacy_audit_a51_a52_a53`
compares every surface of two other accounts before, while a remap with a plan waits, and after it.

### 8.5 Resolving

- **While paused (D-557)** the device shows the pause when it learns of it from a waiting answer
  (SYNC §6). Quarantine takes precedence. Apply, Place, Set aside and Restore still queue. Disable
  Delete forever and check again at confirmation. An already confirmed deletion retries automatically
  with the other choices, subject to §8.7 at that time. A device can first learn by trying.

- **Where**: "Waiting for you" on Fronting › History, with a badge on Fronting and one own-account
  notification ("2 switches from Phone are waiting for you"), which replaces the review-card row of
  NOTIFICATIONS §7 for accounts past T. Items are grouped by device and time.
- **One answer for every screen** (I2b/I2c S0): the badge, the cards, Trash and the remap list read core's `heldView`
  (`{on, checking, settling, quarantined, paused, waiting_remaps, items, outcomes, ops}`, `replica/held.rs`
  `answer`) and nothing else: held ops are out of the projection and of `remaps()`. It has the switch as it counts
  (after its corrections) with its time, so no app reads a held op's own payload to place it. Whom to ask about is in
  `heirs`: whoever the change as corrected names and has no single heir then, and those it was held for (`detail`, fixed
  when it was held) that it still names. The sheet and the card go by `heirs`, never by `detail`; with nobody in it the
  change is placed as corrected.
  Two more answers no app works out for itself. `over` on a `late` item: for each remap and switch it clashed with, whom
  the two clash over, by the rules that held it (§4.3, §4.10) as things are now; nobody when that is over since, and then
  the card names nobody. `erase` on an op: "Delete forever" was asked for, by the answers this device has, so also after a
  restart; `refused` is null until the server has answered, then its code and message. It ends when the evidence no
  longer lists the change, when another deletion is asked for, or when the refusal is let go of in Sync issues.
  `checking` says that some may not be listed yet: it is true whenever the device cannot know, so also offline and while
  it catches up, and only an empty list without it means that nothing waits. (`settling` is the part of it that what
  is saved says by itself, for a browser tab that another tab syncs; no screen reads it.) Whether a change may be
  deleted for good is asked at the press (`canEraseHeld`). `outcomes` has only ops with an item: a remap or switch that a
  held remap clashed with has none, and one that was purged on the server since is not in `ops` either. `at` is the time a change counts at, the same on its item and in `ops`.
  What both apps say and write for it is `fixtures/identity/held/{ui_cards,place_trash,sync_issues}.json`, whose views
  are core's own answers to the logs beside them (`replica/held/tests/fixtures.rs`).
- **Actions** (owner): **Apply all**, **Apply <device>'s** (one per device), **Discard all** ("Keep
  the last online switch and set these aside?", confirmed), and per item; on a card whose op was
  never applied, also **Delete forever** (§8.7).
- **Record**: `front.review_resolve` v2 `{review_id: "held:<item>", resolution}` with no `entity_id`, one per item, in
  one batch; LWW per item like v1. One op's items show as one card with every reason ("arrived
  late, and Kit is now Kb and Kc"); "Place this change" on it writes `replaced` with the same `by`
  for each of that op's waiting whole-op items, since the user has seen them together.

| Resolution | `late` | `locked` | `unsettled` | `lineage` |
| --- | --- | --- | --- | --- |
| `apply` | the op enters the fold at its own time, once no other whole-op item on it waits (§8.1) | bypass the guard only for this item's `(subject, layer)`, never the whole op | recheck the candidate against the resolution's frozen prefix via `check_write`; apply only if settled | not offered directly; "Place this change" chooses any own active member(s), or drops the ended entry, writing a `history_only` replacement at the original time and `replaced` with `by` |
| `discard` | out, into Trash | the lock wins | out, into Trash | out, into Trash |
| `hold` | back to waiting (from Trash) | back to waiting | back to waiting | back to waiting |
| `replaced` | done by the ops in `by` | done for this item by the ops in `by` | edited replacement config ops in `by` | done by the ops in `by` (may be empty only for explicitly dropping an ended entry) |
| `erase` (D-262) | the op is purged, if it was never applied (§8.7) | not offered (the op was applied) | the op is purged, if never applied | the op is purged, if never applied |

- **When an applied change reaches followers**: like a late arrival (NOTIFICATIONS §6): planned from
  the switch's real time under the ceiling, and if that is already past, at now + a random 0–2 min,
  with collapse and every other rule. Never sooner than the ceiling allows.
  The trigger is an explicit **released-cause list**, not `Event::from_op` on the resolution.
  Load each target's effective/occurred time, `tz_offset_min` and original `notify` (including
  silent/extra delay). Replacements retain these planning constraints even if their own
  history-only payload would normally be silent. The outer resolution supplies acceptance time
  only; it is not a default switch. Several releases collapse/sequence by the existing ceiling,
  with every retained constraint; no silent target becomes a ping and no extra delay is lost.
  Space status still schedules from resolution acceptance plus its own delay (D-160), never the
  target's old switch time; carry target extra-delay constraints there too. No-op/held-only
  resolutions trigger no switch, own-switch or handover hook. A released change triggers those
  hooks only for a real confirmed transition, keyed by `(item id, resolution op id)` so replay
  cannot double-deliver and a second `locked` item of the same op still releases its own change.
  The follower's reveal is named by the ops that now fold (the target of an `apply`, each op in `by`
  of a placement), so taking one of them back finds it as it does for any switch (D-531).
  **Replacements never fire on their own.** A replacement written for a held item carries
  `replaces: ["held:<item>", …]` (plain, `history_only` `front.change` v2 under `ident3`, frozen to
  single-layer v1 entry shapes; I6 multi-layer/lock/blend replacements use `front.change` v3 under
  `ident6`, §3.1). Its own ingest
  stores it but leaves it **out of the fold** until §8.1's combination selects it (a matching
  `replaced` resolution listing it in `by`, not overridden by `discard` or `hold`), and runs no
  follower, space, own-switch or handover hook, whatever its `notify` and `tz_offset_min`. So
  `current` never shows it early, and no state, policy, space or `@front` path can reveal it
  before its resolution. The change is planned once, by the resolution's released-cause list with the
  target's constraints, when both the resolution and every op in its `by` are present, in
  whichever order they arrive; a push batch runs these hooks after all its ops are stored. The
  no-op tests compare with what was last revealed. A replacement whose resolution never arrives,
  or whose item is discarded, stays out of the fold and unrevealed, as an unresolved held item
  does; the writing device shows it only provisionally.
- **Setting an applied or placed change aside again** (`discard` or `hold`, live) takes it back as an undo
  does (NOTIFICATIONS §3): whoever was there before is in front again, and followers go on seeing them, or see
  them again after the usual delay, without an alert. Every earlier placement of the item goes with it
  (`held::taken_back`). One that a restored device brings back only withdraws.
- **A restored switch that is not judged yet withdraws** who was there before from followers and spaces, after
  the usual delay. If the device's own decision that sets it aside comes before that was told, it never is.
  Known gap: once told, or for somebody whose own reveal still waited, they come back only with the next
  switch (the ignored test `restored_switches_set_aside_late_give_back_who_was_there`). Until then too little
  is shown; and if somebody else's arrival waited, its own alert has said that they left ("Kai is fronting ·
  Rin left"), to followers who are told of leaving, while they were in front.
- **Resolution validation** is itself prefix-based: an unsettled `apply` has no effect if its
  prefix recheck fails and leaves the item waiting, with the trace. `by` ids must be same-account
  valid replacement ops, not other held/discarded items; resolution may arrive first in replica
  delivery, so defer until its complete prefix is available. The apps write replacements before
  their resolution, and whatever else the placement needs (`front.define` for Body, `apply` on a `#restored`
  item), as **one unit** (D-547): refused in part it is refused whole, and the change goes on waiting. Replacements do not rewrite the original or change its ingest
  verdict. `hold` restores waiting, then a new apply/edit may resolve it after other config changes.

### 8.6 Trash

Discarded items are listed in Trash under "Set-aside changes" (from `front_held` rows resolved
`discard`), with what they would have done, one card per op. **Restore** writes `hold` for every
discarded item of that op, putting it back in "Waiting for you" rather than straight into history. Nothing is deleted (D-053), except by **Delete forever** on a never-applied op (§8.7),
which removes its card from Trash for good.

### 8.7 Erasing what was never applied (D-262)

R02's "drops all succeeding operations" keeps its Trash meaning (restorable). D-262 adds a true
discard, for operations that are not part of history because they were never applied.

**Never applied**, exactly: an acked op O of this account such that

1. O was out of the fold from its own ingest: its ingest judgment held it (a `late`, `unsettled`
   or `lineage` item decided at ingest, §8.1). A replacement (`replaces`, §8.5) has no held item
   of its own, so no `review_id` reaches it: it is never erased by this path, and an unselected
   one stays in the log, out of every fold; and
2. at no point in the account's resolution history did §8.1's combination fold O **or anything
   in its place**: replaying O's item registers resolution by resolution, in `seq` order, never
   reaches "the op folds as itself" (all `apply`), nor `replaced` with a non-empty winning `by`
   (its replacement ops then folded in O's place, and erasing O would leave them standing on a
   purged op); and
3. O is not a remap with a companion manifest (its companions are ordinary ops it explains), and
   no other op of the account names O except resolutions of O's own items and `by` lists of
   resolutions that never won. A `replaces` entry naming one of O's items (`held:<O>…`) names O.

So a switch held `late` and then discarded is never applied; one that was applied, even for a
moment before a `hold`, is applied. A switch that folded and only later became `lineage`-held
(when a held remap was applied, §4.10), the switches "apply up to the remap" retracts, a
`locked` item's op (applied, minus a key) and every ordinary op are **applied history** and are
never erased by this: Trash only. Ops without a `seq` are an unsent outbox, not this.

**Record and effect.** "Delete forever" (in "Waiting for you" or Trash, confirmed: "This can't be
undone") writes `front.review_resolve` v2 `{review_id, resolution: erase}` for each of O's whole-op
items as one **indivisible erase group**: the ops of one unit (D-547, never split across the 500-op push), and
nothing else in it; an op sent alone is a group of one. `ingest::admit_erase_group` judges it, inside
the unit's savepoint, at the op that finds all the others stored, over the account's whole ledger and the
erase fence (`Ledger::never_applied`, 1–3 above): the group must name **exactly** the items O is held by
(`held:<O>`, its `#lineage`, its `#unsettled`). A push is judged under the write lock, so the frontier's ledger
is asked first, which holds nearly every refusal, and the whole log is asked only about an O that nothing else
refuses.

**One push, one reading of the whole log** (`ingest::PushErases`). The answer is for every held op at once,
and is kept for the push, never longer. A socket's push reads it before it has its turn to write (the Write lane,
and the write lock in it): others' pushes go on meanwhile, however long the log is. It is read on a snapshot, in the
lane of catch-ups, and not at all for a push that is refused or held as a whole anyhow. Under the
lock it is used only while the log is still what was read: same
`purge_generation` and erase fence, same signature of the ledger, and no `front.*`, `remap.*` or
`identity.holds_on` op of the account past the seq read to, the push's own and the server's included. The
push's own erases are the exception: each names its own O alone, and that O names nothing any more, so the
answer can only be too strict for the others. If it doesn't stand, it is read again under the lock, once for a
push. A push may ask for 8 groups (`MAX_ERASES`): each is folded and signed under the lock, about 50 ms, and nobody else can write
meanwhile. What is over that, or would need a second reading under
the lock, is **held, not refused**: `rate_limited` with a wait of a second, the whole unit
(`unit_waiting`), nothing of it stored, and the device sends it again by itself.

Refused, nothing of the unit is stored:

| Refused | Code |
| --- | --- |
| O was applied, or something in its place | `already_applied` |
| O is not the account's (one text for another account's and for none); the operator purged it; a part is missing or too much; O has companions, is named by another op, or came back from a backup; its edits were made without it (`companion_action: "release"`, D-548), or are still to be, also when the operator purged the record of it since; the ledger is quarantined | `forbidden` |
| the person decided about O again after the erase was made (below) | `forbidden` |
| a restore copy of an erase whose O is not marked here, in the window or after it (a copy is no decision, D-544), nor on the server's record as deleted ("After a restore" below) | `forbidden`; the device lets the copy go |
| held review is off on the server | `upgrade_required`: the device keeps it for a later welcome |
| a `front.change` v2 whose `replaces` names a marked op (live only; the `replaced` that came with it is `unit_refused`) | `already_erased` |

**A later decision stands** (D-553 (e)). An erase can wait on its device for long: offline, or kept back as
`upgrade_required`. If the person decided about O again meanwhile, on any device, that is their last word and
the erase is refused; they can make a new one. Later is by the canonical (HLC, id) order that decisions of an
item have (§8.1), not by arrival, and against each op of the group. Any decision about any of O's items
counts (`hold`, `discard`, …), whether or not it moves the item. Where it can't be told, the erase is
refused too: a decision from after the erase that the operator purged says no longer what it was about, and
an unproven one about O refuses the erase whenever it was made (D-544). A decision that reaches the server
only after O was deleted finds nothing to decide about: the erase was the last word the server had.

An erase of an O that is marked already is stored as an ordinary op with no effect, whoever sends it and
however: a second device's decision, or the first's after a lost ack.

**The purge** (`purge::erase_never_applied_held_op`, `data_locations::TargetKind::NeverAppliedHeldOp`) runs in the
transaction that accepts the group, and is all or nothing with it. It takes an `Admitted`, and asks again
what it relies on: O is the account's own ledger op, no tombstone, names no file, and the account's evidence
is valid. It

1. rewrites O's payload, and no other op's, to the marked tombstone `{"purged":true,"held_erase":true}` (its id
   stays, with the rest of its row);
2. erases what the data-location registry names for this kind: O's rows in `front_held` and `identity_ledger_win`,
   and the account's finished exports. A store that can hold nothing of O says why (`unreached`): what
   followers and spaces were shown, notifications. If O is a remap, its `remap`, `remap_entry` and
   `remap_member` rows go too;
3. folds the ledger again, with the group's own ops judged anew now that O is marked (before, an `erase`
   counts for nothing), and **compares**: if anything else would count differently without O, the whole
   decision is refused. Then the account's rows are signed again; `T_held`, the fence and every other pin
   stay. What is folded from the account's fronts was folded without O and **stands**: the front history is not
   read again under the write lock (`fronts::after_held_erase`, `publication::after_erase`, which makes the row
   again if it was not for the ledger from before). The account's `scope_digest` rows are dropped;
4. counts `server_meta.purge_generation` up, so that a backup under way is taken again, and marks a scrub as
   owed (`purge_scrub`). `server_meta.generation` stays: nothing any other account has cached changes,
   and nobody's log is read again;
5. adds an **audit record** to `server_meta.held_erase_audit`: account, O, O's seq, the seqs of the group's ops,
   `instance_id`, `branch_id`. Ids and seqs, never content.

If any of it fails, nothing is stored and the group is refused (`unprocessable`; a busy database: the push is
tried again). **After the commit** (`purge::finish_held_erases`; the push does it at once, or else the next
erase, purge, backup or start) the account's export files are removed, the record is written to
`data/purge.log`, once, and then taken out of the database. However late it is done, a CLI export that began
after the erase stays: `chorus-server export` writes into a folder named as unfinished
(`exports/.unfinished-export-<hex>`), and only when that is whole, and no purge was committed since it began, does it
get its name, with the time, under the write lock (`exports::Export`). The database a SQLite export works in is in
that folder too, and removed before the export gets its name (`Export::sqlite`). Every unfinished folder goes, whoever made it
and whenever; an export that loses its folder so fails and says to run it again. With `--to` the folder lies beside
the target, where no purge looks: the command names it before it writes. If exports can't be listed, this isn't
done. If it can't be done, the record waits and `/admin/health` counts it; a
backup is taken all the same, for the snapshot has the tombstone and the record, and an operator's purge is
finished all the same. The commit is on the disk before the line is
written, so the log never names an op that a power cut gave back. Any number of records may wait: one erase
never keeps another from being admitted, and `purge::pending` doesn't count them. The database file is
rewritten (`VACUUM`, so that free pages and the WAL keep nothing) by the next backup, before it takes its copy,
once for all erases since the last.

Nothing applied is ever purged by this path; D-053's CLI purge is unchanged. It amends D-053 only for proven
never-applied held ops, and reveals nothing (§10.1 invariant 5): those ops were never in a follower
surface. A purged op is opaque everywhere (`op::is_purged`), with one exception: what an account needs of its
devices (`sync::needs_for`) never shrinks in the app, so the kind and version of a marked op still count. What was
in the op is gone, so `ident4m`, which reads a remap's `maintainer`, does go with the last remap that names one: the
erase, and its replay after a restore, asks what is left of the log for that capability by name, also in a build that
has it off, and takes the need away (`accounts::forget_erased_maintainer`). A need that stayed would differ from what a
rebuild finds, and fail every backup. The
resolutions stay in the log as ordinary applied ops naming an op that is no longer there. `erase` takes
precedence over every other resolution of O's items (§8.1's combination never sees O again).

**The marker (D-553, I2a2c E1, E2).** `op::is_held_erased` alone answers whether a tombstone is this one: the
exact payload above. An operator's purge writes `{"purged":true}` with what structure it keeps, and is
never taken for it. **Only an admitted erase writes it**: `purge::erase_never_applied_held_op` takes an
`Admitted`, which only `admit_erase_group` makes, and for a restore `admit_on_record`. A pushed marker is
refused whatever the kind and whoever wrote the op (`ServerOnlyMarker`; a restore copy too, so another device's
full copy can still come in), the log takes no new row with one (`oplog::insert_with_unproven`), and an import
stores it as a plain `{"purged":true}`. The one exception is an op that the server's own record names (below). The held fold counts an `erase` register only on a marked O; on any other op, a
decision from an old client included, it has no effect. **The person's devices** learn of it from the
held evidence (§8.3; no digest changes with a purge), whose snapshot lists the account's own purged
ledger-moving ops:

- `erased`, the marked ones: once a device adopts that evidence it replaces its copy with the marked
  tombstone, in what it saved too. This is the only word on which it drops content, and it is final:
  no copy from anywhere (the disk, another tab, the server in the same epoch) puts the content back. Only
  a restored server that does not have the erase does (below).
- `purged`, the others: the device folds them as purged and leaves them out of its view, as the server
  does, and **keeps its copy** (D-463). That holds for a switch that had come into effect too (Q75).
  It needs held review: a device folds no evidence while the account has it off, so such a switch
  stays visible there until the turn-on, and leaves the view then.

The marker is final only on the ops an erase can reach, the account's own ledger ops
(`held::erase_reaches`). On any other op it is a tombstone like an operator's: a device takes the
server's content over it, and a server refuses one that a device sends back in a restore window.

Older evidence without the lists parses as none, and an older client reads past them.

**After a restore (D-555, I2a2c E5).** A backup from before the erase has O's content, or never saw O, and a
device that was offline has it still. O must not come back by itself, and one device's word that it was
deleted must not take content away from anybody. So the server's own **durable record** decides: O's line in
`purge.log`, or the audit record that still waits in the old database for that line. It names ids and seqs only,
and a checksum (`sum`) over all of them: a line that is not exactly as it was written counts for nothing
(`HeldErase::of_line`), and what is no held line and not clearly an operator's is damaged too.

`chorus-server restore --old-data <dir>` reads it once, before the restored database is served
(`purge::on_record::replay`), and brings the log over whole. A line counts if it is of the backup's own
`instance_id` and `branch_id`, its group's seqs are above the backup's top seq, and the old database, if it can
be read, does not have O's content. Then
- **the backup has O**: it is judged again on the backup's own whole log (`ingest::admit_on_record`: held, never
  applied, nothing built on it, the account's own, the same seq) and deleted by the same purge. This comes
  before the restore moves the erase fence;
- **the backup never saw O**: O's id goes on the deny-list (`server_meta`, a key for each op).

Whatever doesn't fit keeps its content, and the command says so, op by op, with the reason. It also says when
there was no `--old-data`, no `purge.log`, or a damaged line: then a deletion made since the backup may be undone.
The log can't say that it is whole, so the old database is asked: every marked op there, and every id on its
deny-list, that no line names and the restored database doesn't have as deleted is named in a warning. Nothing is
deleted by that. An old database that is missing, unreadable or another server's is a warning itself. So a restore
that warns of nothing means that the log and the old database agree. An operator's own purges that the backup
doesn't have are named by run, and not done again. One that was not finished in the old database has no line: the
restore writes one of its own kind (`unfinished_run`, `at`, `to_purge`: the run and the op ids), which nothing takes
for a finished purge, or the next restore would know nothing of it. If it is finished later, both lines stand. All of it is also in `restore-report.txt` in the new directory,
written before that has its name.

From then on `purge::on_record::deleted_on_record` is the one answer to "was this deleted here, though the log
doesn't have it" (D-443). A copy of such an O, whoever sends it, with content or without, in the window or
after it, is stored as the marked tombstone (`as_recorded`) and acknowledged; the log refuses anything else under
that id. Whoever sends it from the account itself: another account is answered as for any id it doesn't own, and
learns nothing about the record. An erase of it is acknowledged like a second device's; a placement for it is `already_erased`.

**A device** that has the marker sends it back like any copy. If the restored server's record names O, nothing
changes. If not, the marker does not outlive its erase:
- the server has O's content: its delivery in the new epoch replaces the marker (`MemStore::put_remote_record`;
  evidence of this epoch that lists O still wins), and O waits for the person again;
- the server doesn't have O: it refuses the marker, and the decision, for good. There is nothing in either for
  the person to read or do, so the device lets both go and shows no sync issue (`MemStore::reject_sent`); a decision
  whose payload is not a sound one (`held::resolution_problem`) is shown as any refused op. Another
  device's full copy still comes in.

An O that came back this way can't be deleted for good again ("came back from a backup"), only set aside.

---

## 9. View conditions (R06)

Soft only (interview): they arrange our own screens and never grant or remove access.

### 9.1 `view.rule`

| Field | Values | Class |
| --- | --- | --- |
| `target` | `member_list`, `chat_list`, `journal` (feeds and the timeline), `profile` (which parts and posts a profile screen shows), `widget` | plain |
| `enabled` | bool | plain |
| `name` | text | sealed |
| `condition` | §9.2 | sealed |
| `result` | `show`, `hide`, `fold` (under "N hidden by your views"), `pin` (lists: first) | sealed |
| `mode` | `live` (default), `locked` (journal only) | sealed |
| `on_unknown` | `loosen` (default), `tighten` | sealed |
| `sort_key` | a fractional position (D-091's rule): the rules' order | sealed |

Per account (owner): they sync to the account's devices. Pausing a rule for an hour ("Pause this
rule" in its explanation) is local to the device and not an op.

### 9.2 The expression grammar

```
Expr  := {"all": [Expr]} | {"any": [Expr]} | {"not": Expr} | true | false | Test
Test  := {"present":    {"who": Who, "front"?: id, "layers"?: [layer ids]}}
       | {"reading_as": Who}
       | {"related":    {"from": Who, "type": reltype id, "to": Who, "depth"?: 1..8}}
       | {"field":      {"of": Who, "field": field id, "op": "eq"|"ne"|"lt"|"le"|"gt"|"ge"|"in"|"has"|"set", "value"?: V}}
       | {"time":       {"from": "HH:MM", "to": "HH:MM", "days"?: [1..7], "zone": "system"|"device"}}
       | {"view":       name}                                   a manual view switched on by hand
       | {"revealed":   {"account": id, "who"?: member id}}     a friend's front as revealed to us
       | {"item":       Item}
Who   := {"member": id} | {"group": id} | {"state": id} | {"related": {"to": Who, "type": reltype id}}
       | "item_author" | "item_members" | "reader" | "anyone"
Item  := {"is": id} | {"kind": text} | {"in_space": id} | {"listed": Who} | {"author": Who} | {"tag": text}
```

At most 256 nodes and depth 12. `present` is true when some member `who` names is in those layers
(any layer when absent) of that front (Body when absent), by recorded presence. A relationship's
condition (§5.2) may use only `all`, `any`, `not`, `true`, `false`, `present` and `time`.
For a relationship, `Who` is also restricted to explicit own member/group/blend-state ids or
`anyone`, never `related`, item/reader inputs or revealed friends. Its time zone must be `system`,
using §1.2's persisted offset schedule and explicit `at`; `device` is rejected at validation.
Stage 5 alone may use `device` with caller-supplied transitions. Thus server and devices never
consult their own clock, locale or installed time-zone database to enforce a relationship.

### 9.3 Inputs

The reader (Read as), recorded presence by front and layer (stage 2), relation rows in force,
custom field values (opened on the device), manual views (the account pref `view.active`, a
sealed list of names: a name never goes into a pref key, which is plain), and friends' fronts as
already revealed to us (our follower views of them). In `live` mode
member ids read through lineage now.

### 9.4 Evaluation

- For each item of the target that stage 4 allows, the target's enabled rules run top to bottom by
  (`sort_key`, id); **the first whose condition is true decides** `result` (owner: a priority list,
  top to bottom). None → the built-in rules (§9.6), then show.
- **Three values**: conditions are Kleene logic over true, false and unknown. Unknown comes from a
  field with no value or not opened yet, a friend's view not synced, an id that no longer exists, a
  manual view never set. `on_unknown` then picks: `loosen` the outcome that shows more (for
  `hide`/`fold`: no match; for `show`/`pin`: match), `tighten` the other (owner: both fail paths).
- **`live`** reads today's inputs and lineage. **`locked`** reads presence and relations in force
  at the item's own time, then applies lineage from that time to now (owner: "calculated at action
  time and locked, with only postfacto lineage changes calculated afterwards"); field values have
  no history and are read now, which the editor says.
- `identity::view::apply` in core, so Android and the web agree.

### 9.5 Reasons as sentences

Each outcome carries the deciding rule and the tests that decided it, and `explain` turns them into
plain words: "Hidden by ‘Work hours’: you're reading as Kai, and it's between 9:00 and 17:00."
Rules that would also have matched lower down are named after it: "‘Quiet’ would hide it too, but
‘Work hours’ comes first."

### 9.6 `chat.hide_private` becomes the built-in rule

`builtin:hide_private` (target `chat_list`, after every user rule, enabled while the pref
`chat.hide_private` is on; turning the rule off writes the pref, so the pref stays the record):
hide a D-097 private chat (internal space; `member_dm` or listing members) unless a kept member
(`ChatAccess.kept`, D-110 included) is here, or the reader is one of them. That is exactly the soft
branch of today's `privateVisible`. D-098 chats are never touched by it: they are stage 4 and ignore
the pref (D-155). `fixtures/ui_chat_visible.json` runs unchanged through stage 4 plus this rule.

### 9.7 No rule can grant or remove access

1. The server never runs stage 5: no server path reads `view_rule`, and every field but `target` and
   `enabled` is sealed.
2. Stage 5 runs after stage 4, on items the device already holds and stage 4 allows: what shows is
   `allowed₄(item) ∧ view(item)`. A `show` can undo only a soft default (the built-in rule), never a
   stage-4 refusal: a D-098 chat whose kept members aren't here stays hidden whatever a rule says.
3. A rule writes nothing but its own definition, in our own scope; it changes no presence, relation,
   audience, policy or reveal. The friends' fronts it reads were already revealed to us.
4. Case a62: the follower-surface property test with random rule sets gives identical surfaces.

---

## 10. Privacy (R08)

### 10.1 Requirements as invariants

`crates/chorus-server/tests/privacy_audit.rs` style: Mallory or a follower tries to learn something
through the real ingest and read paths; a passing attack is a hole. Track E took a32–a46.

| # | Invariant (plan §4.10) | Case | Slice |
| --- | --- | --- | --- |
| 1 | **Everything new starts "only us"**: each identity record written with its defaults (relation row, Contains row, heir card, announcement, stuck, view rule) gives a follower, a friend, a space member and a stranger no view, card, profile part, notification, history, stat or export row they didn't get before. **The one exception is a blend's composition** (D-269: widen and loosen by default): a viewer may gain X, as an ordinary member, only if they may already see X's own audience or one of its parts, only at X's identity release (§6.4, §10.2), within their ceiling, and never a part, a part count or `composition` itself (invariant 11) | a47 | I1, extended each slice |
| 2 | **Hidden ends hide the relation**: relationships, a subsystem's listed posts and heir cards reach a viewer only if the row's audience reaches them and every end is visible to them | a48 | I1, I3, I4 |
| 3 | **Our own expansion stays ours**: `shown` and `present` edges and Contains switches never change a follower view, space front view, notification or author card | a49 | I1 |
| 4 | **Old devices can't write**: a device below the account's level is refused `upgrade_required` on every push except read marks and its own device prefs, and keeps receiving | a50 | I2 |
| 5 | **Held changes reveal nothing**; applied, they reveal no sooner than a late arrival would | a51 | I2, I6 |
| 6 | **A remap changes nothing for a follower at its real time**: no notification; a fronting member's remap reaches a follower only at a reveal due ≥ acceptance + settle + delay; remap records never appear in another account's views, cards or exports | a52 | I3 |
| 7 | **Mapping confers access only inside the account**: no other account's channel permissions, space membership or follows change; heir cards only where both ends' cards go | a53 | I3 |
| 8 | **`one_shown` for others never moves at a switch**: directories use the lead half, follower views the revealed one | a54 | I4 |
| 9 | **Relations are enforced**: an overseer or an excluded member can't speak in a D-098 chat; no `member_dm` ping while an excluded member is here; in a D-264 space chat (outside our own space, our `chat_exclude:` naming a member) an excluded member can't speak, we get no notification for it and `CurrentView` hides it while one is here, and other accounts' delivery, notifications and views are unchanged; the other account can't learn our exclusions | a55 | I4 |
| 10 | **Changes re-judge pending reveals** (§10.2): stricter → later, smaller or silent; wider (including a widened layered view, D-267) → a new fact, never sooner than its release floor | a56 | I3, I4, I5, I6 |
| 11 | **A blend is an ordinary member** to a friend who may see it but not its parts: no surface names, counts or hints at the parts; `composition` never leaves | a57 | I5 |
| 12 | **Loosen and widen stay inside the ceiling**, default or chosen (D-269); narrowing a part narrows the blend for everything pending | a58 | I5 |
| 13 | **Frontstuck only at reveals**, to those who may see that member and layer; `lock` never leaves | a59 | I6 |
| 14 | **Several layers reveal only granted layers** (D-084): in the layered view (`LayeredView`, D-267) one entry per subject **per granted layer** and none in an ungranted one; in the flat list, pings, `Diff` and `follower_front_log` one entry per subject; annotations never leave. Case a60 checks both shapes: a member in a granted and an ungranted layer appears once in each shape, in the granted layer only, and a member in two granted layers appears in both layers of the layered view and once in the flat list | a60 | I6 |
| 15 | **Layer following from a private front** exposes no source id, name, configuration or raw history (NOTIFICATIONS §3's grant rule) | a61 | I6 |
| 16 | **View conditions never grant or remove access** (§9.7) | a62 | I7 |
| 17 | **Message audiences widen only by an explicit `see_messages`, only inside the account** (D-265): `see` and `present` never widen a `members` audience; `see_messages` is off in every template, so a widening exists only where the account's own devices wrote it on a type or a row (any of its devices may, like every relation edit: D-010, own members only, D-119); the relation editor shows it as its own switch, "Reads messages kept to <y>", with the members it widens to before saving, and Message info names the relation that let a member read a kept message; its edges name only our members, so no other account, follower or space member gains a message, a card or a search hit through it | a63 | I4 |

Every new follower surface or op kind is added to the reveal property test's generator in the slice
that adds it.

### 10.2 Re-judging pending reveals (D-115, D-147)

There are two paths, classified by **observable output**, not a kind-prefix match:

- **Restriction/policy**: re-evaluate pending candidates under current rules (D-115/D-147).
  Reduce, cancel, silence or delay as needed. Reuse the original cause's switch time, offset and
  notify constraints; preserve the previous due floor. An identity edit that also creates a
  new fact takes the second path too, and the stricter due time wins. Never use
  `on_policy_change` alone to publish lineage or recompute a shown half. A policy or grant change
  that **narrows or revokes** what a follower's layered view (D-267) shows re-plans it like any
  restriction; one that **widens** it (a newly granted layer, a looser announce policy) is a new
  fact, below, never an immediate `on_policy_change` update.
- **New fact**: remap apply/reverse/expiry, identity-derived archive/creation, `one_shown` edits
  or condition-output changes (presence or time), composition/audience widening, a widening of
  a follower's layered view (D-267: a grant or policy that would show a further layer or
  member), and stuck transitions. Recompute
  the full candidate identity/front state, not `only_states = true` or an old cached base.
  Queue a **silent identity release even if no switch is pending**, with follower due floor
  `acceptance + settle + ceiling delay + applicable extra delays` (D-159 style, never `now`
  bypass). If it joins a switch reveal, take max(old due, fact floor, newly stricter policy due)
  and retain that switch's ping/notify/offset constraints. A removal of access cancels grants
  immediately as today; no restriction can accelerate another fact's release. A pure lock
  (`none`↔`lock`) is own-account only; entering/leaving `stuck` is a fact. Equality compares
  entries, the layered view (`LayeredView`, D-267), states, stuck, selector manifest, directory
  visibility and count partition, not just `Vec<Seen>`, so a change only in the layered view is
  never dropped as a no-op. A stuck-only change must survive no-op detection on both follower and space paths.
  A release whose flat list's subjects and layers equal those already revealed (only states,
  stuck, cards, the layered view's further layers or order, or other identity metadata change)
  is delivered like today's state-only reveal
  (`notifier` `state_only`): it keeps `displayed_since`, writes no `follower_front_log` row and no
  inbox entry. The test compares subjects and layers alone, so it gives the same answer
  wherever states or stuck are stored.
  Ordinary confirmed presence can therefore stage an identity fact as well as its switch reveal;
  directory conditions are evaluated only from the presence actually released to that viewer.

  **Simple remap shares (D-567, narrows this section for shares):** reversing a shared remap ends
  sharing at once in the changing transaction (as archiving, deleting either member, and Stop do),
  with no delayed return; friends see the recorded name on their next load, and applying the remap
  again does not restart sharing. Who may see a share is settled once a minute and checked again at
  every read.

**One released identity revision per viewer and source account**, for every surface one account
shows another. The server keeps the last
released structural snapshot and a staged candidate with fact acceptance bounds. It contains
only that viewer's eligible identities and mappings, never hidden endpoints or raw remap ops.
All external reads (fronts, names on old records, directories/profiles, blobs, relationships,
counts, history, search cards, exports and E4 view sync) consume it. A new fact remains staged
until all affected front/card/tally surfaces' permitted schedules have reached their due floor;
multiple paths for the same viewer use the latest applicable due time. Only paths that permit
that viewer a reveal count: a follow whose ceiling shares no front and sends no switch
notification contributes no due (not an infinite one), and a front-sharing space is itself a
permitted path for its readers, with the space's due.

**Space surfaces are shared, so their revision is per space.** `space_front_view` is one row per
(space, account) (`space_fronts::on_change`, `process_due`, read by `space_fronts::list` for
`GET /spaces/{id}/fronts`), and space cards are per space. Their identity revision is kept per
(space, source account): a fact enters it only if it is eligible for every current member who
may read the space's front status, and is due no sooner than acceptance + settle + that space's
delay and extra delays (D-160, no ping) **and** every such member's own per-viewer due for that
fact, taken over their permitted paths only (the space being one), so it is always finite. So no member sees a fact in a space sooner, or a fact that is not eligible for them, than
through their own follow; a member who merely shares the space waits for the strictest member.
The due is the maximum of persisted dues, so it is the same on every rebuild. A member who joins
later reads the space's current revision, as newcomers read its current status today. This is
the conservative choice of §15.33.
No permitted reveal means keep the old identity interpretation, or no new entry, indefinitely.
Newly entitled viewers start from an empty eligible revision and the same scheduled release,
never live identity state. New audiences or devices cannot fetch a newer selector by another
endpoint while a reveal is pending. Existing ordinary card renames remain D-176's behavior;
identity-derived cards/archives are explicitly distinguished and gated.

At release recheck current access and selector provenance, rebuild the candidate if needed, then
atomically commit the released snapshot, front/space entries, selector nulls and tally views;
only then emit view records/counters/ETags. Timer expiry supplies explicit `at` and stored
schedule draws, never changes an external read by itself. The server supplies acceptance times,
offset schedules and random draws to core's pure planner and persists the chosen due times;
no replica invents a due time from local time or randomness. Rebuild/restore without a surviving
release journal starts external identity views empty and schedules conservative new releases,
never silently publishes the live model; backups include that journal (D-016).

Replace `ingest.rs`'s broad `kind.starts_with("front.")` dispatch with confirmed-presence,
policy and fact paths. `front.lock` never calls switch/own-switch/handover hooks; released held
targets use §8.5's cause list, not their review op. `notifier.rs`, `space_fronts.rs` and due jobs
in `app/jobs.rs` share these paths. Post alerts retain D-147's delivery check and the released
identity's cards; post audiences themselves do not expand. Future effective/until boundaries
are queued facts using those explicit UTC instants as the acceptance floor, not a read-time
re-evaluation. This is the conservative publication design for §15.25/27/30.

---

## 11. Old devices and interop (R09)

### 11.1 The capability gate

Shared with ENCRYPTION §9.1 (D-178): `hello.caps` carries exact capability names (`ident1`..`ident6`,
`ident4m`, `seal1`), **not** a cumulative single-highest level (`chorus_core::sync::gates_met`
checks `needs ⊆ caps`; **D-536**, amending D-185's "cumulative" wording because track I
slices ship out of numerical order). **Frozen meaning rule (D-536):** a capability name
and an op kind's payload version `v` are frozen at their first client release; any feature shipped
in a later deploy takes a new capability name or a new `v`. The server keeps the sorted set of
capabilities the account has used in `account.needs`, computed by one core choke point
(`chorus_core::sync::needs_for(ops_with_prefix, enabled_caps)`, D-443) shared by projection,
rebuild, backfill migrations, the reference evaluator and device upgrade warnings (always passing
identical account prefix context so sparse row overrides without `type_id` evaluate identically).
**One answer (D-558):** an op counts because it is in the log, not because it won. The server asks for every
applied op, live and in a replay, before the op's own projector (`project::needs_after` →
`accounts::sync_needs`), since a projector may return early: a preference that loses to a later one, a
tombstone, a kind without rows. So acceptance, import, purge, rebuild, backfill, the backup's comparison and the
reference evaluator agree. Two kinds are asked where more is known: a key record where it is admitted, and a
`relationship.set` or `reltype.set` with the rest of its row. `ident3` is in `enabled_caps` exactly when
held review runs here (`held::enabled_caps`, which the Welcome names too).
**Atomic per-release activation:** each capability (`ident4`, `ident1`, `ident3`, `ident4m`) enters
`enabled_caps` and is backfilled **atomically in the deploy that supports it** (never activating an
unshipped capability early, and always preserving previously recorded `account.needs` on replay);
each client states every capability it implements and enables gated writers **only after** server
`welcome` acknowledges that capability.
`ident1` and `ident4m` are on from the same release, after `ident4` and `ident3`; its way back is the same build without
the two (D-562, NOTES).

| Capability | Slice | Set by the account's first accepted |
| --- | --- | --- |
| `ident1` | I1 / S1a | a Contains row carrying effect overrides (the per-subsystem switches), or any Contains row other than the stable legacy link of §3.6 (an old device reads only the pref); `identity.limit`; an `identity.fronting_layers` value narrower than the default, one that omits `front` or `cocon` (D-260: it narrows the `access` pool, which an old device does not read) |
| `ident2` | I3 | `remap.create`, `remap.reverse`, a `card.set` selector (I3 ships before I2, so the two levels swapped, D-520) |
| `ident3` | I2 | `front.review_resolve` v2 (held items), `pref.set identity.holds_on = true` (`device: ""`; also one that lost to a later value, and the tombstone that a purge leaves of any `identity.holds_on` op, D-546, D-558), `front.change` v2 (`history_only` single-layer replacement carrying `replaces`, §8.5), `remap.create` v2 (a `plan`, D-548), `remap.unpacked` (D-548) |
| `ident4` | I4 / R2 | a `see_messages` value on any type or row, Contains included (D-265); any **functional** relation type or row other than Contains (at least one non-null effect or explicit veto on the type or row, including Dual, Equivalent and Overseer — **never** a Basic name-only custom type whose effects are all absent/off, D-533/D-534/D-540); a Contains type whose v2 fields differ from §5.4's template; a Contains row using `since_at`, `until_at`, `condition`, `priority` or `supersedes` (`certain` alone sets no level: it changes no effect, D-261); `chat_exclude:*`; `time_rules` |
| `ident4m` | I3m | a `remap.create` with a non-null `maintainer` (§4.5; frozen separately from `ident2` and `ident4` so step-1 `ident2` and first-wave `ident4` builds stay sound) |
| `ident5` | I5 | `composition` |
| `ident6` | I6 | `front.change` v3 (multi-layer, `blend_id`, `annotation`, `break_locks`, `break_stuck`), `front.lock`, `front.define` v2, `pref.set identity.hold_late`; a `state` end in `reltype.set` or `relationship.set` |

In step 1 a Dual type or row sets no level, nor does a second member's pref naming an already
contained group (D-521): only `one_shown` display acts, which an old device simply does not do
(§5.4.1); step 2's server derives `ident4` via `sync::needs_for` over all applied ops (and
backfills `account.needs` on deploy, covering live/deleted Duals, custom functional v2 patches and
changed Contains templates, judged per accepted patch so an edit later reverted still counts, so step 2's web and Android builds state `ident4` in the same deploy,
§13.2). A Basic name-only custom relationship type (v1 `reltype.set` with every effect off, D-534)
sets **no** capability. The migration of §3.6 sets no capability (old devices keep reading the pref), nor does the shipped
Contains template written unchanged, nor the stable legacy link row (`contains:<m>`, with exactly the
`from` member `m` → `to` group pair, in either order) written with
only `form`, `type_id`, `ends`, `note`, `to_label`, `visibility` or `migration_source` beside its
pref (§3.6's dual write). A `migration_source` write that is not itself the whole row (no Contains
`type_id` or not the exact pair in its own payload) is a link control, not a pref copy, and sets
`ident1` (R2a1 r5). `view.rule` sets none (it is soft and device-only; an old device ignores
it harmlessly). `identity.fronting_layers` (D-260) sets a level only when it is narrower than the
default: then it narrows the `access` pool, so members' private chats hide on our updated
devices and in the server's search and pings, while an old device keeps its hard-coded
Fronting-and-Co-conscious rule and still holds the chats' ops. That is a reader change, gated
like `chat_exclude:*` (the other setting that hides chats): the first such value sets `ident1`,
so every device below it becomes read-only and shows "Update Chorus" (§11.2), and the settings
screen, before saving, names the account's devices whose last `hello` lacked `ident1` ("Phone
will be read-only and keep showing these chats until it updates Chorus."; such a device gets this
one line, also when it lacks another capability the change needs). As §0.20 says, the gate withholds nothing an
old device already holds: until it updates it can still show what its own core shows, as for
`chat_exclude:*` and every soft in-account rule (D-010, D-098). A value that keeps both layers
(a wider one, or null) sets no level: an old device then shows no more than the setting allows,
and only counts and alerts differ, which it does not write.

### 11.2 Read-only, not cut off

A device missing any identity capability in `account.needs` (`!gates_met(caps, needs)`) keeps
receiving everything: v2/v3 ops and new kinds are opaque to
its core (stored, forwarded, never projected), so its digests match and nothing needs withholding.
Its pushes into the account's scope and its pushes as the account into spaces are refused
`upgrade_required` (`retry: false`), except `read.mark`, `read.set` and `pref.set` for its own
device id, so unread counts keep working. Those are judged as any device's are, and where another
rule refuses one for good the answer is `upgrade_required` all the same (D-528): a chat open at its
end marks the device's own new message read, the message was just refused, and any other code would
leave that mark in Sync issues for good. It shows "Update Chorus to keep switching and posting" in
Sync issues, and `welcome` adds `"read_only": "upgrade_required"` (ENCRYPTION §9.1). Its outbox waits
and is pushed unchanged after the update (§4.10). A device must meet both `seal1` and `identN` where
both are needed.

This is a required **upgrade recovery change**, not today's retry behavior: old cores put
`retry: false` errors into `store.rejected`, and `Replica::relist_unsent` skips them. The I1 gate
ships reconnect/restore logic that, after welcome proves all required `seal1`/`identN` caps are
met, removes only `upgrade_required` rejections and relists the retained ops by `(HLC, id)` with
the same ids, payloads, timestamps and `seen_seq`. It also scans persisted rejections written by
older builds; no other rejection is retried. A disabled account/space or still-missing seal
capability stays blocked. Test an old build's saved rejection after upgrading and reopening,
not just an in-memory outbox (`fixtures/upgrade_recovery/`, the state a 60da0ba6 core saved, run by
Rust, web and Android). The trigger is a `welcome` without `read_only`: the server compares the
device's caps with everything the account needs, and any value, a later one this build does not know
too, leaves every refusal where it is. The op itself is still on the device: a refusal is only an
entry beside it, in the metadata both hosts store; *Discard* is what deletes it, and a discarded op
does not come back. Web sends again the files refused `upgrade_required` too, which it had set
aside; Android never sets one aside. This same recovery is needed by D-178's seal gate. I1 must install
this minimal gate before allowing its first ident1 write (a Contains override or a Contains row
beyond the legacy link); I2 adds the held UI.

### 11.3 Exports

- **JSONL** (D-065, the authored-op export): every new kind and version, as written.
- **CSV** (DATA_MODEL §7.1) gains `relation_types`, `relations` (id, type_id, ends, since_at,
  until_at, is_certain, priority, effects), `remaps` (id, effective_at, until_at, scope,
  reversed_at), `remap_entries` (remap_id, entry_id, from_member_id, to_member_id, mode, past,
  counts), `compositions` (member_id, since_at, part_member_id, share_pm),
  `named_front_presence_intervals` (front_id, subject_type, subject_id, start_at, end_at, duration_s)
  and `held` (item_id, op_id, reason, resolution); `named_switches` gains `layer_ids` and `is_held`.
- **SQLite analysis views** (DATA_MODEL §6, a public contract: additions only): `v_relation` (type,
  from_name, to_name, effects, since_local, until_local, is_certain), `v_lineage` (member_id,
  member_name, remap_id, effective_local, reads_as_id, reads_as_name, mode), `v_blend_time`
  (day, blend_name, part_name, share_pm, attributed_s), `v_front_presence_interval` (any layer).
  `v_relationship` stays. Readable exports are made on the devices once the account is sealed
  (ENCRYPTION §6.8).

### 11.4 PluralSpec

Paused by the owner (M14.5–M14.10). When it resumes: composites map to `Member.composition: BLEND`
and blend states to spans' `blend_id` (PluralSpec D5); containment to `Subsystem.collective_member_id` (with several containers, D-521, the first by row order plainly and the others under `ext.chorus.contains`);
the rest goes under `ext.chorus.*`: `layer_ids` (PluralSpec keeps one place per front: the first
layer is exported plainly), `primaries`, `lineage`, `relation` (flags and effects), `locks`,
`follow_layers`, `view_rules`. Held items are not exported. Every `ext.chorus.*` use lists a loss
warning on export: "Another app will ignore: several layers for 3 members, 2 remaps, 5 relation
effects."

### 11.5 Fixtures that must agree on Rust, wasm and UniFFI

`fixtures/identity/`, each a JSON file of cases with inputs and expected outputs (reasons
included), run in `chorus-core/tests/fixtures.rs`, through wasm in Node (web vitest) and through
UniFFI in the Android JVM tests against the host DLL (NOTES), like `fixtures/front_system/`. The
server runs the same vectors through `Config` built from SQL rows (`chorus-server/tests/identity.rs`)
and must get the same answers.

| Folder | Slice | Covers |
| --- | --- | --- |
| `contains/` | I1 | the cases of `fixtures/ui_chat_visible.json` and `fixtures/ui_search_subsystems.json` through stage 4 with the same answers; D-110 recursion, never upward, archived parts out; pref/row fallback by HLC; each switch on alone |
| `access/` | I1, I3, I4 | I1 containment kept/speaker/side/profile answers; I1 `identity.fronting_layers` (D-260): absent equals today, a value omitting `front` or `cocon` sets `ident1` while `[front, cocon, present]` and null set no level (§11.1), `[front]` drops a co-conscious member from `fronting`, the `chat_alerts` default and `access`, an explicit `purpose_layers.chat_alerts` still wins, `[front, present]` counts a Present member; I3 lineage and closed_for_us; I4 general effects/exclusions, `see_messages` widening a `members` audience (and `see` never doing so); `access::audience` (D-265): no `members` audience → `Readers::Any`, a stored `[A]` with A ended by a remap → `Readers::Only([])` and the message shows to nobody (never unrestricted), a stored `[]` → `Readers::Only([])` as today, hard in D-098 chats and D-264 space chats (§12.2's s1, and a thread of s1 through its parent's exclusion), soft in internal chats; member audiences never expanded without `see_messages` |
| `held/` | I2, I3, I6 | I2 generic prefix/resolution/Trash fixtures on v1 inputs; `erase` (D-262): a held-then-discarded switch is purged, a once-applied one, a retracted "up to" switch and a lineage-held previously folded switch are refused; a held op once resolved `replaced` with a non-empty winning `by` (its replacement folded) and then discarded is refused; a batch erasing `held:<O>` but not `held:<O>#lineage` is refused; a replacement op has no item and cannot be erased; I3 lineage/late-remap cases; I6 real clash, lock, batch and turn-on cases (§8.2); finality under later corrections |
| `lineage/` | I3 | modes, `past`, swaps, shifts, `until_at` (D-270: Record keeps epoch records after it, Current expires, §4.2's example), reversal, `recorded_as`, epochs, concurrent remaps |
| `remap_preview/` | I3, I4, I6 | I3 gains/losses/dangling/counts/handles and existing Contains/front-level conflicts; I4 adds general effects; I6 adds mixed graph rounds, each only once implemented |
| `tally/` | I3 | merged and split counts, closed polls final |
| `effects/` | I4, I6 | I4 member/group rows, an uncertain row giving the same edges as a certain one (D-261), priority/off, explicit time schedules, one-N paths, reciprocal/exclusive, inseparable/templates; I6 adds blend-state ends |
| `blend/` | I5 | composition at a time, share splits, audience narrow/widen with viewer inputs, policy tighten/loosen, attribution, overlap |
| `presence_v2/` | I6 | `front.change` v3 actions, several primaries, v1 ops on v3 fronts, pools with `layer_ids`; `view_layered` (D-267): a member in two granted layers appears in both, an ungranted layer is absent, `Someone` once per layer, a layer id missing from `front_layer` placed last, `stuck` false until `notifier` sets it, the flat list unchanged; a newly granted layer reaches the layered view only at its silent release (due ≥ acceptance + settle + ceiling delay), a narrowed grant at once, and a layered-only change is not a no-op |
| `locks/` | I6 | the fold with locks, break flags, Replace, Undo, dormant locks |
| `follow_layers/` | I6 | chains, closed cycles, unstable cycles (refused, held, cut), per-layer overrides and Resume |
| `nonstandard/` | I6 | the notes |
| `view/` | I7 | rules, sealed view.active, three values, `on_unknown`, live and locked, explicit device-zone inputs, sentences, built-in rule equal to ui_chat_visible.json |
| `worked/` | each | `r01.json` (§7.9) and `r02.json`–`r06.json` (§12) |

**Device resolver bridge (R2r).** `chorus-wasm` and `chorus-ffi` export one JSON-in / JSON-out
entry point each, both one-line wrappers over `chorus_core::api` (no logic in the bindings):

- `identityResolve(cfg, moment)` (`api::identity_resolve(cfg_json, moment_json)`). `cfg` carries
  **exactly one** of `{config}` (a full `identity::Config`, as fixtures use) or
  `{projection, account}` (a device `model::Projection` and a non-empty account id, read through
  `identity::device_config`); neither, both or a projection without an account is an error. `moment`
  carries `at` (ms, default 0), `presence` (the folded `front_system::System`; missing = empty
  `{layers:{}, fronts:{}}`, and a `front_projection::Current` or other invalid shape is an error),
  `reader` (string or null; devices only), `chats` (`identity::access::Chats`, default empty) and an
  optional `query` object with `channel`, `member`, `speakers`, `listed` and `deviceView`.
  With `deviceView` omitted or false, the resolver returns the ordinary chat and speaking
  decisions. Devices set it to true for their lists and composer (§5.7). An excluded member
  recorded as here hides even an internal chat. Inferred presence alone cannot hide it.
  An excluded member cannot compose even while absent, and a hidden chat closes the composer
  for everyone. A thread inherits exclusions from its ancestors and keeps its own.
  These extra device restrictions leave the server's write policy unchanged.
  A missing `query` or missing result selector
  leaves the corresponding results null; `listed: null` is `"any"`, `[]` is `{"only":[]}`, and an array is
  `{"only":[...]}`. Empty or unknown member ids never grant: `maySpeak` is `false` and
  `profilePosts` is `[]`; missing `channel`/`member` yields null rather than a decision. A chat's
  malformed `listed` fails closed. The answer has exactly the 13 keys `{counted, chatAccess,
  maySpeak, side, profilePosts, audience, listed, shown, hiddenLists, hiddenFronts, dualGroups,
  closedCycles, nextExpiryMs}`, with `counted` unchanged from §1.3's `Counted` JSON.
  Asked with `recorded: [member…]` (D-564) it also says `recordedAllowed`: whether what those members recorded in
  the chat may be changed, by the server's rule for records and with this device's exclusions; false for anybody not ours.
  `listed` is the ordered direct `Counted.edges[listed]` array, each a serialized `Edge` including
  `relation` and `reltype` (empty when absent; no transitive closure or external `others`).
  `dualGroups` is the Dual groups from the same `display_rules` pass as `hiddenLists`/`hiddenFronts`
  (it is skipped from `Counted`'s own JSON). `closedCycles` is `Settle::closed` (or
  `expand::closed_cycles` on an unsettled value). `nextExpiryMs` is
  `identity::timed_bounds(&cfg, at).1`: an integer strictly greater than `at`, or null when it is
  `i64::MAX` (no finite boundary; never the sentinel or infinity). This is own-account device
  display/decision structure only (ids and reasons already in `Config`/`Counted`/`Chats`; no names,
  notes, sealed values, server read or external `others`).
- `relationTemplates(account)` (`api::relation_templates`): a JSON object keyed by the four D-540
  starter template names `contains`, `dual`, `equivalent`, `overseer` (no `duality`), each the
  existing `dualTemplate` shape `{id, patches: [v1, v2]}` built by `identity::template_patches`.
  `dualTemplate` (`api::dual_template`) is unchanged, and `relationTemplates(account).dual`
  deep-equals it.
- `needsForOps(prefix, opsJson, enabledCaps)` (`api::needs_for_ops`, three JSON strings):
  `prefix` and `opsJson` are arrays of `op::Op`, `enabledCaps` an array of exact capability names.
  It chains `prefix` then `ops` into `sync::needs_for(..., enabledCaps)` with the same earlier
  account prefix context the server gives it and returns a sorted array of names. `enabledCaps`
  is the server's explicit welcome acknowledgement (§11.1, SYNC §6.5): `[]` on an older server with
  no acknowledgement answers `[]` and never falls back to `ENABLED_CAPS_FOR_RELEASE`; malformed JSON
  is an error. No `add_need` or numeric level comparison exists at the bridge.

The web and Android wrappers expose the same shapes and semantics; the resolver cases in
`fixtures/identity` run through all three runtimes (§11.5), with DTO-gap, template and
`needsForOps` unit tests in Rust, web and Android.

---

## 12. Worked examples as fixtures

The owner left R02–R06's example blocks blank. Each below is **proposed by the agent; the owner to
confirm**, written so it becomes `fixtures/identity/worked/r0N.json` directly (times are UTC; the
fixtures use milliseconds). R01's own example is §7.9.

### 12.1 R02: a duplicate merged, and one member who becomes two

The worksheet's question: two imported records refer to Ash; separately, Kit later wants to be
represented as Kb and Kc.

- **Members**: Ash (A), Ash from the PluralKit import (A2), Kit (K).
- **Remap R**, `effective_at` 2026-12-01 10:00, `scope: partial`:
  `e1 {from: [A2], to: [A], mode: replaced, past: heirs, counts: merged, handles: keep}`,
  `e2 {from: [K], to: [Kb, Kc], mode: recreated, past: keep, counts: split, handles: keep}`.
- **Before it**: m1 by A2 on 11-20 in the DM with account Y; m2 by K on 11-25, internal; open poll p
  in that DM with votes A "tea" (HLC h1) and A2 "coffee" (h2 > h1); 👍 on Y's message m3 by A and
  by A2; the D-098 chat c1 with Y kept to [K]; an internal chat c2 listing [A2]; A2's claim
  `@ash_pk`. An old phone, offline since 11-30, holds two switches: Replace [K] at 12-01 10:30 and
  Replace [A2] at 10:40.

| Question | Expected |
| --- | --- |
| `lineage(A2, written 11-20, now, Record)` | `[A]` |
| `lineage(K, written 11-25, now, Record)` / `Current` | `[K]` / `[Kb, Kc]` |
| m1, our devices and Y's (Y gets A2's and Ash's cards in that DM) | "Ash", with "recorded as Ash (import)" on inspection |
| m2 | Kit's, unchanged |
| p's tally | before `{tea: 1, coffee: 1}`, voters 2; after `{tea: 0, coffee: 1}`, voters 1 |
| m3's 👍 | 2 → 1 on our devices; 1 on Y's (A2's released selector reads A, and Y's revision has `merged_heirs: [A]` from e1) |
| c1 | kept and speakers `[Kb, Kc]`; the preview warns "Kb and Kc will read and speak in the chat with @y" |
| c2 | lists A (through lineage) |
| The old phone's Replace [K] at 10:30 | held `lineage` (two heirs), for us to place |
| The old phone's Replace [A2] at 10:40 | folds as A, `recorded_as: A2` |
| `@ash_pk` | stays reserved on A2 (D-146) |
| `preview.converging` | `[{heir: A, from: [A2], polls: [{p, merged: {coffee: 1}, split: {tea: 1, coffee: 1}}], reactions: [{m3, "👍", merged: 1, split: 2}], default: merged}]` |

For the external rows, explicitly share R to Y and both source/heir cards; before Y's release,
m1 still shows A2 and p/m3 remain 2. After the release the table's external results apply. With
R's default private visibility, Y keeps A2 and the two recorded votes/reactions. Our two old-phone
rows assume no unseen competing presence op or lock beyond R: [K] is held as
`held:<op>#lineage` for two heirs (a clash as well would add a separate `late` item on the same
card); [A2] maps uniquely. Reversing R returns our m1 to A2 and our open-poll tally to two votes; Y's matching
selector and count view revert only at its next identity release. Original ballot/op ids stay.
Derivation: m1's `Record` is `[A]`, `recorded_as=A2`; m2's is `[K]`, provenance unchanged. Both
poll rows are active ballots and reach merged token A, hence one component with h2's coffee (had
A2 withdrawn its vote before the remap, only A's tea would remain, `{tea: 1}`, voters 1); for Y
the policy comes from e1 alone, the only released mapping, and gives the same; K's pre-remap records do
not link to Kb/Kc. If both converging entries instead used `past: keep`, their earlier distinct
votes would remain separate. A→B→C also retains `recorded_as=A`, as §4.2's fold shows.

### 12.2 R03: a duality, an equivalent, an overseer

- **Members** Sol, Luna, Lune, Dawn. **Rows**: D1 Duality (Sol, Luna); E1 Equivalent (Luna, Lune);
  O1 Overseer from Dawn to Luna. Templates as §5.4.
- **Chats**: p1 internal, lists [Luna]; d1 a D-098 chat kept to [Luna]; p2 internal, lists [Sol,
  Luna], `chat_exclude:p2` = [Lune].

| Here | p1 | d1 (shown / speakers) | p2 | Shown in `fronts` | Why, in short |
| --- | --- | --- | --- | --- | --- |
| Sol | shown | shown / Luna, Sol, Lune | shown | Sol | Duality see and act; Lune through Equivalent |
| Lune | shown | shown / Luna, Sol, Lune | **hidden** | Lune | `Excluded{p2, Lune}` |
| Luna | shown | shown / Luna, Sol, Lune | **hidden** | Luna | `Excluded{p2, Lune, via: Luna}` (inseparable) |
| Dawn | shown | shown / Dawn may **not** speak (the server refuses) | shown | Dawn | Overseer: see only; Luna's profile lists "Overseer: Dawn" to the row's audience (default only us) |
| Sol and Luna, Luna primary | shown | shown / Luna, Sol, Lune | **hidden** | Luna only (Sol hidden: `one_shown`, pick = first primary) | after D1 is shared with both ends visible and the revision is released: follower sees Luna at reveal, directory keeps lead Sol; with private D1 both remain eligible externally |

Never inferred: excluding Sol from p2 would hide nothing while only Luna is here (a Duality is not
inseparable); Sol and Lune are not a duality and may show together.

E1 also sets `present` both ways for every purpose (D-263). With only Lune here: `@front` reaches
Lune then Luna, the default speaker pool is [Lune, Luna] (Lune stays first and primary, Luna is
never primary), a read marks both, and Luna's "only while fronting" alerts ring. The table's chat
answers do not change: p1 and d1 already showed through `see`, and p2 stays hidden because
exclusions match recorded `here` (§5.7), where Lune is. Sol and Dawn gain nothing: Duality and
Overseer set no `present`, and a path may use only one non-transitive edge.

p2 is internal, so its exclusion is soft: our lists hide it, the server refuses nothing. Add s1,
a chat in a shared space with account Y listing nobody, and `chat_exclude:s1` = [Lune] (D-264):
the server always refuses our `message.send` as Lune or Luna in s1 (`forbidden`; Luna through
`inseparable`), and while Lune or Luna is here it sends us no notification for s1 and hides it from our
search. Sol may still send there; Y's view of s1 and its notifications are unchanged. With only
Sol here s1 shows and notifies as today.

Message audiences (D-265): a message in p1 kept to [Luna] (`members` audience) shows only while
Luna is in the front or co-conscious. No template sets `see_messages`, and neither `see` nor
`present` widens an audience, so Lune and Dawn read p1 but not that message. With
`see_messages: forward` written on O1,
it also shows while Dawn is in the front or co-conscious, and Message info says "Dawn reads
messages kept to Luna (Overseer)"; it would reach Lune only through a `see_messages` path, which
E1 does not give.

Derivation: D1 contributes one non-transitive edge each way; E1 contributes transitive Luna↔Lune.
Dawn→Luna (one N) may reach Lune (T) but cannot chain through D1 (a second N), so Dawn sees p1
and cannot act. Exclusions [Lune] close under E1 to {Lune,Luna}, never Sol. For suppression the
only on-pair is Sol–Luna; E1's off wins only Luna–Lune. With all three present and Luna primary,
Sol is hidden and Luna/Lune remain shown. A higher Sol–Luna off would keep both. Expanded
exclusive rows A–B, B–C, C–D in creation order keep A–B and C–D; a shared part in two Contains
groups claims neither group's member key and does not set either containment aside.

### 12.3 R04: a blend that is its own member

- **X** "Ember-glow", `composition {form: member, parts: [{Moss, share_pm: 600}, {Wren, share_pm:
  400}], audience: narrow, alerts: tighten, on_overlap: ask}` (chosen; a new blend defaults to
  widen and loosen, D-269, the last row); X's own `visibility` followers,
  `notify_policy.announce` everyone.
- **Moss**: visibility followers, announce everyone. **Wren**: visibility `buckets [close]`, announce
  `buckets [close]`, `extra_delay_range` 600–1200 s.
- **Followers**: F1 in bucket close, F2 in none; default ceiling.

| Question | Expected |
| --- | --- |
| Who may open X's profile | after identity release F1 yes, F2 no; before release a new X is absent |
| X's effective policy | announce `buckets [close]`, `announce_leaving` false, extra delay 600–1200 s |
| Switch X in at 14:00 with Moss in Fronting | "Take Moss out?"; Take out writes a remove of Moss and an add of X in one transaction |
| What F1 learns | "Ember-glow is fronting" at the reveal, due ≥ settle + ceiling delay + 600 s; nothing about Moss or Wren |
| What F2 learns | nothing (X isn't announced to F2; Moss's leaving isn't announced by default) |
| X in front 14:00–16:00 | recorded: X 120 min; attributed: Moss 72, Wren 48 |
| Same, but Keep both | attributed: Moss 120 (counted once), Wren 48 |
| With the defaults `alerts: loosen`, `audience: widen` (D-269) | announce everyone, no extra delay in new policy; F2 may open X's profile only after its new fact release, and hears a switch ping only if an eligible switch reveal survives; a widening alone is silent |

The delay lower bounds above also include server acceptance and previously pending floors.
The widen/loosen edit cannot shorten an already queued reveal. Once opened, F1/F2 see only X's
own shared fields. The 120-minute attribution is 120×600/1000=72 and 120×400/1000=48; keeping
Moss present replaces Moss's inferred share with 120, leaving Wren's 48. Nested check:
X=(Y 500, A 500), Y=(B 500,C 500), X and Y present for 120 minutes gives A=60, B=C=60,
Y=120, X=120; the X→Y path stops because Y has its own root, so B/C do not become 90 minutes.

### 12.4 R05: a subsystem inside a subsystem

- **Garden** (a member) contains group Garden {Moss, Wren}; **Wren** contains group {Pip}.
- **Chats**: dg, a D-098 chat with account Y kept to [Garden]; iw, internal, lists [Wren]; iq,
  internal, lists [Pip].

| Question | Today's defaults | With Garden's "Chats of everyone inside come with Garden" on |
| --- | --- | --- |
| dg kept and speakers | Garden, Moss, Wren, Pip (D-110) | same |
| iw while only Garden is here | hidden | shown (`Edge{Garden contains, see, Garden→Wren}`) |
| iq while only Garden is here | hidden | hidden: Wren's own switch is off, so no path Garden → Pip |
| Bubbles when Garden speaks | Moss, Wren, Pip on our side | same |
| Garden's profile, our devices | posts by Garden, Moss, Wren (direct members only, D-441) | same |
| Garden's profile, friend F who may open it | Garden's own posts (D-452) | same |
| Moss's status line "low spoons" | beside Moss's name on member rows and the front card | same |

In Advanced, Pip containing a group with Garden in it shows "closed cycle" and everything above
still settles.

Derivation: default back edges Pip→Wren→Garden confer dg access/acting and bubble side, while
posts forward is direct 1-level on own devices (Garden→Moss, Wren; D-441, D-452). Enabling Garden's forward see adds Garden→Wren, not
Wren→Pip, so iq remains hidden. Pip may also join a second subsystem group without either
Contains row losing exclusivity: rows claim the subsystem member and group, not expanded Pip.
If a separate `present[access]` back effect is enabled, inferred parts become inclusion seeds;
they still do not trigger recorded-presence exclusions while absent themselves (§5.7).

### 12.5 R06: show a chat while A or an equivalent is aware, except reading as B

The worksheet's example. Chat q, internal, lists nobody (so stage 4 always allows it). Layer `aware`.
Rules on `chat_list`, top to bottom:

1. "Not as B": `{all: [{item: {is: q}}, {reading_as: {member: B}}]}` → `hide`, `on_unknown: tighten`.
2. "A is aware": `{all: [{item: {is: q}}, {present: {who: {member: A}, layers: [aware]}}]}` → `show`.
3. "A's equivalent is aware": `{all: [{item: {is: q}}, {present: {who: {related: {to: {member: A},
   type: equivalent}}, layers: [aware]}}]}` → `show`, `on_unknown: loosen`.
4. "Otherwise not": `{item: {is: q}}` → `hide`.

| Situation | q | Sentence |
| --- | --- | --- |
| A in Aware | shown | "Shown by ‘A is aware’: A is in Aware." |
| A′ (equivalent of A) in Aware | shown | "Shown by ‘A's equivalent is aware’: A′ is in Aware and is equivalent to A." |
| Reading as B, A in Aware | hidden | "Hidden by ‘Not as B’: you're reading as B. ‘A is aware’ would show it, but ‘Not as B’ comes first." |
| Nobody in Aware | hidden | "Hidden by ‘Otherwise not’." |
| Rule 3's relation type was deleted, not reading as B | shown by rule 3's loosen fallback even if A′'s presence cannot be established | "‘A's equivalent is aware’ couldn't check the relation, so it shows the chat (set to loosen)." |

It merely hides: search still finds q, Read as changes no access, and the same rules over a D-098
chat kept to C could never show it while C isn't here.

Derivation: rule 1 still wins when reading as B; otherwise a true rule 2 wins, then rule 3's
unknown is a match for `show` with loosen, before rule 4. All inputs are explicit device context;
none changes another account's released revision. Relationship time tests instead require
§1.2's account schedule, not this device context.

---

## 13. Slices

Each slice: fixtures first, then core, server, Android, web, its privacy_audit cases, an emulator
and browser check on an isolated demo, the gate with `--android`; deploying waits for the owner
(D-163). Android before web in every slice (interview), except the remap and dual screens: web and Android
together (D-520).

| Slice | Exact scope | Done when |
| --- | --- | --- |
| **I1** Resolver skeleton with containment | core stages 1 (identity only), 2 (existing front system and access pool), 3 (Contains only), 4 (chats, speakers, side, posts); KindSpec.v and stable ids; Contains type/row patches, pref-source migration and dual writes; per-subsystem switches; status line and profile posts; minimal identN/seal1 gate, needs and rejection recovery **before** any ident1 write (non-default overrides, Contains rows beyond the legacy link); identity_relations migration; projection version bump | contains/ and the containment-only access/ cases pass on Rust/wasm/UniFFI; existing chat/search/blob subsystem cases unchanged; two migrating devices plus a newer old-device pref, explicit unlink and equal-clock cases converge; a47–a49 and a50's minimal-gate cases; I1 bench; no general relation, remap, blend or v2-presence prerequisite |
| **I2** Held framework and list | account-prefix ingest ledger and checkpoints, generic held-item/resolution fold, front_held, review_resolve v2, per-device append-guard metadata; Waiting for you and restorable Trash | existing v1 control/presence inputs with an explicit test turn-on watermark exercise the pure ledger; resolution-before-target arrival defers to complete prefix; LWW, discard/hold/replaced and persisted recovery pass; a50; no real I3/I6 kinds required, no production late-switch turn-on yet |
| **I3** Remap | create/reverse, stage 1, preview and export prompt, companion manifest, maintainer and derived closure notice; dated selectors, release journal (per viewer, and per space for space status and cards) and per-viewer tally partition with `merged_heirs`; old-id and late-remap holds once I2 exists (§4.11), unretract restore; the selector plain and server-derived until E4 (D-520, §4.8), step 1 building I3 as slices I3a–I3e (§13.1); identity_remap migration | lineage/, tally/, remap_preview/ and worked/r02.json; a52/a53/a56 for lineage; shuffled prefix/reversal/replacement and offline v1 old-id switches converge; full 500-member preview ≤ 300 ms. Preview conflicts/rounds cover only remaps, Contains and existing front-level following; general relations and layer-round traces are empty until their slices extend them |
| **I4** Relations with effects | general member/group ends, editors and templates, conditions over explicit member/group presence plus account time_rules, time bounds, priority, uncertainty, semantic changes, Journal announcements, exclusions, terminating one_shown pass; extends I3 release journal to relations; identity_time_rules migration | effects/, general access/, worked/r03.json; a54/a55/a56; same server/core access under random rows; 300-row bench; inactive/hidden-end, hidden-condition and priority-off suppression cases, per viewer and surface; state ends not offered, emitted or evaluated until I6 supplies blend-state presence |
| **I5** Blends | dated compositions on members/states, members and presets, state definitions only; overlap prompt, audience/policy release, nested attributed time and composer rule; identity_composition migration | blend/, worked/r04.json, a57/a58; pending and no-pending widen/reverse cases; directly present nested composite attributes once. Blend-state switching and relation ends still deferred to I6 |
| **I6** Several layers, locks, following, late holds and widget | full `front.change` v3, lock/stuck, per-layer links/Resume and mixed graph, canonical assembly and baseline copies, v3 blend-state switching and state relation ends; real clash test from T, any-layer time, wording, annotations and front widget (idle commit, D-266); the layered follower view (D-267); identity-aware incremental projection; identity_layers migration | presence_v2/, locks/, follow_layers/, held/, nonstandard/, state-end effects/ and worked/r01.json; extend I3 preview with general effects and mixed rounds; a51/a59–a61 and prior release tests; v1 512-history bridge unchanged; 10,000-switch budgets within 10% of baseline; actual end-to-end ingestion/switch budgets hold; widget redraw ≤ 150 ms on Samsung |
| **I7** Views | rule/delete/restore, sealed pref view.active, editor and evaluator for all five targets, builtin hide_private, explanations and local pause; identity_views migration | view/, worked/r06.json; chat-visible fixtures through stage 4 plus builtin; a62; 20 rules over 500 members ≤ 16 ms |

**Encryption prerequisite (D-520, D-539).** I0/I0b are design only. Originally every
runtime/content-writing part of I1–I7 waited for E3's account-private sealing and E2's `seal1`
recovery (D-203). By owner direction (**D-520** for step 1; **D-539** for step 2, 2026-12-14),
step 1 (§13.1) and step 2 (§13.2 — all 23 slices unblocked) ship ahead of E3 and E4 because they
store **no new sealed-only content kind**: all new step-2 fields are structurally plain even after
E3 (§3.2), and names, notes and Journal announcements reuse existing v1 fields sealed later by
E3/E6. `remap.create.note`, front `annotation`s (I6), `view.rule` (I7) and sealed E4 `card.set`
selectors still wait for E3/E4. No slice's acceptance gate relies on a later I slice.
Each projection version is taken from the version present when implementing, not a promised 10.

**Incremental budgets.** The I1 release bench (`identity::tests::resolve_500_members`, ignored like
FRONTS' benches) uses 500 members, 60 Contains rows nested six deep, three existing named fronts
with eight configured layers, and 400 chats. No general relation or per-layer-follow feature is
needed. I4 adds 300 general relation rows; I5 adds nested compositions; I6 adds v2 multilayer
presence, locks, mixed following and batch-clash cases to that same bench. Measure 400 channel
queries after a switch, not 400 account resolves. Full cold resolve ≤ 10 ms, warm presence-only
resolve ≤ 2 ms, warm may_speak ≤ 0.2 ms, wasm ≤ 3× native. A warm presence-only resolve
reuses stage 3's config-derived half (eligible rows, `one_shown` rules, edge graphs, closed
cycles) through `identity::resolve_reusing` and a caller-held `expand::GraphCache`. The cache is
keyed on the caller's config revision, the release's enabled capabilities and
`identity::timed_bounds`'s window, and has no global state (R2a1 r3). These targets do not replace SPEC §9:
server ingestion ≥ 2000 ops/s, local send ≤ 50 ms, cross-device switch ≤ 1 s p95, widget ≤ 150 ms,
member search ≤ 16 ms, opening script ≤ 300 KB gz and async wasm ≤ 640 KB gz (D-524, D-542). Include ledger and
release-journal updates in the end-to-end measurements. Prefix replay uses checkpoints indexed
by seq and per-device high watermarks; history corrections may rebuild affected suffixes, while
normal hot paths may not refold the account per channel. If a required budget fails, optimize
before shipping the slice; no measurement or performance waiver is claimed by this design.

**Where every new control goes** (DESIGN.md §6; when unsure, Advanced):

| Control | Where | Basic or Advanced |
| --- | --- | --- |
| Status line beside names; a subsystem's profile listing its parts' posts | display, no control | — |
| Per-subsystem switches | subsystem sheet, under "More" | Advanced |
| Extending Basic name-only relationship types (name, symmetric/inverse, colour, icon; Delete disabled while in use; D-534) | Profile › Relationships › Types; Members › Relationships | Basic |
| Relationship type flags, effects, priority, starter templates and situational plain-sentence preview; a row's conditions, time bounds, uncertainty, overrides and technical/semantic save (D-534, D-535) | Type editor › "Effects and rules" (hidden unless Advanced is on); Members › Advanced › Relationships; a row's "More" | Advanced |
| Adding a relationship of a type on a profile | Profile › Relationships (exists) | Basic, as today; its effects shown read-only with a link to Advanced |
| Chat exclusions | Chat info › Advanced | Advanced |
| Remap | Members › Advanced › Remap | Advanced |
| Making a member a blend; blend states and presets | member editor › Advanced; Fronts › States | Advanced |
| "Take Moss out?" | switch sheet, when it happens | a question, seen in Basic |
| Several layers, "Also primary", annotations | member sheet in the switch sheet, under "More" | Advanced |
| Lock and frontstuck | switch sheet rows, once Advanced › Switching › "Front locks" is on | Advanced |
| Break front locks / Break frontstuck | Switch menu, only while a lock or stuck mark exists | contextual (seen in Basic when present) |
| Layer following | Fronts › Layers & display | Advanced |
| Waiting for you (held changes) | Fronting › History, with a badge | Basic (a notice, only when non-empty) |
| Hold late offline switches | Advanced › Switching (replaces the review window once on) | Advanced |
| Iteration limit | Advanced › Identity | Advanced |
| View rules | Advanced › Views | Advanced |
| Front widget cycling | widget configuration | Advanced |
| Idle time before a widget change is saved (D-266) | widget configuration, beside cycling | Advanced |
| What counts as fronting (D-260) | Settings › Advanced, for systems | Advanced |
| Per-subsystem switches (§5.6) | subsystem sheet › Advanced › More | Advanced |
| Temporary maintainer (§4.5) | the remap sheet, beside a change whose lineage ended | contextual |
| Delete forever, for a held change never applied (D-262) | its card in Waiting for you and in Trash, confirmed | contextual |
| `see_messages` on a relation (D-265) | the relation editor, as its own switch with its warning | Advanced |
| Attributed time | Insights › Advanced | Advanced |
| Making a dual; its "Usually shown" and shared subsystem (D-522) | Profile › Relationships › Add › Dual; the dual sheet | Basic, as adding a relationship today; effects read-only |
| Sharing a subsystem group another member contains (D-521) | subsystem sheet › Existing | Basic |

### 13.1 Step 1 and step 2 (D-521)

**Step 1** records remaps and duals accurately: dated (a date in the past allowed), previewed, shown
correctly in history and lists, on web and Android together (D-520). **Step 2** makes remaps, duals and
subsystems change who sees and speaks (D-523). Step 1's slices, each one writer round (briefs and the plan
in the orchestrator's scratch, `identity-step1-plan.md`):

| Slice | What | Sections | Parallel with |
| --- | --- | --- | --- |
| **C1** Shared subsystem groups | Contains `exclusive: "from"` in core; every one-container site on web and Android (§5.6's list); "Shared with Foxglove" linking | §3.6, §5.3, §5.6 | I3a, I3p, D1a |
| **I3a** Remap records | `remap.create` / `remap.reverse` kinds and validation, server ingest checks, projection, migration 0042, `Config.lineage` from rows, `ident2` | §3.2, §3.3, §4.1, §4.2, §4.7, §4.11, §11.1 | C1, I3p, D1a |
| **I3p** Remap preview and readers | core `remap::preview` (step 1 subset), lineage and preview through wasm and UniFFI, fixtures | §4.2, §4.6, §4.11 | C1, I3a, D1a |
| **I3b** / **I3c** Remap sheet, web / Android | Members › Advanced › Remap: scope (full, partial, or local inside a subsystem), entries and modes, effective date (past allowed), until, `past` and handles per entry, preview, export prompt, confirm, the remap list with Reverse | §4.1, §4.6, §4.7, §4.11 | each other, D1b, D1c |
| **I3d** / **I3e** Lineage in history and lists, web / Android | Record reading for message, post and switch authorship with "recorded as"; member list and profile lineage lines; dormant, unknown and ended markers | §4.2, §4.4 (Record rows), §4.11 | each other, I3f |
| **I3f** Access through lineage (step 2, D-523) | Current reading for chat lists, D-098 speakers and pings (server), `CurrentView`, sticky speakers, notify fallback; "no longer present" for ended members | §4.4 (Current rows), §4.5 | I3d, I3e |
| **D1a** Relations v2 and the Dual template | `KindSpec.v`, `reltype.set` / `relationship.set` v2 (flags, effects, ends, time, priority, overrides; no conditions), migration 0043, the Dual template, §1.6's pass for `fronts` and `lists`, the acting set | §1.6, §3.1, §3.2, §5.4.1 | C1, I3a, I3p |
| **D1b** / **D1c** Duals, web / Android | add a group of alternates (D-523), the dual sheet (usually shown, shares subsystem, effects coming later), lists and the front card with one shown, the "⇄" control | §5.4.1 | each other, I3b, I3c |

Order: wave 1 C1 ∥ I3a ∥ I3p ∥ D1a; wave 2 I3b ∥ I3c (after I3a, I3p) ∥ D1b ∥ D1c (after C1, D1a);
wave 3 I3d ∥ I3e (after I3a, I3p). I3f follows in step 2 (D-523). Wave 1's shared merge points: `op.rs`'s kind table,
`PROJECTION_VERSION` (one bump per merged slice), DATA_MODEL's catalogue.

**The acting set.** One function in core, `identity::acting(type) -> Acting`, answers which of a
type's effects act in this build. `expand::live_rows` is its only caller, and a source scan (D-443)
fails if other code filters relation rows by type for effects. Step 1: Contains acts with every
effect (I1's behaviour); every other type acts only with `one_shown` in the `fronts` and `lists`
scopes, on devices. Step 2 widens it slice by slice. The server's loader keeps loading no
non-Contains row until step 2 (`access/identity.rs`'s source table says so).

**Left for step 2:** see **§13.2** (after the **I3f** access-through-lineage bridge lands).

Text the owner sees, fixed here (each brief lists the rest):

- Remap preview, a past date: "<n> switches after <date> name Wren." Choices: "Read them as Ember"
  and "Move them to Trash".
- Remap preview, companion archive: "Friends who can see Wren will see Wren archived as soon as you
  confirm."
- Remap preview, step 1: "Friends keep seeing the names as they were recorded."
- History: "recorded as Wren"; an old device's write: "recorded as Wren before the remap reached
  this device".
- Dual sheet (step 1 only; replaced in step 2, §13.2): "Coming in a later update: Foxglove and San
  Tiago share chats, speak in each other's chats, and count as each other for @front, reads and
  alerts."
- Subsystem sheet: "Shared with Foxglove".

### 13.2 Step 2: custom relationships, effects, holds and release (D-533 to D-540)

Custom relationships are the universal abstraction for parts; Duals and subsystems are templates
over one engine (D-533). Step 2 starts after the **I3f** access-through-lineage bridge lands (**all
23 slices unblocked** ahead of E3/E4 under **D-539**). The authoritative 23-slice / 7-wave table
(each slice = 1 writer round, with invariant, owning function, named test, merge sequencing, and
reader matrices), D-443 choke points and staged scans, the `identity::preview::impact` contract,
exact owner-facing copy (web and Android), and the wasm budget baseline live in
**[IDENTITY_STEP2.md](IDENTITY_STEP2.md)**.

**Waves (23 single-round slices across 7 waves — all unblocked under D-539):**
- **Wave 1** (after I3f): `R2a1` (core engine fixes, provenance, `needs_for`, v3 `"inherit"`) ∥ `I2a1` (core held ledger & event-version dispatch).
- **Wave 2:** `R2a2` (server loader, positive legacy equivalence, `ident4` backfill) ∥ `R2b` (conditions & `time_rules` schema/evaluator).
- **Wave 3:** `R2r` (wasm/FFI `identityResolve` incl. `nextExpiryMs` + wasm size check) ∥ `R2f1` (core external `one_shown` & release planner) ∥ `I2a2a` (server held projection, lineage filters, `heldItems`/`canEraseHeld` bindings).
- **Wave 4:** `R2p` (`explain` & `preview::impact`) ∥ `R2f2a` (`identity_release` persistence & worker) ∥ `R2c` (chat exclusions) ∥ `I3m` (maintainer, `ident4m`).
- **Wave 5:** `R2f2b` (external readers, a48/a54/a56 & strict scan) ∥ `S1a` (per-subsystem switches, `ident1`) ∥ `I2a2b` (companion manifest staging, legacy outbox replay, discard choices, a51–a53) ∥ `I2a2c` (scoped D-262 never-applied erase, indivisible admission & D-463 replica invalidation).
- **Wave 6:** `R2d1` ∥ `R2e1` (Web / Android acting effects, Dual summary via `R2p`, `time_rules` renewal, state `CAP_IDENT4`) ∥ `I2b` ∥ `I2c` (Web / Android held UI, state `CAP_IDENT3`).
- **Wave 7:** `R2d2a` ∥ `R2d2b` ∥ `R2e2a` ∥ `R2e2b` (Web / Android Type editors & Row "More" editors).

**Deploy pairings (exact-name frozen capabilities per D-536, atomic per-release activation & backfill; matches `IDENTITY_STEP2.md` §3):**
1. **Deploy #1 (`ident4`):** Server `R2a1` + `R2a2` + `R2b` + `R2c` + `R2f1` + `R2f2a` + `R2f2b` + bindings `R2r` + `R2p` **together with** Web `R2d1` and Android `R2e1` (both stating `CAP_IDENT4` and running `time_rules` maintenance). Editors (`R2d2a`, `R2d2b`, `R2e2a`, `R2e2b`) ride with Deploy #1 or follow with no capability change.
2. **Deploy #2 (`ident1`):** `S1a` server + Web + Android stating `CAP_IDENT1` together. Goes out with #4 (D-562), after #3.
3. **Deploy #3 (`ident3`):** Server `I2a1` + `I2a2a` + `I2a2b` + `I2a2c` **together with** Web `I2b` and Android `I2c` stating `CAP_IDENT3`.
4. **Deploy #4 (`ident4m`):** `I3m` server + Web + Android stating `CAP_IDENT4M` together (or bundled into Deploy #1).

**Left for after step 2:** the later half of **I3x** (the first version shares simple names and is built, D-565 to
D-567; plain dated selectors and external closure notices, §4.8, §10.2, are not), **I3g**'s poll half (merged
tallies, §4.9, D-199; reactions are built, D-564), **I5** (blends), **I6** (multi-layer fronts as
`front.change` v3, locks, frontstuck, layer following, `identity.hold_late`, blend-state relation
ends, widget cycling, layered follower views D-267), **I7** (view conditions), and
**`remap.create.note`** (waits for E3).

---

## 14. Decisions to record

Ready to paste into `docs/DECISIONS.md` after D-179 (D-180 to D-195 were reserved for this phase;
I0b adds D-196 to D-203; I0c adds D-204 onward). Revised 2026-11-15 by GPT-6.1-sol; 4c7f4df is folded in;
revised again 2026-11-16 by claude-opus-5.5 after the second review.
"Owner, R0x" marks what the owner chose; "the agent's proposal, for the owner to confirm" marks
what the agent chose. D-163 lets the work proceed on these until the owner says otherwise.
These rows are now in DECISIONS.md; the owner's D-260 to D-270 (2026-11-17, recorded there)
amend D-180, D-184, D-186, D-188, D-189, D-190, D-191, D-193 and D-203, and the copies below name the
amendment where it applies. Where a copy and D-260 to D-270 disagree, D-260 to D-270 win.

| ID | Decision | Source |
| --- | --- | --- |
| D-180 | **One identity resolver in core (2026-11-15; I0; `docs/IDENTITY.md` §1, §2).** `chorus_core::identity` answers "who counts as whom, where, when" in five pure stages: lineage, presence, expansion, access, views. The server runs stages 1–4 natively from plain structure (cached in `identity_cache`); devices run all five through wasm and UniFFI; stage 5 never runs on the server. Effects are a fixed vocabulary (`see`, `act`, `inseparable`, `one_shown`, `side`, `shown`, `present`, `listed`, `posts`, and D-265's `see_messages`), each defined by the surfaces it changes; message-level member audiences, follower views and switch notifications keep recorded presence. Every result carries reasons, turned into sentences on devices. Private chats read a new D-085 purpose, `access`, defaulting to Fronting and Co-conscious as today (with D-260, to the account's fronting layers, whose default is those two). The consumer map in IDENTITY §2 moves every current call site (`perms::kept_to`/`private_chat`, `search_view::CurrentView`, the clients' subsystem expanders, `chat.hide_private`, purpose pools) onto it with byte-identical results for accounts with no new record (I1's only visible additions are D-183's). R08's privacy rules travel with every slice (IDENTITY §10). *The agent's proposal, for the owner to confirm*, implementing plan §4.1 and the owner's "relations hard, views soft" (R03, R06). | Owner (R03, R06, R08); claude-opus-5.5 (I0) |
| D-181 | **The bounded fixed point (2026-11-15; IDENTITY §1.6).** Only layer following iterates, with simultaneous reads in one mixed front/layer graph (so map order cannot matter) up to an account limit, `identity.limit`, default 8, 1–32 (owner, R01, R02, R05). Stable means a round equals the one before; a settled follow cycle is a "closed cycle". Monotone closures (containment, `see`, `act`…) always settle at any depth and take no limit (D-012). A write that would not settle is refused on the device with each round shown (owner). Two offline writes that together don't settle: the later **by `seq`** is held, using the complete account-prefix ingest ledger (field winners remain LWW), so every replica decides alike and the original verdict is final (amends plan §4.1's "by HLC"). The resolver always returns a usable state: held ops are absent, and anything still unsettled falls back to cutting the latest follow link (as front cycles are cut today) until the remaining dependency graph settles; unavailable/cut recovery entries supply no purpose candidates. `one_shown` is a finite priority-resolved pair suppression pass with no unhide or iteration budget. *Mechanics are the agent's proposal.* | Owner (R01, R02, R05); claude-opus-5.5 (I0) |
| D-182 | **Containment is a built-in relation; subsystems keep today's behaviour (2026-11-15; IDENTITY §5.6; owner, R05).** A subsystem member is the `from` of a Contains row (template type with a stable id) whose `to` is its subsystem group; who is inside stays group membership. The `member_subsystem:` pref is migrated by a written op, never deleted, and mirrored by new clients; migration rows remain pref-backed materializations with source-op provenance and no new link clock. Explicit ends/delete/restore edits compete with the pref by canonical write key, so an older device's later edit still counts. Per-subsystem switches are effect overrides on the row; their defaults equal today exactly: messages by anyone inside sit on our side (D-102, D-103) and a chat with the subsystem is everyone's inside (D-110) are on; "parts' chats come with it", the subsystem speaking in its parts' chats, parts shown as fronting with it and parts counting for its speakers, mentions, reads and alerts are off. Containment cycles settle and show as "closed cycle" in Advanced; Basic flows keep D-092's refusal. **Supersedes** D-092's note that UI6 slice 3 moves the link into a group field. SYNC §5.3's `parent_id` cycle guard stays (plan §4.4's "replaced by the bounded iteration" is withdrawn). *Representation and switch list are the agent's proposal.* | Owner (R05); claude-opus-5.5 (I0) |
| D-183 | **A subsystem's profile lists its parts' posts; the status line is the member state note (2026-11-15; IDENTITY §5.9).** A subsystem member's Journal tab lists its own posts and those of everyone inside, recursively (Contains `posts` on, owner R05); another account sees a part's post there only if it may read the post and the Contains row's audience (default only us) reaches it with every end visible. The R05 status line is the existing member state note (D-122, D-138, D-159), one line beside the name on member rows, the front card, the switcher and the profile header; no new record (the agent's reading, kept). *Amended by D-441 (owner, 2026-11-22: direct active members only, one level down) and D-452 (owner, 2026-11-22: own devices only; other accounts see only the subsystem's own readable posts).* | Owner (R05); claude-opus-5.5 (I0) |
| D-184 | **Held changes replace D-037's review window (2026-11-15; IDENTITY §8; owner, R01; amends D-037).** For an account past its turn-on (its first `ident6` op, or "Hold late offline switches"), a late offline presence change is held only when it clashes: another device's change recorded meanwhile (`seen_seq` < its `seq` < the late one's) comes before it in human time and overlaps a subject/layer edit or either is a Replace; an earlier offline edit is also held if its effect survives an unseen change at that change's post-state or the prefix frontier. An unseen active lock is a clash regardless of HLC/human time without the corresponding break flag. Otherwise it merges by real time as now. Also held: what a lock kept out, config that wouldn't settle, front records naming a member with no single heir, late or concurrent remaps. Held ops stay in the log as applied ops, out of every timeline and follower surface, listed in "Waiting for you", and resolved by `front.review_resolve` v2 (`held:` ids; apply, discard, hold, replaced, and D-262's erase for ops never applied, §8.7): apply all, some devices', or discard (confirmed); discarded items go to Trash and can be put back. Applied ones reach followers like late arrivals, using the original targets' time, timezone and silent/extra-delay constraints; space timing stays acceptance-based. Locked applies are per key; unsettled applies are prefix-rechecked or replaced; ended lineage can be placed as any active own member or explicitly dropped. Before the turn-on, review cards are computed as today. *The exact test and the turn-on are the agent's proposal.* | Owner (R01, R09); claude-opus-5.5 (I0) |
| D-185 | **The identity version gate (2026-11-15; IDENTITY §11.1–§11.2; owner, R09; shares D-178's mechanism).** `hello.caps` carries `identN`, cumulative, levels 1–6, with the minimal gate and persisted-rejection recovery in I1 before its first non-default override; `account.needs` holds the highest level the account has used. A device below it keeps receiving (new ops are opaque to old cores, so nothing is withheld) but every push except read marks and its own device prefs is refused `upgrade_required`; only retained upgrade_required rejections are relisted after welcome proves both required capabilities, and the outbox is pushed unchanged once updated. The migration of `member_subsystem:` and view rules set no level; default Duality/Equivalent/Overseer effects and exclusions require ident4, not a template exemption. *Amended by D-536 (2026-12-14): exact-name capability sets (`needs ⊆ caps`, matching `sync::gates_met`), not cumulative single-highest level; capability names and op kind payload versions `v` are frozen at first client release.* | Owner (R09); claude-opus-5.5 (I0) |
| D-186 | **Remaps and lineage (2026-11-15; IDENTITY §4; owner, R02, R09).** `remap.create` (immutable) and `remap.reverse` (LWW) in the account scope. Entries map `from` onto `to` in a mode (dormant, recreated, replaced, shared, unknown, ended) with a fixed heir rule, a `past` choice (keep, heirs, both) for earlier records, merged or split counts per converging group (owner, interview) and a handles choice. Lineage composes remaps in (`effective_at`, HLC, id) order; the entries of one remap substitute at once, so swaps are permutations and nothing needs a fixed point; the bounded iteration runs as the whole resolver inside `remap::preview`, which the remap screen is built from after asking for a full export. Reversal reverses the mapping only; everything written since stays (owner). Concurrent remaps that touch the same members, and a remap arriving after switches recorded meanwhile name its members, are held; applying the latter is the owner's "full temporal reconcile", "apply up to the remap" sets the later switches aside in Trash. An updated old device's front record with one heir folds as the heir, marked "recorded as"; with none or several it is held; messages, reactions and votes are never held. Provenance is the original stored id after the full fold; until_at bounds query time for Current, while Record keeps the mapping for records written within the bounded epoch (D-270, owner). Apply-up-to writes retracts, restored by unretract; companion manifests stage ordinary side effects without rewriting them. *Mechanics are the agent's proposal.* | Owner (R02, R09); claude-opus-5.5 (I0) |
| D-187 | **What reads through a remap (2026-11-15; IDENTITY §4.4–§4.9).** Chat lists, exclusions, relation ends, composition parts, group effects, member lists, sticky speakers, notification rules (as a fallback) and single-heir post alerts read through lineage (mapping confers access, with a warning); authorship, mentions, reactions, votes and read marks read as records under `past`; claimed handles stay reserved (D-146) unless an entry passes them; profile parts, states, follows and permissions never move. A maintainer takes chats, lists, speakers and rules, never relations; without one a D-098 chat whose kept members all ended closes for us without touching `member_ids`, with a "<Member> is no longer present" derived notice, released externally only with the identity revision. A remap sends nothing; a fronting member's remap reaches followers only at a reveal (D-159's timing); other accounts see heirs through dated, composed Record selectors delivered at the reveal only where every endpoint and mapping is shared/visible; reversal replaces their released manifest. Open polls are recounted from partitions of Record-resolved ballots (merged = component's greatest HLC/op-id ballot); external partitions use only released visible mappings; closed polls stay final (D-136). Settles D-161's note on converging votes. *The agent's proposal, for the owner to confirm.* | Owner (R02, R08); claude-opus-5.5 (I0) |
| D-188 | **Relations with effects (2026-11-15; IDENTITY §5.1–§5.5, §5.8; owner, R03).** Relation types gain arity, directional, reciprocal, transitive and exclusive flags, a priority, allowed end kinds and one field per effect; relationships gain n-ary ends with roles (members, groups, blend states), time bounds, a presence condition, uncertainty, a priority and per-row effect overrides. Per ordered pair and effect the highest-priority row that sets that direction decides; paths may use any number of transitive edges and at most one other. Uncertain rows keep their effects, with an editor warning (D-261, owner, replacing the agent's "no effects"). Effects apply inside the account only; relations to other accounts stay descriptive. `one_shown` is a per-type setting with scopes fronts, our lists and other accounts (owner, interview); for other accounts it is judged from what each was revealed, else a lead half among eligible visible ends, with no influence from private rows or hidden ends. Exclusivity greedily reserves unexpanded (kind,id) endpoints in creation order before group/state expansion; lower rows never unhide a suppressed member. Semantic changes end a row and start a new one, optionally announced as a Journal post (default only us); technical changes edit in place. Shipped editable templates: Duality, Equivalent, Overseer, Contains, with the values of IDENTITY §5.4. *Amended by D-540 (owner, 2026-12-14): the four shipped starter templates are Dual, Equivalent, Overseer and Contains; no separate built-in Duality template.* The server enforces them wherever it already decides by member (D-098 speaking, pings, current-front search, follower and space views, profiles, tallies). *Flag semantics and template values are the agent's proposal.* | Owner (R03); claude-opus-5.5 (I0) |
| D-189 | **Chat exclusions (2026-11-15; IDENTITY §5.7; owner, R01's Chat Xa).** `chat_exclude:<channel>` is an account pref listing our members a chat is closed to; read through lineage and closed under `inseparable`. An exclusion beats any inclusion: the chat is hidden while an excluded member is here (recorded presence), whoever else is, and Read as doesn't bypass it. Hard in D-098 chats (the server leaves excluded members out of the speakers, pings and search) and, by D-264 (owner), in any chat outside the system's own space that our exclusion names a member for; soft in internal chats. The other account never learns it. *Storage and the hard/soft split are the agent's proposal.* | Owner (R01); claude-opus-5.5 (I0) |
| D-190 | **Blends (2026-11-15; IDENTITY §6; owner, R04).** One `composition` (form, parts with per-mille shares, narrow/widen, tighten/loosen (widen and loosen by default with an editor warning, D-269), on-overlap, `since_at`) defines the three forms: a member that is its own someone, a reusable blend state shared by its parts' entries (`blend_id`, switched from I6, which brings v2 entries), and a preset. Switching a blend in beside a part asks "Take them out?" with "don't ask again" and refuses nothing (owner, interview). The server evaluates, per viewer and at each reveal, the blend's profile audience (narrow: its own and every part's; widen: its own or any part's) and its announce policy (tighten: the meet; loosen: the join; leaving and extra delays likewise), and the follower's ceiling still bounds it. Recorded time stays per subject; attributed time splits a blend's time by share, counting a member present beside it once and stopping nested traversal at any directly present composite. Audience widening waits for the common identity release, even on directories/profiles. A blend never acts beside its parts (the composer keeps it alone). Others see an ordinary member (owner, interview): `composition` never leaves the account. *Shares as integers, the evaluation and the composer rule are the agent's proposal.* | Owner (R04, R08); claude-opus-5.5 (I0) |
| D-191 | **Several layers in one front (2026-11-15; IDENTITY §7.1–§7.2, §7.5–§7.7; owner, R01).** `front.change` v2: an entry holds `layer_ids` (its first kept as `layer_id` for upgraded shape adapters; old cores skip v2 events), several or no primaries, a sealed annotation and a `blend_id`; v2 Add and Remove add or take away layers, so changing one layer leaves the others alone; Replace resets the whole front except locked layers. Layers can follow layers across fronts (`front.define follow_layers`), with overrides and Resume per layer and front-level following taking precedence; links survive renames and deleting an end warns. Time in a front counts once per member across layers. No screen calls a front state invalid; non-standard states get a note. Follower views keep one entry per subject in the first layer both selected for notifications and granted (D-084), with no metadata from excluded contributions; D-267 (owner) adds the layered view beside that flat list, every granted layer a member is in, as the person's own Fronting view shows it. Mixed following, canonical assembly, per-layer baseline copies and unavailable-purpose exclusions follow §7.5. *Amended by D-536: multi-layer/lock/blend `front.change` ships as **v3** (I2 freezes `front.change` v2 for `history_only` `replaces`).* *Shapes and the follower-view rule are the agent's proposal.* | Owner (R01); claude-opus-5.5 (I0) |
| D-192 | **Front locks and frontstuck (2026-11-15; IDENTITY §7.3–§7.4; owner, R01).** `front.lock {subject, layer, strength: none/lock/stuck}`, LWW per key. In every replica's fold, a live change that would take away a locked (subject, layer) without `break_locks`, or a stuck one without `break_stuck`, leaves it in place and lists that part as held. History corrections, Resume, following and Undo are never guarded. Remove asks first and then sends the flag; "Break front locks" and "Break frontstuck" sit in the Switch menu while they apply. A lock stays on our devices; stuck is part of the status, shown on a follower's or space's entry only at a reveal timed like member states (D-159). *Fold rule and timing are the agent's proposal; lock private and stuck visible was the agent's reading, kept.* | Owner (R01); claude-opus-5.5 (I0) |
| D-193 | **The front widget cycles fronts and layers (2026-11-15; IDENTITY §7.8; owner, R01).** An option of the F3.8 front widget (off by default): ‹ › cycle fronts; tapping a member row moves their layer outward and back; nothing is written until the person has been idle for the widget's idle time (D-266: 3, 5 or 8 s, default 5), then one undoable transaction; locked rows can't be changed from the widget; Switch opens the switch sheet. Timed with `goAsync` plus a WorkManager fallback that records the last tap's time. The quick-switch widget keeps D-013 and D-014. *The agent's proposal, for the owner to confirm.* | Owner (R01); claude-opus-5.5 (I0) |
| D-194 | **View conditions (2026-11-15; IDENTITY §9; owner, R06).** `view.rule` (sealed except target and enabled, device-only): an ordered list per target (member lists, chat list, Journal, profiles, widgets); the first rule whose condition matches decides show, hide, fold or pin. Conditions are a small expression tree over the reader, recorded presence, relations, field values, manual views (sealed fixed-key pref view.active) and friends' revealed fronts, in three-valued logic with a per-rule loosen or tighten for unknowns; `live` or `locked` (as at the item's time, later lineage applied). Explained in sentences; a rule can be paused on one device. `chat.hide_private` becomes the built-in last rule for internal private chats; D-098 chats stay hard. No rule can grant or remove access: they run after stage 4, on the device, and write nothing anyone else reads. *Grammar and evaluation are the agent's proposal.* | Owner (R06); claude-opus-5.5 (I0) |
| D-195 | **Payload versions per kind and stable ids (2026-11-15; IDENTITY §3.1, §3.4).** `KindSpec` gains the highest version a core projects for each kind, replacing the global `CURRENT_V` check; an op at a newer version is opaque, as today. Sparse v2 entity patches carry only new fields (except rows with no v1 form); standalone front.change and front.review_resolve events carry their complete payload, including existing fields. They are never split into duplicate v1 events. Old cores store but cannot display them. Shipped templates and migrated rows use UUIDv8 ids from SHA-256 of `chorus.identity:<account>:<name>`, so two devices write the same entity (as D-090's profile fields). `PROJECTION_VERSION` rises once per slice that changes what core recognizes. | Spec (claude-opus-5.5, I0) |
| D-196 | **Ingest judgments and migration provenance (I0b, 2026-11-15; §§1.6, 3.6, 8.2).** A complete account-prefix ledger separates server-seq judgment order from field LWW order, freezes historical presence/resolutions per judgment, and excludes space windows. Pending/partial prefixes are tentative. Migration materialization never outranks the pref it copied. Prefix checkpoints, not a local clock, make replay final; explicit later resolutions change applied state only. | Spec (GPT-6.1-sol, I0b) |
| D-197 | **One external identity release (I0b; §§4.8, 6.4, 10.2).** Cards/selectors, directories, relationship effects, blend widening, stuck, closure notices and grouped external counts use the viewer's last released identity revision; no intermediate version, key grant or validator exposes a staged fact. Policy restrictions rejudge pending work; new facts queue a silent release even with no pending switch, never earlier than fact acceptance + settle + applicable delay/extra delays or an existing floor. Across follow/space paths use the latest permitted due; release atomically, preserve the release journal in backups, withhold on missing provenance. Ordinary E4 renames keep D-176; identity-derived creation/archive/cards are gated. Defaults/alternatives are §15.25/27/30. | Spec (GPT-6.1-sol); R08 and NOTIFICATIONS §5 constrain timing |
| D-198 | **Dated heir selectors and mapping-only reversal (I0b; §§3.2, 4.2, 4.5, 4.7–4.8).** E4 cards gain opaque variant ids and half-open query/written-time selectors for the composed Record answer, including both, with variant in the AD row key. Source/mapping visibility is private by default; no hidden-end selector is sent. Reversal replaces/evicts selectors and derived notices at release, while ordinary companion ops remain and may be explicitly compensated. Remap header manifests precede companions so their side effects cannot leak early. Bounded mappings expire at query time; provenance retains the original stored id. | Spec (GPT-6.1-sol); R02 mapping-only rollback retained |
| D-199 | **Counts partition actual records (I0b; §4.9).** Resolve every ballot/reaction at its written time under Record, derive final-heir merge policies by canonical latest applicable entry, and form connected vote/heir-token components. No-token votes stay singletons; overlapping heirs never duplicate a vote; latest HLC/op-id ballot wins a merged component. External tally views use released eligible selectors, default recorded votes for private mappings; closed results freeze. Defaults/alternatives are §15.26–27. | Spec (GPT-6.1-sol), for owner to confirm |
| D-200 | **Time conditions have explicit offset schedules (I0b; §§1.2, 3.2, 9.2).** Account system.set v2 carries a plain versioned UTC/offset transition schedule, LWW as one field. Relationship conditions accept only recorded presence, boolean grammar and system-zone time with explicit owned ids; missing coverage is false. Device-zone time is stage 5 only with caller-provided transitions. Core reads no OS clock/timezone/database. | Spec (GPT-6.1-sol), default in §15.31 |
| D-201 | **Canonical suppression and access seeds (I0b; §§1.6, 5.3, 5.7).** one_shown is a finite pass over priority-resolved unordered pairs, including off; never unhide, no fixed point. Others' private/hidden-end rows decide nothing. present[access] seeds inclusion, while exclusions use recorded here; DM pings also require channel visibility and their separate chat_alerts pool. | Spec (GPT-6.1-sol), defaults in §15.23/28 |
| D-202 | **Layer composition and held causes (I0b; §§7.1, 7.3, 7.5, 8).** A mixed whole-front/layer dependency graph, canonical per-layer assembly and write-prefix override baselines preserve unrelated followed members; unavailable fallback is display only. Purpose then viewer filtering precedes external assembly. Unseen locks and surviving earlier deltas participate in frozen clash checks; per-device append metadata prevents batch masking. Resolutions preserve target cause constraints, permit edits/placement, and bypass only the selected guarded key. | Spec (GPT-6.1-sol), defaults in §15.29/32 |
| D-203 | **Slices have explicit prerequisites (I0b; §13).** I1 installs the minimal gate before non-default effects; I2 builds held framework, I3 remap/selector release, I4 member/group relations and time schedule, I5 compositions, I6 blend-state presence/state ends and mixed layers, I7 sealed manual views. Gates test only available features. Runtime content writing waits for E3, and E4-specific behavior waits for E4; beforehand only inert flags/screens. I3 as a whole waits for E4 (D-268, owner): no heir selector rides on today's author-card views. SPEC §9 budgets include incremental ledger/release work and remain shipping requirements. *Amended by D-520 (step 1 before E4) and D-539 (owner, 2026-12-14: step 2 ships ahead of E3/E4; all 23 slices unblocked).* | Spec (GPT-6.1-sol) |
| D-204 | **Suppression per front, per list and per viewer; holds only for what an op causes (I0c, 2026-11-16; IDENTITY §§1.2, 1.3, 1.6, 5.2).** `one_shown` answers are kept per front (`hidden_fronts`) and for our lists (`hidden_lists`); for other accounts they are computed per viewer and surface (reveal or directory) from that viewer's released revision, never stored as one set. A group end is visible externally only with the group and every expanded member; a state end never. Chats leave `Config` and are cached by space scope. The ingest ledger, `check_write` and `unsettled` holds share one list of judged ops (links, Resume, locks, limit, compositions, remaps and reversals) and hold an op only when it makes a settled dependency node unsettled or closes a composition cycle at one instant. | Spec (claude-opus-5.5, I0c) |
| D-205 | **Merge policies per heir and viewer; one item per hold reason (I0c, 2026-11-16; IDENTITY §§3.1–3.2, 4.8–4.9, 8.1, 8.5).** Heir selectors carry no merge policy; each final heir's policy is the last applicable entry's `counts`, and for another account only entries released and eligible for that viewer count, served as the revision's `merged_heirs`. Grouping counts only active, valid ballots (as `poll::tally`). Dormant, unknown and ended entries keep `past: keep`. `late`, `lineage` and `unsettled` holds of one op are separate items (`held:<op>`, `#lineage`, `#unsettled`); the op folds only when all are applied; across items `discard` beats waiting, which beats `replaced`, which beats `apply`, and a replacement stays out of the fold until selected. The selector extension of `card.set` and the `form: "v2"` marker for relations with no v1 form are specified in §3. | Spec (claude-opus-5.5, I0c) |
| D-206 | **Ordered pools, per-purpose presence, sound exclusivity, dated compositions (I0c, 2026-11-16; IDENTITY §§1.3–1.4, 2, 3.2–3.3, 4.4, 5.3, 6.2–6.5).** `here`, `shown` and each `present` pool are ordered lists, recorded seeds first. `present` is a direction per purpose and each purpose is resolved by priority on its own. Exclusivity: degenerate rows (ends collapsing under lineage) and unreciprocated rows of a reciprocal type claim nothing; a reciprocal pair is one unit; claims never depend on group contents. Viewer eligibility expands group ends only to test visibility. Compositions are stored one version per `since_at` (empty parts un-blends); audience and policy use recorded parts, a composite part's effective values recursively; time splits a part's share among its heirs and gives an ended part's share to nobody. Every external name/card/blob helper reads the released revision. | Spec (claude-opus-5.5, I0c) |
| D-207 | **Clash times, replacements and layer assembly (I0c, 2026-11-16; IDENTITY §§3.2, 7.5, 8.2, 8.5).** The clash test reads times as amended by corrections in L's frozen prefix, the same times its comparison folds use; edits overlap on a shared (subject, layer), a subject-wide action or an entry-level field. A replacement for a held item names it in `replaces` and stays out of the fold and fires no hook of its own until its resolution selects it; the resolution plans the change once with the target's constraints, keyed by (item, resolution). A whole-front override also overrides F's layer links. Assembly keeps a front's own order and appends followed contributions; fallback is marked per membership (`fallback_layers`, `layer_issues`) and survives whole-front copies. | Spec (claude-opus-5.5, I0c) |
| D-208 | **External conditions, shared space revisions and gate triggers (I0c, 2026-11-16; IDENTITY §§1.6, 2, 10.2, 11.1).** For another account a relation's condition reads only what that viewer is shown (the planned reveal, or their released front), and a row whose condition names something hidden from them is ineligible. Space front status and space cards are shared per (space, account), so they get a per-space identity revision: a fact enters only if every member who reads the status is eligible and is due no sooner than the space's delay and every such member's own due (§15.33). A release that changes no shown subject or layer keeps `displayed_since` and writes no log row, like a state-only reveal. Gate levels: no level for the unchanged Contains template or the stable legacy link beside its pref; ident1 Contains overrides or any other Contains row; ident2 remaps and selectors; ident3 `front.review_resolve` v2 (swapped by D-520, 2026-12-11); ident4 every other functional type or row, a changed Contains template or a Contains row with I4 fields; ident6 also state ends. Conditions on one front read that front's released view; a follow with no permitted reveal adds no due, and a front-sharing space is a permitted path. | Spec (claude-opus-5.5, I0c); §15.33–34 for the owner |

**Settled-decision amendments.** This is the crosswalk to record with the D-entries, checked
against the actual decision text, not inferred just from the review's list:

| Existing | What changes here | Replacement / section |
| --- | --- | --- |
| D-011 | Optional/multiple primaries and simultaneous layers extend the front model (D-011 itself does not explicitly say exactly one primary) | D-191, §7.1–§7.2 |
| D-017 | Descriptive relationship rows gain intra-account functional effects | D-188, §5 |
| D-037 | Windowed reviews become opt-in clash holds from T, with restorable resolutions | D-184/D-196/D-202, §8 |
| D-053 | Apps may erase (purge) a held op that was never applied; applied history and the CLI purge unchanged | D-262, §8.7 |
| D-080 | Single-layer presence and whole-front-only following gain v2 layers, mixed following and per-layer override/Resume; legacy graph behavior retained | D-191/D-202, §7 |
| D-084 | Multi-layer subjects filter notification selection then grants; no new implicit front/layer grant; the layered follower view shows only granted layers | D-191/D-202/D-267, §7.1 |
| D-085 | Adds access purpose; explicit present effects can extend chosen pools; `chat_alerts` and `access` default to the account's fronting layers | D-180/D-201/D-260, §1.4/§5.7 |
| D-081, D-086, D-161 | Ordinary votes still update recorded totals immediately; identity grouping gains released viewer-specific partitions without exposing voter identities; account ballot keys remain distinct | D-187/D-199, §4.9 |
| D-097 | Internal hide_private becomes an overridable built-in soft view rule | D-194, §9.6 |
| D-098, D-155 | Private DM kept/speaker sets may expand via see/act/lineage and narrow via exclusions; internal/read-as/shared-space distinctions retained | D-180/D-188/D-189/D-201, §§4.4, 5.7–5.8 |
| D-102, D-103, D-110 | Switchable containment/relations extend display, purposes, chats and alignment beyond as-switched; unchanged defaults and D-110 recursion retained; who is *counted* as fronting follows the account's fronting layers | D-182/D-188/D-260, §1.4/§5.6 |
| D-092 | Link representation becomes Contains rather than the proposed group field; Basic cycle refusal retained | D-182, §5.6 |
| D-122 | Front widget gains opt-in cycling with a configurable idle commit (D-266), non-standard notes and new placements; state note record reused | D-183/D-193, §5.9/§7.8 |
| D-126, D-146 | Explicit remap handle passing can transfer a claim through ordinary conflict checks; reserved-by-default unchanged | D-187, §4.4/§4.7 |
| D-133, D-160 | Delayed space-front entries may include stuck, previously excluded status; sharing remains off by default, no states/times/pings added | D-192/D-197, §7.4/§10.2 |
| D-136 | Closed-poll finality retained; each external released partition freezes at close, not a post-close recount | D-199, §4.9 |
| D-138, D-159 | State audience and delay invariants retained; acceptance-based fact floors extended to identity/stuck and names beside own member rows | D-183/D-192/D-197, §§5.9, 7.4, 10.2 |
| D-173 | Canonical subject annotation coordinates and variant-bearing card AD row keys extend sealed-field paths | D-198/D-202, §3.2/§4.8 |
| D-176 | Ordinary cards remain unchanged; derived identity selectors/cards use dated delayed revisions, not immediate front-independent delivery | D-197/D-198, §4.8/§10.2 |
| D-178 | Shared caps gate gains identN and persisted upgrade-rejection recovery; seal withholding still applies independently | D-185/D-203, §11 |

D-010 soft account privacy, D-012 unbounded monotone containment, D-016's reveal ceiling,
D-053 append-only/restorable history, D-083 history corrections and D-115/D-147 delivery
rechecks remain constraints, not exceptions introduced here.

Docs each slice updates: DATA_MODEL §3 (kinds and versions), §4 (tables), §6 (views), §7.1
(exports); SYNC §5 (the held fold, §5.7 amended by D-184), §6.2 (`caps`); API (the remap and
relations reads, the held list); NOTIFICATIONS §5 rules 10–11 (stuck), §7 (held notice); FRONTS
(v2 entries, locks, layer following); SPEC §4.2–§4.3; DESIGN §6 (the placements above); CLIENTS §3
(the widget); ENCRYPTION §2.2 (the new plain pref keys, the v2 fields' classes).
Also POLLS (the separate released identity-tally view and closed partitions), ENCRYPTION
§3.3/§4.5 (annotation coordinates and variant card keys) and the plan's §4/§4.11 (the corrected
resolver, publication rule and slice prerequisites). Ordinary tally ops retain recorded totals.

---

## 15. Open points

Each with the default this design is built for, until the owner says otherwise. The owner answered
on 2026-11-17 ("defaults fine, except"): the points marked **Decided** follow D-260 to D-270;
every other point keeps its stated default as the settled rule.

1. **Decided (D-261):** uncertain relations keep the effects their type gives; `certain` is a
   label, the resolver never reads it, and the editor warns that an uncertain relation still
   changes who sees and speaks (§5.2, §5.3 step 1, §11.1).
2. **A replaced member's claimed handles** stay reserved on them (D-146); passing is a per-entry
   choice in the preview, default keep.
3. **Decided (D-262):** "drops all succeeding operations" (R02) still sets them aside in Trash,
   restorable; ops that were **never applied** (held from their own ingest, never folded and never replaced by a folded op, by
   §8.7's exact test) may also be erased for good (`resolution: erase`, purged as the CLI purge
   does). Applied history, including the switches "apply up to the remap" retracts, is never
   erased (§4.10, §8.5–§8.7).
4. **The status line** is the member state note (≤ 200 characters, one line shown); the owner said
   100 characters. Alternative: a separate 100-character field.
5. **Duality's `one_shown`** defaults to all three scopes, our member list included. Alternative:
   fronts and other accounts only, so both halves stay findable in the list. The owner's dual
   (D-520) is listed "as one or the other in any given list": the Dual template keeps `lists`, with
   the other half reachable (§5.4.1).
6. **Decided (D-263):** Equivalent sets `present` both ways for every purpose, so `@front`
   mentions, speakers, reads, chat alerts and `access` treat the two as one (§5.4, §12.2).
7. **Decided (D-264):** chat exclusions are hard in D-098 chats and in any chat outside the
   system's own space for which our `chat_exclude:` names a member (that entry is the explicit
   exclusion rule); soft in internal chats (§5.7, §5.8, §2).
8. **A blend and its parts co-authoring**: the composer prevents it; the server doesn't refuse.
9. **State ends** of a relation are blend states only, because ordinary states are sealed and the
   server couldn't enforce them.
10. **The maintainer** keeps private chats open that would close, and takes nothing else (D-560).
11. **Holding late switches** starts with an account's first layer-model feature or the Advanced
    switch; accounts that never use either keep D-037's review cards. Alternative: hold for every
    account from the deploy of I6.
12. **Old devices** may still push read marks and their own device prefs.
13. **A subsystem's profile** lists its parts' posts by default on our devices.
14. **Decided (D-265):** a `see_messages` effect lets a relation widen a message-level member
    audience, the only widening path besides lineage; off in every template, shown in the editor
    and Message info, our own members and devices only (§1.4, §5.3, §10.1 invariant 17).
15. **An overseer** reads but never speaks in an overseen member's private chats; the composer says
    so.
16. **Decided (D-266):** front widget cycling stays off by default; when on, taps are gathered
    and written as one switch after an idle time, per widget 3, 5 or 8 s, default 5 (§7.8); the
    quick-switch widget is unchanged.
17. **A lock guards a member's place in a layer**, not their primary star or position.
18. **Decided (D-267):** follower views show the layered structure of the person's own Fronting
    view, limited to each follower's grants: `notify::LayeredView { layers: [SeenLayer { layer_id,
    entries: [Subject { subject_type, subject_id, is_primary, stuck } | Someone] }] }` (§7.1),
    stored as `follower_front_view.layers` (I6). Pings, history and old clients keep the flat list;
    a layered-only change is delivered like a state-only reveal (§10.2). Space front views keep
    the flat shape (D-160's compact status; my reading, as D-267 names follower views).
19. **Decided (D-268):** I3 waits for E4. Heir cards use E4's card keys and paths only; the
    path through today's author-card views is removed (§4.8, §13). **Superseded by D-520**
    (owner, 2026-12-11): I3 is built before E4; heirs use their own ordinary cards, plain until E4
    (§4.8).
20. **Contains cycles** are allowed only from Advanced; Basic keeps refusing them.
21. **Decided (D-269):** a new blend defaults to `widen` and `loosen` (the union of its parts'
    audiences and announce policies), with an editor warning; narrow and tighten remain choices.
    Invariant 1 names it as its one bounded exception (§6.2, §6.7, §10.1, §12.3).
22. **Transitive paths** may include at most one edge of a non-transitive type (overseers apply
    once). Alternative: non-transitive edges only from someone directly here.
23. **External `one_shown`** runs only for a relation the viewer may see with every end visible;
    private/hidden-end rows suppress nobody and cannot win priority. Suppression is pairwise,
    so an explicit higher off may let two ends of a group both show. Alternative: require one
    winner for the whole group and disallow pair overrides there; hidden-end privacy still holds.
24. **Decided (D-270):** a bounded remap's Record reading keeps the mapping for records written
    within `[effective_at, until_at)` at every later query time, so a chained B→C still reaches
    them; Current expires it at `until_at`. No history is rewritten; the preview's `bounded`
    part shows both readings (§4.2, §4.6, §4.8).
25. **One released identity revision** covers all observable surfaces for a viewer; when paths
    disagree, use the latest follow/space due time. No allowed reveal means new facts stay
    withheld indefinitely, including new/widened profiles and mappings of past authors. Current
    restrictions still remove access. Alternative: independent surface revisions, each meeting
    every disclosure floor and preventing cross-surface fetches of unreleased facts.
26. **Overlapping merged heirs** form connected components of actual resolved ballots/reactions;
    a bridging vote may merge more than one heir group, and the preview says so. Alternative:
    leave ambiguous multi-heir rows split rather than joining components. Do not duplicate votes.
27. **External counts** use only released mappings shared with that viewer and all visible ends;
    private mappings leave recorded counts externally, even when our own grouped tally differs.
    Closed polls freeze each external partition at close. Alternative: postpone grouping for
    an entire shared poll until all its readers may receive one common published partition;
    never reveal private lineage merely by updating a total.
28. **Inferred access presence** grants inclusion but does not trigger recorded-presence
    exclusions. DM pings need channel visibility and the separate chat_alerts pool; see alone
    synthesizes neither. Alternative: present[access] also triggers exclusions, with that effect
    explicit in the editor. The existing Xa example continues to exclude actually present A.
29. **Following deltas** first copy the whole touched layer's effective baseline, preserving
    other followed members. Canonical layer/source order resolves metadata conflicts by first
    contribution (primary is any retained contribution); unavailable recovery supplies no
    purposes. Alternative: require an explicit whole-layer snapshot on the edit, and choose
    metadata on the device, with the complete snapshot stored in the immutable op. Legacy
    whole-front behavior is unchanged until an I6 record exists.
30. **A closed chat's external notice** is a reversible derived view released with the mapping,
    never an immediate system-message write. Remap companions are staged by a header manifest;
    discard leaves them staged unless explicitly released or compensated. Alternative: ordinary
    delayed system messages plus explicit restoring messages and per-companion compensation.
    Either path retains the original ops and cannot publish before the same reveal floor.
31. **Relationship time** uses a persisted versioned integer UTC-offset schedule, no device
    zone. Missing coverage is false. Alternative: a fixed account UTC offset with no DST support.
    The transition editor/default schedule and its coverage are an owner-facing choice; an OS
    zone database inside core is not an alternative consistent with purity.
32. **Earlier offline deltas** are held if their difference survives an unseen change/frontier;
    unseen active locks hold removals even with an older HLC. Applying a lock item bypasses only
    that key, and ended lineage is placed as any own active member or explicitly dropped.
    Alternative for earlier deltas: show a review while retaining only their bounded historical
    interval through the next Replace; that must be an explicit stored choice, never a rewrite.
33. **Identity facts in a shared space** wait for the strictest member: the per-space revision
    takes a fact only when every member who may read the space's status is eligible for it, and
    releases it no sooner than the space's own delay and every such member's own due. A member
    who joins later sees the space's current revision. Alternative: release on the space's own
    D-160 schedule, as switches are today, so a follower may see a fact in a space before their
    follower view shows it; or project the space view per viewer, at the cost of one row per
    member. **Answered for shared remaps (D-566, owner,
    2026-12-29): each member of the space sees by their own right.** Other facts keep this rule.
34. **A blend's parts through a remap**: who may see the blend and how it announces still use
    its recorded parts (their own audiences and policies never move), so a remap can neither
    widen nor narrow it; attributed time splits a part's share evenly among its heirs and
    leaves an ended part's share unattributed. Alternative: narrow over recorded parts and heirs
    together, and give an ended part's share to the remaining parts in proportion.
35. **Decided (D-260): what counts as fronting** is the account's pref `identity.fronting_layers`
    (§3.2), default Fronting and Co-conscious. Member counts and the fronting list read
    `Counted.fronting`; the `chat_alerts` and `access` pools default to it, an explicit per-front
    selection still winning (§1.4); `mentions`, `reading` and `authorship` keep their own
    defaults. A value narrower than the default (omitting `front` or `cocon`) sets `ident1`,
    because it narrows private-chat visibility, which old devices do not read (§11.1).
