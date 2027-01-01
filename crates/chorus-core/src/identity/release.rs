//! The pure external identity-release planner (§10.2, D-197, D-531).
//!
//! This module owns no storage, clock, timer or randomness. The caller supplies every moment
//! (`accepted_at`, `occurred_at`, explicit UTC boundary instants, the account's offset schedule,
//! and the stored schedules/draws from the release journal); [`plan`] returns the deterministic
//! schedules and pending-row actions R2f2a persists and later commits. No OS time-zone database is
//! read: local time boundaries are converted by `condition::next_time_boundary`, whose only
//! inputs are the caller's explicit `TimeRules`.
//!
//! Contract with R2f2a (do not change without coordinating it):
//! - `PlanInput.paths` are the viewer's permitted follow paths for this source; `permitted:
//!   false` paths contribute no due (never an infinite one). A `switch` fact uses the shared
//!   `notify::due_at` rule (occurred time, late-arrival spread, member extras and `notify: now`
//!   only where the path's ceiling allows it). Identity/state/cleanup/time-boundary facts, and
//!   each space’s own path, stay on the acceptance-based floor (`accepted_floor + settle + delays`)
//!   and never use an earlier switch time, `notify: now`, or the late spread. Reader follow
//!   paths joining a space still use the switch rule, including their own late spread.
//! - `PlanInput.spaces` are shared spaces whose source shares front status and whose viewer may
//!   read it. A fact enters a space revision only if the space is permitted and the fact is
//!   eligible for every current member who may read the space's front status. Its due is the
//!   latest of the space's own delay floor and every current member-reader's own per-viewer due
//!   over that reader's permitted follow paths (the space's own path contributes its due too).
//!   A space that cannot take the fact is recorded as an explicit `Withheld { space: Some(..),
//!   .. }` entry and is never present in `ReleaseAction.space_observables`; a mixed follow +
//!   never-admitted-space release therefore publishes nothing to that space.
//! - `Fact.eligibility` carries the last released (`old`), staged (`pending`) and currently
//!   eligible (`current`) subject-id sets. Old and pending eligibility are both consulted, so
//!   deleting, privatizing or expiring the last shared row still schedules a cleanup even when
//!   `current` is empty.
//! - `Fact.follower` / `Fact.spaces` carry the full observable revision (entries in order, D-267
//!   layered view, states, stuck, selector manifest, directory visibility and count partition),
//!   not only subject ids. A fact is a no-op only when ids AND both observables agree across
//!   old/pending/current; a state-only, stuck-only, layered-only or order-only change therefore
//!   releases, on follower and space paths alike. `ReleaseAction.observable` and
//!   `ReleaseAction.space_observables` carry the full current revisions to the journal.
//! - `StoredSchedule` is keyed by `(id, space, reader, path)`: the fact aggregate is
//!   `(fact, None, None, None)`, a follow path is `(fact, None, None, Some(path))`, a space's
//!   own revision is `(fact, Some(space), None, None)`, a reader's per-viewer due is
//!   `(fact, Some(space), Some(reader), None)`, and a reader path is
//!   `(fact, Some(space), Some(reader), Some(path))`. Persisted draws are selected before any
//!   due is computed; persisted floors and dues are lower bounds on every replan/rebuild,
//!   including the strictest reader's persisted due in the shared-space maximum.
//! - `PendingReveal` is a waiting reveal from D-531, in typed `Seen` / `LayeredView` form (not
//!   member-id strings). Recheck provenance is per planned entry (`PlannedAllowed` /
//!   `LayerPlannedAllowed`, including the planned layer): an unrelated `Someone` can never
//!   anonymize a different planned entry. Narrowing can only remove entries/layers, turn a
//!   named member subject into `Seen::Someone` in the same layer, and drop status tags; a name
//!   is never given back. Statuses are intersected with the named members actually shown in
//!   the narrowed flat view before equality/removal (NOTIFICATIONS §5 rule 10: `Someone`
//!   carries no state). `before` is the view already released: a narrowed result equal to it
//!   is a `Drop` (a true no-op), while an empty result with a non-empty `before` is a `Keep`
//!   with `removes_released: true` at its original due (a silent removal, not a no-op).
//!
//! Everything is ordered (`crate::map`) and every output list has a documented total order, so
//! the server, the rebuild and every replica compute byte-identical plans.

use crate::front::Notify;
use crate::map::{Map as BTreeMap, Set as BTreeSet};
use crate::notify::{self, DelayRange, Draws, LayeredView, Seen, SeenEntry, SeenLayer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::TimeRules;

/// The Body front key used by follower views (NOTIFICATIONS §5: `""` = Body).
pub const BODY_FRONT: &str = "";

fn default_settle_ms() -> i64 {
    notify::DEFAULT_SETTLE_MS
}

fn default_true() -> bool {
    true
}

fn zero_delay() -> DelayRange {
    DelayRange { min_s: 0, max_s: 0 }
}

/// Why a release was scheduled. Each cause has its own floor rule:
/// `Switch` honours `notify: now` only when the path's ceiling allows it and uses `notify::due_at`
/// with its occurred time and late-arrival spread; `State`, `IdentityFact`, `Cleanup` and
/// `TimeBoundary` stay on the acceptance-based floor and never bypass the delay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Switch,
    State,
    IdentityFact,
    Cleanup,
    TimeBoundary,
}

/// The last-row cleanup cases named by IDENTITY §10.2 and the R2f1 row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupReason {
    LastRowDeleted,
    LastRowExpired,
    LastRowPrivatized,
}

/// What the caller knows about the last released, staged and current subject eligibility of one
/// fact. These id sets drive cleanup; observables below drive no-op detection for changes whose
/// subject ids did not change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eligibility {
    #[serde(default)]
    pub old: BTreeSet<String>,
    #[serde(default)]
    pub pending: BTreeSet<String>,
    #[serde(default)]
    pub current: BTreeSet<String>,
}

/// The full observable revision of one viewer/source surface (§10.2). Equality is typed and
/// order-sensitive: subject entries keep their order, `layered` is the D-267 `LayeredView` (order,
/// layers and per-entry `stuck`), and states, stuck marks, selector manifest, directory visibility
/// and count partitions each participate, so no change can be dropped as an id-only no-op.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observable {
    #[serde(default)]
    pub entries: Vec<Seen>,
    #[serde(default)]
    pub layered: LayeredView,
    #[serde(default)]
    pub states: BTreeMap<String, String>,
    #[serde(default)]
    pub stuck: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub selector_manifest: Value,
    #[serde(default)]
    pub directory_visible: BTreeSet<String>,
    #[serde(default)]
    pub count_partition: Value,
    /// The viewer's released relation listing and directory `others` (R2f2b), already filtered
    /// to rows whose audience and every end reach this viewer. Null when the source has none, so
    /// revisions without relations serialize (and validate) exactly as before.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub relations: Value,
}

/// Old, staged and current full observable revisions, mirroring [`Eligibility`]'s three states.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    #[serde(default)]
    pub old: Observable,
    #[serde(default)]
    pub pending: Observable,
    #[serde(default)]
    pub current: Observable,
}

impl Revision {
    pub fn changed(&self) -> bool {
        self.current != self.old || self.current != self.pending
    }
}

/// One permitted (or explicitly unpermitted) reveal path for a viewer/front.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathInput {
    pub id: String,
    /// `""` is Body; any other id is a named front.
    #[serde(default)]
    pub front: String,
    /// Only paths that permit this viewer a reveal contribute a due.
    #[serde(default = "default_true")]
    pub permitted: bool,
    #[serde(default = "zero_delay")]
    pub delay: DelayRange,
    #[serde(default = "zero_delay")]
    pub extra_delay: DelayRange,
    #[serde(default)]
    pub allow_now: bool,
}

/// A reader of a shared space's front status and their own permitted follow paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceReader {
    pub id: String,
    #[serde(default = "default_true")]
    pub eligible: bool,
    /// Optional fresh per-reader draw; a persisted `StoredSchedule` still wins over this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draws: Option<Draws>,
    #[serde(default)]
    pub paths: Vec<PathInput>,
}

/// A shared space whose source shares its Body front status with the space's readers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceInput {
    pub id: String,
    /// Whether the viewer may read this space's front status (source shares fronts there).
    #[serde(default = "default_true")]
    pub permitted: bool,
    #[serde(default = "zero_delay")]
    pub delay: DelayRange,
    #[serde(default = "zero_delay")]
    pub extra_delay: DelayRange,
    #[serde(default)]
    pub draws: Draws,
    #[serde(default)]
    pub readers: Vec<SpaceReader>,
}

/// One fact this plan evaluates. `boundary_at` is an explicit UTC instant used as an acceptance
/// floor; `boundary_condition` is converted with the caller's `TimeRules` (never local time).
/// `occurred_at` is the switch's own time for `Cause::Switch`; identity facts and space paths
/// never lower their acceptance floor with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub id: String,
    pub cause: Cause,
    #[serde(default)]
    pub cleanup_reason: Option<CleanupReason>,
    /// `None` = every granted front; `Some("")` = Body only.
    #[serde(default)]
    pub front: Option<String>,
    #[serde(default)]
    pub accepted_at: i64,
    /// The switch's occurred time (only `Cause::Switch` uses it); absent means `accepted_floor`.
    #[serde(default)]
    pub occurred_at: Option<i64>,
    #[serde(default)]
    pub boundary_at: Option<i64>,
    #[serde(default)]
    pub boundary_condition: Option<Value>,
    #[serde(default)]
    pub notify: Notify,
    /// Owner extra-delay ranges of members new/changed in this fact (D-531 counts these for
    /// everyone new to the follower, whatever their alert prefs).
    #[serde(default)]
    pub member_extra: Vec<DelayRange>,
    #[serde(default)]
    pub draws: Draws,
    /// Optional per-path persisted draws (path id, or `space:<id>`); falls back to the surviving
    /// stored draws when present, else `draws`.
    #[serde(default)]
    pub path_draws: BTreeMap<String, Draws>,
    #[serde(default)]
    pub eligibility: Eligibility,
    /// Full follower observable revision (old/pending/current).
    #[serde(default)]
    pub follower: Revision,
    /// Full observable revision per shared space id (old/pending/current).
    #[serde(default)]
    pub spaces: BTreeMap<String, Revision>,
}

/// The persisted journal schedule/draws/constraints for one fact, pending row, path or space
/// reader. The `space`/`reader`/`path` key parts distinguish per-reader and per-path persisted
/// schedules from the fact aggregate; absent parts are `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSchedule {
    pub id: String,
    /// Shared space id for a space's own revision or one of its readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// Reader id inside `space` for that reader's own per-viewer due/path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<String>,
    /// Follow path id (`None` for a fact/space/reader aggregate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub due_at: i64,
    #[serde(default)]
    pub floor: i64,
    #[serde(default)]
    pub draws: Draws,
    #[serde(default)]
    pub constraints: Constraints,
}

/// The original scheduling constraints of a waiting reveal (D-531: preserved, never rewritten).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Constraints {
    pub notify: Notify,
    pub occurred_at: Option<i64>,
    pub accepted_at: Option<i64>,
    pub tz_offset_min: Option<i32>,
    pub space: Option<String>,
}

use crate::member_state::Shared as PendingStatus;

/// D-531 recheck provenance for one exact planned flat entry. `now` is what the current rules
/// allow for *that* planned entry alone: `None` drops it; a matching `Subject` keeps it named
/// (the planned primary flag is preserved); `Someone` in the same layer anonymizes a planned
/// named member subject (or keeps a planned `Someone`). A mismatched subject or layer drops the
/// entry, and an unrelated `Someone` elsewhere can never anonymize a different planned subject.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedAllowed {
    pub planned: Seen,
    #[serde(default)]
    pub allowed: Option<Seen>,
}

/// D-531 recheck provenance for one exact planned layered entry. `layer_id` binds the verdict to
/// its planned layer; the same same-layer, never-name-back rules as [`PlannedAllowed`] apply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerPlannedAllowed {
    pub layer_id: String,
    pub planned: SeenEntry,
    #[serde(default)]
    pub allowed: Option<SeenEntry>,
}

/// A waiting reveal from D-531 in typed `Seen` / `LayeredView` form. `planned`/`planned_layers`/
/// `planned_statuses` are the view planned at its own switch; `planned_allowed`/
/// `planned_layers_allowed`/`allowed_statuses` are the caller's loss-only per-entry recheck;
/// `before`/`before_layers`/`before_statuses` are the already-released view this row would
/// change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PendingReveal {
    pub id: String,
    pub front: String,
    pub due_at: i64,
    pub floor: i64,
    pub constraints: Constraints,
    pub planned: Vec<Seen>,
    /// Per-planned-entry verdict for the flat view (`planned_allowed` has an entry per planned
    /// subject/Someone + layer; missing provenance drops that planned entry).
    pub planned_allowed: Vec<PlannedAllowed>,
    pub planned_layers: LayeredView,
    /// Per-planned-entry verdict for the layered view (layer_id + planned entry).
    pub planned_layers_allowed: Vec<LayerPlannedAllowed>,
    pub before: Vec<Seen>,
    pub before_layers: LayeredView,
    pub planned_statuses: BTreeMap<String, PendingStatus>,
    pub allowed_statuses: BTreeMap<String, PendingStatus>,
    pub before_statuses: BTreeMap<String, PendingStatus>,
    pub draws: Draws,
    /// A stricter edit floor: it may move the due later, never earlier.
    pub schedule_floor: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stored: Option<StoredSchedule>,
}

/// Everything the caller gives the pure planner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanInput {
    #[serde(default = "default_settle_ms")]
    pub settle_ms: i64,
    #[serde(default)]
    pub time_rules: TimeRules,
    #[serde(default)]
    pub paths: Vec<PathInput>,
    #[serde(default)]
    pub spaces: Vec<SpaceInput>,
    #[serde(default)]
    pub facts: Vec<Fact>,
    #[serde(default)]
    pub pending: Vec<PendingReveal>,
    #[serde(default)]
    pub stored: Vec<StoredSchedule>,
}

/// One path's computed due for one fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathDue {
    /// Follow path id, or the space id for a space path.
    pub path: String,
    /// `"follow"` or `"space"`.
    pub kind: String,
    pub front: String,
    pub permitted: bool,
    /// Effective path due (never shorter than its applicable schedule or a persisted
    /// due/floor for this path, reader or space).
    pub due_at: i64,
    pub delay_ms: i64,
    pub extra_ms: i64,
    pub member_extra_ms: i64,
}

/// One scheduled release/cleanup action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAction {
    pub id: String,
    pub cause: Cause,
    #[serde(default)]
    pub cleanup_reason: Option<CleanupReason>,
    #[serde(default)]
    pub front: Option<String>,
    /// The acceptance floor used (`max(accepted_at, explicit/boundary instant)`).
    pub accepted_floor: i64,
    pub due_at: i64,
    /// The computed floor (acceptance + settle + applicable delays and persisted floors), never
    /// shortened; a persisted due above it raises `due_at` without changing this floor.
    pub floor: i64,
    /// True for a last-row deletion/expiry/privatization cleanup (or an explicit cleanup cause).
    pub cleanup: bool,
    /// Current eligible subject ids (empty for cleanup).
    pub eligible: BTreeSet<String>,
    /// Full current follower observable revision, not just subject ids.
    pub observable: Observable,
    /// Full current observable revision for each shared space that admitted this fact, never a
    /// skipped/ineligible space.
    pub space_observables: BTreeMap<String, Observable>,
    pub draws: Draws,
    pub paths: Vec<PathDue>,
}

/// What happens to one waiting reveal under D-531's loss-only rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PendingAction {
    /// Kept with the narrowed typed view, original due/floor/constraints/draws, and a due never
    /// earlier than the original. A narrowed result equal to `before` is a `Drop`; an empty view
    /// with a non-empty `before` stays here with `removes_released: true` so the caller releases
    /// the removal silently at the original due instead of preserving the stale view forever.
    Keep {
        id: String,
        front: String,
        view: Vec<Seen>,
        layers: LayeredView,
        statuses: BTreeMap<String, PendingStatus>,
        removes_released: bool,
        due_at: i64,
        floor: i64,
        constraints: Constraints,
        draws: Draws,
    },
    /// The narrowed result changes nothing against the already-released view (or is empty when
    /// nothing was released): the row tells nothing.
    Drop { id: String, reason: String },
}

/// A fact (or one shared-space revision) that cannot be released along a permitted path
/// (§15.25: withheld, never live). `space: None` withholds the whole fact; `space: Some(id)`
/// withholds that space's revision independently of the global fact outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withheld {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub reason: String,
}

/// The deterministic result of [`plan`]: release actions sorted by `(due_at, id)`, pending
/// actions by id, withheld facts/spaces by `(id, space)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanOutput {
    pub releases: Vec<ReleaseAction>,
    pub pending: Vec<PendingAction>,
    pub withheld: Vec<Withheld>,
}

impl PlanOutput {
    /// §10.2: when one edit both restricts a waiting reveal and introduces
    /// a new fact, the atomic revision waits for the stricter schedule.
    pub fn revision_due(&self) -> Option<i64> {
        let due = self.releases.last()?.due_at;
        Some(self.pending.iter().fold(due, |due, action| match action {
            PendingAction::Keep { due_at, .. } => due.max(*due_at),
            PendingAction::Drop { .. } => due,
        }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct StoredKey {
    id: String,
    space: Option<String>,
    reader: Option<String>,
    path: Option<String>,
}

fn stored_schedule<'a>(
    stored: &BTreeMap<StoredKey, &'a StoredSchedule>,
    id: &str,
    space: Option<&str>,
    reader: Option<&str>,
    path: Option<&str>,
) -> Option<&'a StoredSchedule> {
    let key = StoredKey {
        id: id.to_string(),
        space: space.map(|s| s.to_string()),
        reader: reader.map(|s| s.to_string()),
        path: path.map(|s| s.to_string()),
    };
    stored.get(&key).copied()
}

fn fact_path_draws(stored: &BTreeMap<StoredKey, &StoredSchedule>, fact: &Fact, path_id: &str) -> Draws {
    if let Some(s) = stored_schedule(stored, &fact.id, None, None, Some(path_id)) {
        return s.draws;
    }
    if let Some(d) = fact.path_draws.get(path_id) {
        return *d;
    }
    if let Some(s) = stored_schedule(stored, &fact.id, None, None, None) {
        return s.draws;
    }
    fact.draws
}

fn reader_path_draws(
    stored: &BTreeMap<StoredKey, &StoredSchedule>,
    fact: &Fact,
    space_id: &str,
    reader: &SpaceReader,
    path_id: &str,
) -> Draws {
    if let Some(s) = stored_schedule(stored, &fact.id, Some(space_id), Some(reader.id.as_str()), Some(path_id)) {
        return s.draws;
    }
    if let Some(d) = fact.path_draws.get(path_id) {
        return *d;
    }
    if let Some(s) = stored_schedule(stored, &fact.id, Some(space_id), Some(reader.id.as_str()), None) {
        return s.draws;
    }
    if let Some(d) = reader.draws {
        return d;
    }
    if let Some(s) = stored_schedule(stored, &fact.id, None, None, None) {
        return s.draws;
    }
    fact.draws
}

fn space_own_draws(
    stored: &BTreeMap<StoredKey, &StoredSchedule>,
    fact: &Fact,
    space: &SpaceInput,
    space_key: &str,
) -> Draws {
    if let Some(s) = stored_schedule(stored, &fact.id, Some(space.id.as_str()), None, None) {
        return s.draws;
    }
    if let Some(d) = fact.path_draws.get(space_key) {
        return *d;
    }
    space.draws
}

struct Due {
    due: i64,
    delay: i64,
    extra: i64,
    member_extra: i64,
}

/// Acceptance-based due used by identity/state/cleanup/time-boundary facts and every space path
/// (D-160/NOTIFICATIONS §5 rule 11: counted from acceptance, never `notify: now`, never the
/// switch's earlier time or late spread).
fn acceptance_due(
    input: &PlanInput,
    fact: &Fact,
    accepted_floor: i64,
    delay: DelayRange,
    extra_delay: DelayRange,
    draws: Draws,
) -> Due {
    let parts = notify::delay_parts(fact.notify, false, delay, extra_delay, &fact.member_extra, draws);
    let due = accepted_floor.saturating_add(input.settle_ms).saturating_add(parts.total());
    Due { due, delay: parts.delay, extra: parts.extra, member_extra: parts.member_extra }
}

/// `Cause::Switch`'s follow path: the shared `notify::due_at` rule, including occurred time,
/// late-arrival spread and the ceiling's `allow_now`. The path's acceptance floor is still the
/// `accepted_at` passed to `due_at`, so it is never lowered.
fn switch_due(input: &PlanInput, fact: &Fact, accepted_floor: i64, path: &PathInput, draws: Draws) -> Due {
    let allow_now = path.allow_now;
    let parts = notify::delay_parts(fact.notify, allow_now, path.delay, path.extra_delay, &fact.member_extra, draws);
    let ceiling =
        notify::Ceiling { delay: path.delay, extra_delay: path.extra_delay, allow_now, ..notify::Ceiling::default() };
    let due_at = notify::due_at(
        &ceiling,
        &notify::ScheduleIn {
            occurred_at: fact.occurred_at.unwrap_or(accepted_floor),
            accepted_at: accepted_floor,
            notify: fact.notify,
            settle_ms: input.settle_ms,
            member_extra: &fact.member_extra,
            draws,
        },
    );
    Due { due: due_at, delay: parts.delay, extra: parts.extra, member_extra: parts.member_extra }
}

fn follow_due(input: &PlanInput, fact: &Fact, accepted_floor: i64, path: &PathInput, draws: Draws) -> Due {
    if matches!(fact.cause, Cause::Switch) {
        switch_due(input, fact, accepted_floor, path, draws)
    } else {
        acceptance_due(input, fact, accepted_floor, path.delay, path.extra_delay, draws)
    }
}

fn narrow_planned(planned: &[Seen], allowed: &[PlannedAllowed]) -> Vec<Seen> {
    let mut out = Vec::new();
    for p in planned {
        let Some(verdict) = allowed.iter().find(|a| a.planned.same_place(p)) else { continue };
        if let Some(narrowed) = notify::narrow_entry(p, verdict.allowed.as_ref()) {
            out.push(narrowed);
        }
    }
    crate::sort::ord(&mut out);
    out.dedup();
    out
}

fn same_layer_entry(a: &SeenEntry, b: &SeenEntry) -> bool {
    match (a, b) {
        (
            SeenEntry::Subject { subject_type: at, subject_id: ai, .. },
            SeenEntry::Subject { subject_type: bt, subject_id: bi, .. },
        ) => at == bt && ai == bi,
        (SeenEntry::Someone, SeenEntry::Someone) => true,
        _ => false,
    }
}

fn narrow_layers(planned: &LayeredView, allowed: &[LayerPlannedAllowed]) -> LayeredView {
    let mut layers = Vec::new();
    for p_layer in &planned.layers {
        let mut entries = Vec::new();
        for p_entry in &p_layer.entries {
            let Some(verdict) =
                allowed.iter().find(|v| v.layer_id == p_layer.layer_id && same_layer_entry(&v.planned, p_entry))
            else {
                continue;
            };
            let Some(narrowed) = notify::narrow_layered_entry(p_entry, verdict.allowed.as_ref()) else { continue };
            if matches!(narrowed, SeenEntry::Someone) && entries.iter().any(|e| matches!(e, SeenEntry::Someone)) {
                continue;
            }
            entries.push(narrowed);
        }
        if !entries.is_empty() {
            layers.push(SeenLayer { layer_id: p_layer.layer_id.clone(), entries });
        }
    }
    LayeredView { layers }
}

/// Schedule and re-judge external identity releases (§10.2, D-197, D-531).
pub fn plan(input: &PlanInput) -> PlanOutput {
    plan_inner(input, |_| {})
}

/// Journal the exact path draws used by the planner. Retain disappeared paths as
/// lower bounds when a viewer changes grants while a fact is waiting.
pub fn plan_with_schedules(input: &PlanInput) -> (PlanOutput, Vec<StoredSchedule>) {
    let key = |s: &StoredSchedule| StoredKey {
        id: s.id.clone(),
        space: s.space.clone(),
        reader: s.reader.clone(),
        path: s.path.clone(),
    };
    let mut saved: BTreeMap<_, _> = input.stored.iter().map(|s| (key(s), s.clone())).collect();
    let output = plan_inner(input, |mut s| {
        let k = key(&s);
        if let Some(old) = saved.get(&k) {
            s.floor = s.floor.max(old.floor);
            s.due_at = s.due_at.max(old.due_at).max(s.floor);
            s.constraints = old.constraints.clone();
        }
        saved.insert(k, s);
    });
    (output, saved.into_values().collect())
}

fn plan_inner(input: &PlanInput, mut save: impl FnMut(StoredSchedule)) -> PlanOutput {
    let stored: BTreeMap<StoredKey, &StoredSchedule> = input
        .stored
        .iter()
        .map(|s| {
            (StoredKey { id: s.id.clone(), space: s.space.clone(), reader: s.reader.clone(), path: s.path.clone() }, s)
        })
        .collect();
    let mut releases: Vec<ReleaseAction> = Vec::new();
    let mut withheld: Vec<Withheld> = Vec::new();

    let mut facts: Vec<&Fact> = input.facts.iter().collect();
    facts.sort_by(|a, b| a.id.cmp(&b.id));
    for fact in facts {
        let mut record = |space: Option<&str>, reader: Option<&str>, path: Option<&str>, due_at, floor, draws| {
            save(StoredSchedule {
                id: fact.id.clone(),
                space: space.map(str::to_owned),
                reader: reader.map(str::to_owned),
                path: path.map(str::to_owned),
                due_at,
                floor,
                draws,
                constraints: Constraints::default(),
            });
        };
        let elig = &fact.eligibility;
        let ids_changed = elig.current != elig.old || elig.current != elig.pending;
        let follower_changed = fact.follower.changed();
        let spaces_changed = fact.spaces.values().any(Revision::changed);
        // Tracks old AND pending eligibility AND the full observables: a state-only, stuck-only,
        // layered-only or order-only change must never be dropped as a no-op just because the
        // subject-id sets agree; this holds on both follower and space paths.
        if !ids_changed && !follower_changed && !spaces_changed {
            continue;
        }
        let cleanup = fact.cleanup_reason.is_some()
            || (elig.current.is_empty() && (!elig.old.is_empty() || !elig.pending.is_empty()));

        let mut accepted_floor = fact.accepted_at;
        if let Some(boundary) = fact.boundary_at {
            accepted_floor = accepted_floor.max(boundary);
        }
        if let Some(expr) = &fact.boundary_condition {
            match super::condition::next_time_boundary(&input.time_rules, expr, fact.accepted_at) {
                Some(boundary) => accepted_floor = accepted_floor.max(boundary),
                None if matches!(fact.cause, Cause::TimeBoundary) => {
                    withheld.push(Withheld { id: fact.id.clone(), space: None, reason: "no_time_boundary".into() });
                    continue;
                }
                None => {}
            }
        }

        // Select the surviving journal draws before ANY path due is computed: a stored schedule's
        // draw is authoritative over Fact.draws, and a per-path/per-reader stored draw or a
        // caller path draw overrides it.
        let persisted = stored_schedule(&stored, &fact.id, None, None, None);
        let base_draws = persisted.map_or(fact.draws, |entry| entry.draws);
        let mut dues: Vec<PathDue> = Vec::new();
        let mut any_permitted = false;
        let mut floor_base = accepted_floor;
        for path in &input.paths {
            let matches_front = fact.front.is_none() || fact.front.as_deref() == Some(path.front.as_str());
            if !matches_front || !path.permitted {
                continue;
            }
            let draws = fact_path_draws(&stored, fact, &path.id);
            let computed = follow_due(input, fact, accepted_floor, path, draws);
            let mut effective_due = computed.due;
            let mut path_floor = computed.due;
            if let Some(s) = stored_schedule(&stored, &fact.id, None, None, Some(path.id.as_str())) {
                effective_due = effective_due.max(s.due_at).max(s.floor);
                path_floor = path_floor.max(s.floor);
            }
            floor_base = floor_base.max(path_floor);
            record(None, None, Some(&path.id), effective_due, path_floor, draws);
            dues.push(PathDue {
                path: path.id.clone(),
                kind: "follow".into(),
                front: path.front.clone(),
                permitted: true,
                due_at: effective_due,
                delay_ms: computed.delay,
                extra_ms: computed.extra,
                member_extra_ms: computed.member_extra,
            });
            any_permitted = true;
        }

        // Space front status is the source's Body front (NOTIFICATIONS §5 rule 11).
        let space_applies = fact.front.is_none() || fact.front.as_deref() == Some(BODY_FRONT);
        let mut admitted_spaces: BTreeSet<String> = BTreeSet::new();
        let mut space_withheld: Vec<Withheld> = Vec::new();
        if space_applies {
            for space in &input.spaces {
                let space_key = format!("space:{}", space.id);
                let admitted = space.permitted && !space.readers.iter().any(|reader| !reader.eligible);
                if !admitted {
                    if fact.spaces.contains_key(&space.id) {
                        let reason = if !space.permitted { "space_not_permitted" } else { "ineligible_reader" };
                        space_withheld.push(Withheld {
                            id: fact.id.clone(),
                            space: Some(space.id.clone()),
                            reason: reason.into(),
                        });
                    }
                    continue;
                }
                let own_draws = space_own_draws(&stored, fact, space, &space_key);
                let own = acceptance_due(input, fact, accepted_floor, space.delay, space.extra_delay, own_draws);
                let mut space_due = own.due;
                let mut space_floor = own.due;
                // Strictest reader: each reader's own per-viewer due over permitted follow paths,
                // including that reader's persisted aggregated and per-path due/floor.
                for reader in &space.readers {
                    if let Some(s) =
                        stored_schedule(&stored, &fact.id, Some(space.id.as_str()), Some(reader.id.as_str()), None)
                    {
                        space_due = space_due.max(s.due_at).max(s.floor);
                        space_floor = space_floor.max(s.floor);
                    }
                    for path in &reader.paths {
                        let matches_front = fact.front.is_none() || fact.front.as_deref() == Some(path.front.as_str());
                        if !matches_front || !path.permitted {
                            continue;
                        }
                        let rdraws = reader_path_draws(&stored, fact, &space.id, reader, &path.id);
                        // The space itself has an acceptance floor. A reader's follow still
                        // observes the switch schedule, including the late-arrival spread.
                        let rdue = follow_due(input, fact, accepted_floor, path, rdraws);
                        record(Some(&space.id), Some(&reader.id), Some(&path.id), rdue.due, rdue.due, rdraws);
                        space_due = space_due.max(rdue.due);
                        space_floor = space_floor.max(rdue.due);
                        if let Some(s) = stored_schedule(
                            &stored,
                            &fact.id,
                            Some(space.id.as_str()),
                            Some(reader.id.as_str()),
                            Some(path.id.as_str()),
                        ) {
                            space_due = space_due.max(s.due_at).max(s.floor);
                            space_floor = space_floor.max(s.floor);
                        }
                    }
                }
                // A space's persisted schedules (own or any reader/path) and the current viewer's
                // fact-level persisted schedules all lower-bound its revision; rebuilds keep the
                // strictest due even if the reader/path shape changed.
                for s in &input.stored {
                    if s.id == fact.id && (s.space.as_deref() == Some(space.id.as_str()) || s.space.is_none()) {
                        space_due = space_due.max(s.due_at).max(s.floor);
                        space_floor = space_floor.max(s.floor);
                    }
                }
                floor_base = floor_base.max(space_floor);
                record(Some(&space.id), None, None, space_due, space_floor, own_draws);
                dues.push(PathDue {
                    path: space.id.clone(),
                    kind: "space".into(),
                    front: BODY_FRONT.into(),
                    permitted: true,
                    due_at: space_due,
                    delay_ms: own.delay,
                    extra_ms: own.extra,
                    member_extra_ms: own.member_extra,
                });
                admitted_spaces.insert(space.id.clone());
                any_permitted = true;
            }
        }
        for space_id in fact.spaces.keys() {
            if admitted_spaces.contains(space_id) {
                continue;
            }
            if space_withheld.iter().any(|w| w.space.as_deref() == Some(space_id.as_str())) {
                continue;
            }
            let reason = if !space_applies {
                "not_body_front"
            } else if !input.spaces.iter().any(|s| &s.id == space_id) {
                "space_not_available"
            } else {
                "space_not_permitted"
            };
            space_withheld.push(Withheld { id: fact.id.clone(), space: Some(space_id.clone()), reason: reason.into() });
        }
        // Per-space withholding is independent of the global fact outcome.
        withheld.extend(space_withheld);

        if !any_permitted {
            // No permitted reveal path: keep the old interpretation or no new entry (§15.25).
            withheld.push(Withheld { id: fact.id.clone(), space: None, reason: "no_permitted_path".into() });
            continue;
        }

        let mut floor_out = floor_base;
        let mut due_out = floor_base;
        for path in &dues {
            due_out = due_out.max(path.due_at);
        }
        for s in &input.stored {
            if s.id == fact.id {
                floor_out = floor_out.max(s.floor);
                due_out = due_out.max(s.due_at);
            }
        }
        due_out = due_out.max(floor_out);
        dues.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.kind.cmp(&b.kind)));
        let space_observables: BTreeMap<String, Observable> = fact
            .spaces
            .iter()
            .filter(|(id, _)| admitted_spaces.contains(*id))
            .map(|(id, rev)| (id.clone(), rev.current.clone()))
            .collect();
        record(None, None, None, due_out, floor_out, base_draws);
        releases.push(ReleaseAction {
            id: fact.id.clone(),
            cause: fact.cause,
            cleanup_reason: fact.cleanup_reason,
            front: fact.front.clone(),
            accepted_floor,
            due_at: due_out,
            floor: floor_out,
            cleanup,
            eligible: elig.current.clone(),
            observable: fact.follower.current.clone(),
            space_observables,
            draws: base_draws,
            paths: dues,
        });
    }
    releases.sort_by(|a, b| a.due_at.cmp(&b.due_at).then_with(|| a.id.cmp(&b.id)));

    let mut pending_out: Vec<PendingAction> = Vec::new();
    let mut pending: Vec<&PendingReveal> = input.pending.iter().collect();
    pending.sort_by(|a, b| a.id.cmp(&b.id));
    for p in pending {
        let journal = stored_schedule(&stored, &p.id, None, None, None);
        let stored_p = p.stored.as_ref().or(journal);
        // Neither a stale journal nor a stale pending row can pull a reveal forward; both
        // schedules' due and floor participate (parent timing regression, adapted to typed views).
        let mut orig_due = p.due_at;
        let mut orig_floor = p.floor;
        for schedule in p.stored.iter().chain(journal) {
            orig_due = orig_due.max(schedule.due_at);
            orig_floor = orig_floor.max(schedule.floor);
        }
        let orig_draws = stored_p.map(|s| s.draws).unwrap_or(p.draws);
        let orig_constraints = stored_p.map(|s| s.constraints.clone()).unwrap_or_else(|| p.constraints.clone());
        let orig_due = orig_due.max(orig_floor);

        // D-531: loss-only narrowing over typed Seen/LayeredView with per-planned-entry
        // provenance; statuses only survive on named members still shown in the narrowed view.
        let view = narrow_planned(&p.planned, &p.planned_allowed);
        let layers = narrow_layers(&p.planned_layers, &p.planned_layers_allowed);
        let statuses = notify::narrow_states(&p.planned_statuses, &p.allowed_statuses, &p.before_statuses, &view);

        let before_empty = p.before.is_empty() && p.before_layers.layers.is_empty() && p.before_statuses.is_empty();
        if view == p.before && layers == p.before_layers && statuses == p.before_statuses {
            let reason = if before_empty { "nothing_left" } else { "unchanged" };
            pending_out.push(PendingAction::Drop { id: p.id.clone(), reason: reason.into() });
            continue;
        }
        let empty = view.is_empty() && layers.layers.is_empty() && statuses.is_empty();
        let removes_released = empty && !before_empty;
        // Keep the original due/floor/constraints/draws; an edit only moves the due later.
        let due_at = orig_due.max(p.schedule_floor.unwrap_or(orig_due)).max(orig_floor);
        save(StoredSchedule {
            id: p.id.clone(),
            space: None,
            reader: None,
            path: None,
            due_at,
            floor: orig_floor,
            draws: orig_draws,
            constraints: orig_constraints.clone(),
        });
        pending_out.push(PendingAction::Keep {
            id: p.id.clone(),
            front: p.front.clone(),
            view,
            layers,
            statuses,
            removes_released,
            due_at,
            floor: orig_floor,
            constraints: orig_constraints,
            draws: orig_draws,
        });
    }
    withheld.sort_by(|a, b| {
        a.id.cmp(&b.id).then_with(|| a.space.as_deref().unwrap_or("").cmp(b.space.as_deref().unwrap_or("")))
    });

    PlanOutput { releases, pending: pending_out, withheld }
}
