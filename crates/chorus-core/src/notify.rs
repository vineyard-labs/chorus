//! Switch-notification rules (NOTIFICATIONS.md §2–§5): who may see what, when it is revealed,
//! how the time is shown. Pure: randomness and "now" are passed in, so the server, tests and any
//! client preview agree exactly.
//!
//! The pipeline for one switch and one follower:
//! `effective ceiling → view (reveal) → diff vs. previous view → prefs → schedule → fuzz time`.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::front::{Entry, Level, Notify, SubjectType};

/// The three original layer IDs; every other layer ID is an independent custom layer (D-080).
pub const ORIGINAL_LAYERS: [&str; 3] = ["front", "cocon", "present"];

fn original(layer: &str) -> Option<Level> {
    match layer {
        "front" => Some(Level::Front),
        "cocon" => Some(Level::Cocon),
        "present" => Some(Level::Present),
        _ => None,
    }
}

const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;

// ─── ceiling (set by the followed account, §3) ───────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenSubjects {
    #[default]
    Omit,
    Someone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stacking {
    #[default]
    Collapse,
    Sequence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayRange {
    pub min_s: i64,
    pub max_s: i64,
}

impl DelayRange {
    /// A value in `[min, max]` seconds, as ms, from one random draw.
    pub fn draw_ms(self, r: u64) -> i64 {
        let (lo, hi) = (self.min_s.max(0), self.max_s.max(self.min_s.max(0)));
        let span = (hi - lo) as u64 * 1000 + 1;
        lo * 1000 + (r % span) as i64
    }
}

/// How the time of a switch is shown to a follower (§3 `time`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum TimeRule {
    Exact,
    Round {
        #[serde(default = "fifteen")]
        round_min: i64,
    },
    Jitter {
        #[serde(default = "fifteen")]
        jitter_min: i64,
    },
    PartOfDay,
    Hidden,
}
crate::tagged!(TimeRule, "mode");

fn fifteen() -> i64 {
    15
}

impl TimeRule {
    /// Higher = reveals more. Used to pick the most permissive among buckets.
    fn openness(self) -> i64 {
        match self {
            TimeRule::Exact => 10_000,
            TimeRule::Jitter { jitter_min } => 5_000 - jitter_min.clamp(0, 999),
            TimeRule::Round { round_min } => 4_000 - round_min.clamp(0, 999),
            TimeRule::PartOfDay => 1_000,
            TimeRule::Hidden => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    /// "HH:MM" local time.
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ceiling {
    pub switch_notifications: bool,
    pub levels: Vec<Level>,
    pub hidden_subjects: HiddenSubjects,
    pub announce_leaving: bool,
    pub delay: DelayRange,
    /// Added on top when a switch is sent with `notify: extra_delay`.
    pub extra_delay: DelayRange,
    pub allow_now: bool,
    pub time: TimeRule,
    pub stacking: Stacking,
    pub digest_only: bool,
    pub max_per_day: Option<u32>,
    pub quiet_hours: Option<QuietHours>,
    pub share_current_front: bool,
    pub share_history: bool,
    pub share_stats: bool,
    /// Additional fronts (not Body) this follower may see (D-084). Body needs no grant; a
    /// front's notification-layer selection alone grants nothing.
    pub fronts: Vec<String>,
    /// Custom layer IDs this follower may see. The original three stay governed by `levels`.
    pub layers: Vec<String>,
}

impl Ceiling {
    /// Whether entries in `layer` may be revealed at all.
    pub fn allows_layer(&self, layer: &str) -> bool {
        match original(layer) {
            Some(level) => self.levels.contains(&level),
            None => self.layers.iter().any(|l| l == layer),
        }
    }

    /// Is `sent_today` all the alerts a day may have (§2.12)?
    pub fn cap_reached(&self, sent_today: u32) -> bool {
        self.max_per_day.is_some_and(|most| sent_today >= most)
    }
}

impl Default for Ceiling {
    /// The "Gentle" preset (§3), which is the account default.
    fn default() -> Self {
        Ceiling {
            switch_notifications: true,
            levels: vec![Level::Front, Level::Cocon],
            hidden_subjects: HiddenSubjects::Omit,
            announce_leaving: false,
            delay: DelayRange { min_s: 300, max_s: 1200 },
            extra_delay: DelayRange { min_s: 1800, max_s: 7200 },
            allow_now: true,
            time: TimeRule::Round { round_min: 15 },
            stacking: Stacking::Collapse,
            digest_only: false,
            max_per_day: None,
            quiet_hours: None,
            share_current_front: true,
            share_history: false,
            share_stats: false,
            fronts: Vec::new(),
            layers: Vec::new(),
        }
    }
}

/// The Basic-UI presets (§3 table).
pub fn preset(name: &str) -> Option<Value> {
    let v = match name {
        "close" => serde_json::json!({
            "switch_notifications": true, "levels": ["front", "cocon", "present"], "announce_leaving": true,
            "delay": {"min_s": 0, "max_s": 0}, "time": {"mode": "exact"}, "digest_only": false,
        }),
        "gentle" => serde_json::json!({
            "switch_notifications": true, "levels": ["front", "cocon"], "delay": {"min_s": 300, "max_s": 1200},
            "time": {"mode": "round", "round_min": 15}, "digest_only": false,
        }),
        "private" => serde_json::json!({
            "switch_notifications": true, "levels": ["front"], "delay": {"min_s": 1800, "max_s": 5400},
            "time": {"mode": "part_of_day"}, "digest_only": false,
        }),
        "digest" => serde_json::json!({
            "switch_notifications": true, "levels": ["front"], "time": {"mode": "part_of_day"}, "digest_only": true,
        }),
        "off" => serde_json::json!({"switch_notifications": false}),
        _ => return None,
    };
    Some(v)
}

/// Field-wise "most permissive" of two partial ceilings (a follower in several buckets gets the
/// most open value each bucket grants, §3).
fn permissive(field: &str, a: &Value, b: &Value) -> Value {
    let t = |v: &Value| v.as_bool().unwrap_or(false);
    match field {
        "switch_notifications"
        | "announce_leaving"
        | "allow_now"
        | "share_current_front"
        | "share_history"
        | "share_stats" => Value::Bool(t(a) || t(b)),
        "digest_only" => Value::Bool(t(a) && t(b)),
        "levels" | "fronts" | "layers" => {
            let mut s: BTreeSet<String> = BTreeSet::new();
            for v in [a, b] {
                for l in v.as_array().into_iter().flatten() {
                    if let Some(l) = l.as_str() {
                        s.insert(l.to_string());
                    }
                }
            }
            Value::Array(s.into_iter().map(Value::String).collect())
        }
        "hidden_subjects" => {
            if a == "someone" || b == "someone" {
                "someone".into()
            } else {
                "omit".into()
            }
        }
        "stacking" => {
            if a == "sequence" || b == "sequence" {
                "sequence".into()
            } else {
                "collapse".into()
            }
        }
        "delay" | "extra_delay" => {
            let g = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(i64::MAX);
            serde_json::json!({"min_s": g(a, "min_s").min(g(b, "min_s")), "max_s": g(a, "max_s").min(g(b, "max_s"))})
        }
        "time" => {
            let open = |v: &Value| crate::json::from_value::<TimeRule>(v.clone()).map(TimeRule::openness).unwrap_or(-1);
            if open(a) >= open(b) { a.clone() } else { b.clone() }
        }
        "max_per_day" | "quiet_hours" => {
            // null (no limit / no quiet hours) is the most open
            if a.is_null() || b.is_null() {
                Value::Null
            } else if field == "max_per_day" {
                Value::from(a.as_u64().unwrap_or(0).max(b.as_u64().unwrap_or(0)))
            } else {
                a.clone()
            }
        }
        _ => a.clone(),
    }
}

/// Effective ceiling for one follower: follow override → most permissive among the follower's
/// buckets → account default → built-in default. Inputs are the stored partial JSON objects.
pub fn effective_ceiling(account_default: &Value, buckets: &[&Value], follow_override: &Value) -> Ceiling {
    let mut out: Map<String, Value> = match serde_json::to_value(Ceiling::default()) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    fn layer(out: &mut Map<String, Value>, v: &Value) {
        if let Some(o) = v.as_object() {
            for (k, x) in o {
                out.insert(k.clone(), x.clone());
            }
        }
    }
    layer(&mut out, account_default);
    // A bucket that leaves a field unset inherits the account default for it, so the default takes
    // part in the "most permissive" fold for every field any bucket sets.
    let mut from_buckets: Map<String, Value> = Map::new();
    let set: BTreeSet<&String> =
        buckets.iter().flat_map(|b| b.as_object().into_iter().flatten().map(|(k, _)| k)).collect();
    for k in set {
        let inherited = out.get(k.as_str()).cloned().unwrap_or(Value::Null);
        let mut acc: Option<Value> = None;
        for b in buckets {
            let x = b.get(k.as_str()).cloned().unwrap_or_else(|| inherited.clone());
            acc = Some(match acc {
                Some(prev) => permissive(k, &prev, &x),
                None => x,
            });
        }
        if let Some(v) = acc {
            from_buckets.insert(k.clone(), v);
        }
    }
    layer(&mut out, &Value::Object(from_buckets));
    layer(&mut out, follow_override);
    crate::json::from_value(Value::Object(out)).unwrap_or_default()
}

// ─── member policy and follower prefs (§2.4, §4) ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Announce {
    #[default]
    Everyone,
    Nobody,
    Buckets(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberPolicy {
    pub announce: Announce,
    pub announce_leaving: bool,
    pub extra_delay_range: Option<DelayRange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", content = "ids", rename_all = "snake_case")]
pub enum SubjectFilter {
    #[default]
    All,
    Only(Vec<String>),
    Except(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    #[default]
    Each,
    DigestHourly,
    DigestDaily,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietBehaviour {
    #[default]
    Hold,
    Drop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub enabled: bool,
    pub subjects: SubjectFilter,
    pub levels: Vec<Level>,
    pub switch_outs: bool,
    pub delivery: Delivery,
    pub digest_time: String,
    pub quiet_hours: Option<QuietHours>,
    pub quiet_behaviour: QuietBehaviour,
    pub mute_until: Option<i64>,
    /// Granted custom layers the follower wants pinged about (none by default); the original
    /// three use `levels`.
    pub layers: Vec<String>,
    /// The follower's UTC offset (minutes) for their own `quiet_hours` and `digest_time`, set by
    /// their client when it saves prefs. Without it, the switch's (system's) offset is used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz_offset_min: Option<i32>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            enabled: true,
            subjects: SubjectFilter::All,
            levels: vec![Level::Front],
            switch_outs: false,
            delivery: Delivery::Each,
            digest_time: "20:00".into(),
            quiet_hours: None,
            quiet_behaviour: QuietBehaviour::Hold,
            mute_until: None,
            layers: Vec::new(),
            tz_offset_min: None,
        }
    }
}

// ─── the follower's view (§5) ────────────────────────────────────────────────

/// One thing a follower may know is in front. `level` is a layer ID: the original three keep
/// their legacy strings, so stored views stay readable; custom layers keep their own IDs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum Seen {
    Subject {
        subject_type: SubjectType,
        subject_id: String,
        level: String,
        is_primary: bool,
    },
    /// A hidden subject shown as "someone" (ceiling `hidden_subjects: someone`).
    Someone {
        level: String,
    },
}
crate::tagged!(Seen, "t");

impl Seen {
    pub fn level(&self) -> &str {
        match self {
            Seen::Subject { level, .. } | Seen::Someone { level } => level,
        }
    }

    /// Is this named entry `e`, in the same layer? Who is primary doesn't matter.
    pub fn is_at(&self, e: &crate::front_system::Presence) -> bool {
        matches!(self, Seen::Subject { subject_type, subject_id, level, .. }
            if *subject_type == e.subject_type && *subject_id == e.subject_id && *level == e.layer_id)
    }

    /// The same someone in the same layer, primary or not.
    pub fn same_place(&self, other: &Seen) -> bool {
        id_of(self) == id_of(other)
            && self.level() == other.level()
            && match (self, other) {
                (Seen::Subject { subject_type: a, .. }, Seen::Subject { subject_type: b, .. }) => a == b,
                _ => true,
            }
    }
}

/// Everything about the followed account the view needs.
pub struct Audience<'a> {
    pub ceiling: &'a Ceiling,
    /// Buckets the follower is in (for `announce: {buckets: …}`).
    pub follower_buckets: &'a BTreeSet<String>,
    /// member id → policy (missing = announce to everyone).
    pub policies: &'a BTreeMap<String, MemberPolicy>,
}

impl Audience<'_> {
    /// The announcement rules that actually apply to this follower. Edits to another
    /// bucket in the announce list need not disturb this follower's waiting switches.
    pub fn member_rules(&self, id: &str) -> MemberRules {
        let policy = self.policies.get(id);
        let visible = match policy.map(|p| &p.announce) {
            None | Some(Announce::Everyone) => true,
            Some(Announce::Nobody) => false,
            Some(Announce::Buckets(b)) => b.iter().any(|x| self.follower_buckets.contains(x)),
        };
        MemberRules {
            visible,
            leaving: policy.is_none_or(|p| p.announce_leaving || p.announce == Announce::Everyone),
            extra: policy.and_then(|p| p.extra_delay_range),
        }
    }
}

#[derive(Serialize)]
pub struct MemberRules {
    pub visible: bool,
    pub leaving: bool,
    pub extra: Option<DelayRange>,
}

/// What a follower may know is in front (the reveal, independent of their own prefs).
/// Empty when the ceiling shares nothing.
pub fn view(front: &[Entry], a: &Audience) -> Vec<Seen> {
    let layered: Vec<crate::front_system::Presence> = front
        .iter()
        .map(|e| crate::front_system::Presence {
            subject_type: e.subject_type,
            subject_id: e.subject_id.clone(),
            layer_id: e.level.as_str().into(),
            is_primary: e.is_primary,
        })
        .collect();
    view_layers(&layered, a)
}

/// [`view`] over independent layer IDs: original layers pass `levels`, custom ones `layers`.
pub fn view_layers(front: &[crate::front_system::Presence], a: &Audience) -> Vec<Seen> {
    let c = a.ceiling;
    if !c.switch_notifications && !c.share_current_front {
        return Vec::new();
    }
    let mut out: Vec<Seen> = Vec::new();
    for e in front {
        if !c.allows_layer(&e.layer_id) {
            continue;
        }
        let visible = e.subject_type != SubjectType::Member || a.member_rules(&e.subject_id).visible;
        if visible {
            out.push(Seen::Subject {
                subject_type: e.subject_type,
                subject_id: e.subject_id.clone(),
                level: e.layer_id.clone(),
                is_primary: e.is_primary,
            });
        } else if c.hidden_subjects == HiddenSubjects::Someone {
            let s = Seen::Someone { level: e.layer_id.clone() };
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    crate::sort::ord(&mut out);
    out
}

/// The shared D-531 one-entry predicate. `planned` is the exact waiting entry and `allowed` is
/// the per-entry verdict for it (or `None` when the recheck drops it). Layer equality is part of
/// the rule; a named subject keeps its planned order/primary flag, or becomes `Someone` in its
/// own layer when the verdict is anonymous; a planned `Someone` never gets a name back. Both
/// [`narrow`] and the pure release planner use this one predicate, so one unrelated `Someone`
/// can never anonymize a different planned entry.
pub fn narrow_entry(planned: &Seen, allowed: Option<&Seen>) -> Option<Seen> {
    let allowed = allowed?;
    match (planned, allowed) {
        (
            Seen::Subject { subject_type, subject_id, level, .. },
            Seen::Subject { subject_type: at, subject_id: aid, level: al, .. },
        ) if subject_type == at && subject_id == aid && level == al => Some(planned.clone()),
        (Seen::Subject { subject_type, level, .. }, Seen::Someone { level: al })
            if *subject_type == SubjectType::Member && level == al =>
        {
            Some(Seen::Someone { level: level.clone() })
        }
        (Seen::Someone { level }, Seen::Someone { level: al }) if level == al => Some(planned.clone()),
        _ => None,
    }
}

/// The layered (D-267) form of [`narrow_entry`]: same layer/identity guard, planned primary and
/// stuck flags preserved, a named member subject may become `Someone`, and `Someone` never
/// gets a name back.
pub fn narrow_layered_entry(planned: &SeenEntry, allowed: Option<&SeenEntry>) -> Option<SeenEntry> {
    let allowed = allowed?;
    match (planned, allowed) {
        (
            SeenEntry::Subject { subject_type, subject_id, .. },
            SeenEntry::Subject { subject_type: at, subject_id: aid, .. },
        ) if subject_type == at && subject_id == aid => Some(planned.clone()),
        (SeenEntry::Subject { subject_type, .. }, SeenEntry::Someone) if *subject_type == SubjectType::Member => {
            Some(SeenEntry::Someone)
        }
        (SeenEntry::Someone, SeenEntry::Someone) => Some(planned.clone()),
        _ => None,
    }
}

/// NOTIFICATIONS §5 rule 10. Only named members carry state, never Someone.
pub fn states_in(
    all: &BTreeMap<String, crate::member_state::Shared>,
    view: &[Seen],
) -> BTreeMap<String, crate::member_state::Shared> {
    view.iter()
        .filter_map(|s| match s {
            Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => {
                all.get(subject_id).map(|state| (subject_id.clone(), state.clone()))
            }
            _ => None,
        })
        .collect()
}

/// D-531. A state already shown stays until its own change is due. A new state
/// must still be allowed unchanged, except that deleted tags can fall away.
pub fn narrow_states(
    planned: &BTreeMap<String, crate::member_state::Shared>,
    allowed: &BTreeMap<String, crate::member_state::Shared>,
    before: &BTreeMap<String, crate::member_state::Shared>,
    view: &[Seen],
) -> BTreeMap<String, crate::member_state::Shared> {
    let mut states = states_in(planned, view);
    states.retain(|member, state| {
        if before.get(member) == Some(state) {
            return true;
        }
        let Some(now) = allowed.get(member) else { return false };
        if now.note != state.note || !now.tags.iter().all(|tag| state.tags.contains(tag)) {
            return false;
        }
        state.tags.clone_from(&now.tags);
        true
    });
    states
}

/// D-531: a waiting view as the rules are now. It only takes away: an entry goes, or a name
/// becomes "someone"; nobody comes in and no name comes back.
pub fn narrow<'a>(planned: impl IntoIterator<Item = &'a Seen>, a: &Audience) -> Vec<Seen> {
    let c = a.ceiling;
    let mut out: Vec<Seen> = Vec::new();
    if !c.switch_notifications && !c.share_current_front {
        return out;
    }
    for e in planned.into_iter().filter(|e| c.allows_layer(e.level())) {
        let named = match e {
            Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => a.member_rules(subject_id).visible,
            Seen::Subject { .. } => true,
            Seen::Someone { .. } => false,
        };
        let allowed = if named {
            Some(e.clone())
        } else if c.hidden_subjects == HiddenSubjects::Someone {
            Some(Seen::Someone { level: e.level().into() })
        } else {
            None
        };
        if let Some(entry) = narrow_entry(e, allowed.as_ref()) {
            out.push(entry);
        }
    }
    crate::sort::ord(&mut out);
    out.dedup();
    out
}

/// D-531: the view to plan after a change: whoever of `known` (who the follower was to have last)
/// is still in `front`, whatever the rules say of them today ([`narrow`] does that when it is
/// shown), and `placed`, whom this very change may bring in, as the rules allow now. An unnamed
/// someone stays while anyone else unnamed is in that layer.
pub fn plan(
    known: &[Seen],
    placed: &[crate::front_system::Presence],
    front: &[crate::front_system::Presence],
    a: &Audience,
) -> Vec<Seen> {
    let mut view: Vec<Seen> = front
        .iter()
        .filter(|e| known.iter().any(|k| k.is_at(e)))
        .map(|e| Seen::Subject {
            subject_type: e.subject_type,
            subject_id: e.subject_id.clone(),
            level: e.layer_id.clone(),
            is_primary: e.is_primary,
        })
        .collect();
    let new: Vec<_> = placed.iter().filter(|e| !view.iter().any(|v| v.is_at(e))).cloned().collect();
    view.extend(view_layers(&new, a));
    for k in known.iter().filter(|k| matches!(k, Seen::Someone { .. })) {
        let unnamed = |e: &crate::front_system::Presence| {
            e.subject_type == SubjectType::Member && e.layer_id == k.level() && !view.iter().any(|v| v.is_at(e))
        };
        if front.iter().any(unnamed) {
            view.push(k.clone());
        }
    }
    crate::sort::ord(&mut view);
    view.dedup();
    view
}

/// §7.1 (D-267): one front as a follower sees it, layer by layer, stored beside the flat list. Each
/// granted layer with at least one entry appears once, in the account's layer order (`layer_order`);
/// a layer id absent from it goes after the listed ones, ordered by id.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LayeredView {
    pub layers: Vec<SeenLayer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenLayer {
    pub layer_id: String,
    /// This layer's entries in front entry order, one per subject; `Someone` at most once.
    pub entries: Vec<SeenEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeenEntry {
    Subject { subject_type: SubjectType, subject_id: String, is_primary: bool, stuck: bool },
    Someone,
}

/// §7.1 (D-267): [`view_layers`]'s input, layer by layer. `pool` is already trimmed to granted
/// layers and by `one_shown_external(r, Surface::Reveal)`, the same input the flat view gets, so no
/// suppression happens here. `stuck` is false until `notifier` sets it per (subject, layer) (§7.4).
pub fn view_layered(pool: &[crate::front_system::Presence], layer_order: &[String], a: &Audience) -> LayeredView {
    let c = a.ceiling;
    if !c.switch_notifications && !c.share_current_front {
        return LayeredView::default();
    }
    let mut by_layer: BTreeMap<&str, Vec<SeenEntry>> = BTreeMap::new();
    for e in pool {
        if !c.allows_layer(&e.layer_id) {
            continue;
        }
        // §7.1: a layer appears only with at least one entry, so the layer is created when an entry
        // is pushed — never before the visibility test (an `omit` layer whose every member is hidden
        // must not surface as an empty SeenLayer).
        let visible = e.subject_type != SubjectType::Member || a.member_rules(&e.subject_id).visible;
        if visible {
            let entries = by_layer.entry(e.layer_id.as_str()).or_default();
            // One entry per subject per layer (§10.1 invariant 14).
            if entries.iter().any(|x| matches!(x, SeenEntry::Subject { subject_id, .. } if *subject_id == e.subject_id))
            {
                continue;
            }
            entries.push(SeenEntry::Subject {
                subject_type: e.subject_type,
                subject_id: e.subject_id.clone(),
                is_primary: e.is_primary,
                stuck: false,
            });
        } else if c.hidden_subjects == HiddenSubjects::Someone {
            let entries = by_layer.entry(e.layer_id.as_str()).or_default();
            if !entries.iter().any(|x| matches!(x, SeenEntry::Someone)) {
                entries.push(SeenEntry::Someone);
            }
        }
    }
    let mut layers = Vec::with_capacity(by_layer.len());
    for id in layer_order {
        if let Some(entries) = by_layer.remove(id.as_str()) {
            layers.push(SeenLayer { layer_id: id.clone(), entries });
        }
    }
    // A layer the account's order does not name goes last, by id.
    for (id, entries) in by_layer {
        layers.push(SeenLayer { layer_id: id.to_string(), entries });
    }
    LayeredView { layers }
}

/// What changed between two views, as the follower's prefs and the leaving rules allow.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize)]
pub struct Diff {
    pub arrived: Vec<Seen>,
    pub left: Vec<Seen>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.arrived.is_empty() && self.left.is_empty()
    }
}

fn id_of(s: &Seen) -> Option<&str> {
    match s {
        Seen::Subject { subject_id, .. } => Some(subject_id),
        Seen::Someone { .. } => None,
    }
}

/// `groups` maps a group id to its member ids, so prefs can name a subsystem.
pub fn wanted(s: &Seen, prefs: &Prefs, groups: &BTreeMap<String, BTreeSet<String>>) -> bool {
    let wants_layer = match original(s.level()) {
        Some(level) => prefs.levels.contains(&level),
        None => prefs.layers.iter().any(|l| l == s.level()),
    };
    if !wants_layer {
        return false;
    }
    let covers = |ids: &[String]| {
        id_of(s).is_some_and(|id| ids.iter().any(|x| x == id || groups.get(x).is_some_and(|g| g.contains(id))))
    };
    match &prefs.subjects {
        SubjectFilter::All => true,
        SubjectFilter::Only(ids) => covers(ids),
        SubjectFilter::Except(ids) => !covers(ids),
    }
}

/// The notification-worthy part of a view change for this follower.
pub fn diff(
    before: &[Seen],
    after: &[Seen],
    a: &Audience,
    prefs: &Prefs,
    groups: &BTreeMap<String, BTreeSet<String>>,
) -> Diff {
    let key = |s: &Seen| match s {
        Seen::Subject { subject_type, subject_id, level, .. } => {
            (Some((*subject_type, subject_id.clone())), level.clone())
        }
        Seen::Someone { level } => (None, level.clone()),
    };
    let had: BTreeSet<_> = crate::sort::set(before.iter().map(key));
    let has: BTreeSet<_> = crate::sort::set(after.iter().map(key));
    let arrived = after.iter().filter(|s| !had.contains(&key(s)) && wanted(s, prefs, groups)).cloned().collect();
    let leaving_ok = a.ceiling.announce_leaving && prefs.switch_outs;
    let left = before
        .iter()
        .filter(|s| !has.contains(&key(s)) && leaving_ok && wanted(s, prefs, groups))
        .filter(|s| match s {
            Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => a.member_rules(subject_id).leaving,
            _ => true,
        })
        .cloned()
        .collect();
    Diff { arrived, left }
}

// ─── scheduling (§2.7, §6) ───────────────────────────────────────────────────

/// Random draws for one (switch, follower), drawn once from a CSPRNG and persisted (restarts
/// don't redraw).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draws {
    pub delay: u64,
    pub extra: u64,
    pub late: u64,
    pub jitter: u64,
}

pub struct ScheduleIn<'a> {
    pub occurred_at: i64,
    /// When the server accepted the switch.
    pub accepted_at: i64,
    pub notify: Notify,
    pub settle_ms: i64,
    /// Per-member extra delays of the subjects that arrived (the largest applies).
    pub member_extra: &'a [DelayRange],
    pub draws: Draws,
}

pub const DEFAULT_SETTLE_MS: i64 = 15_000;
const LATE_SPREAD_MS: u64 = 120_000;

/// The pieces of one reveal's delay: base range, extra-delay range (only for `notify:
/// extra_delay`) and the largest member extra range. Shared by [`due_at`] and the pure release
/// planner so both draw from the same persisted draws in the same way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DelayParts {
    pub delay: i64,
    pub extra: i64,
    pub member_extra: i64,
}

impl DelayParts {
    pub fn total(self) -> i64 {
        self.delay + self.extra + self.member_extra
    }
}

/// Compute the delay pieces for one reveal. `allow_now` is the ceiling's (or path's) permission
/// for `notify: now`; it only applies when `notify == Notify::Now`. Existing `due_at` semantics
/// are preserved exactly.
pub fn delay_parts(
    notify: Notify,
    allow_now: bool,
    delay: DelayRange,
    extra_delay: DelayRange,
    member_extra: &[DelayRange],
    draws: Draws,
) -> DelayParts {
    let delay_ms = if notify == Notify::Now && allow_now { 0 } else { delay.draw_ms(draws.delay) };
    let extra_ms = if notify == Notify::ExtraDelay { extra_delay.draw_ms(draws.extra) } else { 0 };
    let member_ms =
        member_extra.iter().max_by_key(|r| (r.max_s, r.min_s)).map_or(0, |m| m.draw_ms(draws.extra.rotate_left(17)));
    DelayParts { delay: delay_ms, extra: extra_ms, member_extra: member_ms }
}

/// `due_at`: when this switch is revealed to (and, if wanted, notifies) the follower.
pub fn due_at(c: &Ceiling, s: &ScheduleIn) -> i64 {
    let parts = delay_parts(s.notify, c.allow_now, c.delay, c.extra_delay, s.member_extra, s.draws);
    let delay = parts.total();
    let due = s.occurred_at + s.settle_ms + delay;
    let earliest = s.accepted_at + s.settle_ms;
    if due < s.accepted_at {
        // already past on arrival (offline phone): deliver soon, spread out so a backlog doesn't
        // flood (§6)
        earliest + (s.draws.late % LATE_SPREAD_MS) as i64
    } else {
        // live: the full settle counts from acceptance, whatever the network latency was
        due.max(earliest)
    }
}

/// A pending item for the same (follower, account), for supersede decisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: String,
    pub due_at: i64,
}

/// §2.8: `collapse` cancels older pending items (the new one describes the latest state);
/// `sequence` keeps them and pushes the new one after the last, preserving order.
pub fn supersede(stacking: Stacking, pending: &[Pending], due: i64) -> (Vec<String>, i64) {
    match stacking {
        Stacking::Collapse => (pending.iter().map(|p| p.id.clone()).collect(), due),
        Stacking::Sequence => {
            let last = pending.iter().map(|p| p.due_at).max();
            (Vec::new(), last.map_or(due, |l| due.max(l + 1000)))
        }
    }
}

// ─── quiet hours, digests, routing (§2.10–§2.12) ─────────────────────────────

fn hhmm(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (i64, i64) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * HOUR + m * MIN)
}

/// Local midnight (as UTC ms) of the day containing `t`.
fn local_day_start(t: i64, tz_offset_min: i32) -> i64 {
    let off = tz_offset_min as i64 * MIN;
    (t + off).div_euclid(DAY) * DAY - off
}

/// If `t` falls inside the quiet window, when it ends; else `None`. Windows may cross midnight.
pub fn quiet_until(t: i64, q: &QuietHours, tz_offset_min: i32) -> Option<i64> {
    let (from, to) = (hhmm(&q.from)?, hhmm(&q.to)?);
    if from == to {
        return None;
    }
    let day = local_day_start(t, tz_offset_min);
    let at = t - day;
    if from < to {
        (at >= from && at < to).then_some(day + to)
    } else if at >= from {
        Some(day + DAY + to)
    } else {
        (at < to).then_some(day + to)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "route", rename_all = "snake_case")]
pub enum Route {
    /// Notify at `at`.
    Deliver { at: i64 },
    /// Add to the digest going out at `at`.
    Digest { at: i64 },
    /// Reveal only (no ping): muted, silent, filtered or dropped by quiet hours.
    RevealOnly,
}

pub struct RouteIn<'a> {
    pub due_at: i64,
    pub notify: Notify,
    pub diff_empty: bool,
    pub sent_today: u32,
    pub tz_offset_min: i32,
    pub digest_draw: u64,
    pub ceiling: &'a Ceiling,
    pub prefs: &'a Prefs,
}

/// Next digest time at/after `t`: hourly on the hour, or daily at `digest_time` ± 0–20 min.
pub fn next_digest(t: i64, daily: bool, digest_time: &str, tz_offset_min: i32, draw: u64) -> i64 {
    let spread = (draw % (20 * MIN as u64)) as i64;
    if !daily {
        return (t.div_euclid(HOUR) + 1) * HOUR;
    }
    let at = hhmm(digest_time).unwrap_or(20 * HOUR);
    let day = local_day_start(t, tz_offset_min);
    let today = day + at + spread;
    if today >= t { today } else { today + DAY }
}

/// Deliver, digest or reveal-only, after quiet hours, mute, digests and the daily cap.
pub fn route(r: &RouteIn) -> Route {
    let (c, p) = (r.ceiling, r.prefs);
    if !c.switch_notifications || !p.enabled || r.notify == Notify::Silent || r.diff_empty {
        return Route::RevealOnly;
    }
    if p.mute_until.is_some_and(|m| m > r.due_at) {
        return Route::RevealOnly;
    }
    // the ceiling's windows are the system's local time; the follower's own are theirs
    let follower_tz = p.tz_offset_min.unwrap_or(r.tz_offset_min);
    let daily = matches!(p.delivery, Delivery::DigestDaily) || c.digest_only;
    let over_cap = c.cap_reached(r.sent_today);
    if daily || over_cap || matches!(p.delivery, Delivery::DigestHourly) {
        let at = next_digest(r.due_at, daily || over_cap, &p.digest_time, follower_tz, r.digest_draw);
        return Route::Digest { at };
    }
    // the stricter of the two quiet windows wins: hold until the later end
    let hold = [(c.quiet_hours.as_ref(), r.tz_offset_min), (p.quiet_hours.as_ref(), follower_tz)]
        .into_iter()
        .filter_map(|(q, tz)| quiet_until(r.due_at, q?, tz))
        .max();
    match hold {
        Some(_) if p.quiet_behaviour == QuietBehaviour::Drop => Route::RevealOnly,
        Some(end) => Route::Deliver { at: end },
        None => Route::Deliver { at: r.due_at },
    }
}

// ─── the displayed time (§2.9) ───────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartOfDay {
    Night,
    Morning,
    Afternoon,
    Evening,
}

/// The time a follower sees. `at` orders items (and is what `displayed_since` stores);
/// `precision` tells the client how to render it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Displayed {
    #[serde(default)]
    pub at: Option<i64>,
    pub precision: Precision,
    #[serde(default)]
    pub part: Option<PartOfDay>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Exact,
    Approx,
    PartOfDay,
    None,
}

fn part_of(t: i64, tz_offset_min: i32) -> (PartOfDay, i64) {
    let day = local_day_start(t, tz_offset_min);
    let h = (t - day) / HOUR;
    let (part, start_h) = match h {
        0..=4 => (PartOfDay::Night, 0),
        5..=11 => (PartOfDay::Morning, 5),
        12..=16 => (PartOfDay::Afternoon, 12),
        17..=21 => (PartOfDay::Evening, 17),
        _ => (PartOfDay::Night, 22),
    };
    (part, day + start_h * HOUR)
}

/// Fuzz the real switch time `t` for display. Guarantees `at ≤ delivered_at` and, given the
/// previous displayed time for this (follower, account), `at ≥ previous` (non-decreasing).
pub fn displayed(
    t: i64,
    delivered_at: i64,
    rule: TimeRule,
    tz_offset_min: i32,
    previous: Option<i64>,
    draw: u64,
) -> Displayed {
    let clamp = |x: i64| {
        let x = x.min(delivered_at);
        previous.map_or(x, |p| x.max(p.min(delivered_at)))
    };
    match rule {
        TimeRule::Exact => Displayed { at: Some(clamp(t)), precision: Precision::Exact, part: None },
        TimeRule::Round { round_min } => {
            let step = round_min.max(1) * MIN;
            Displayed { at: Some(clamp(t.div_euclid(step) * step)), precision: Precision::Approx, part: None }
        }
        TimeRule::Jitter { jitter_min } => {
            let j = jitter_min.max(0) * MIN;
            let offset = (draw % (2 * j as u64 + 1)) as i64 - j;
            // whole minutes, so the shown time doesn't look suspiciously precise
            let x = (t + offset).div_euclid(MIN) * MIN;
            Displayed { at: Some(clamp(x)), precision: Precision::Approx, part: None }
        }
        TimeRule::PartOfDay => {
            let at = clamp(part_of(t, tz_offset_min).1);
            Displayed { at: Some(at), precision: Precision::PartOfDay, part: Some(part_of(at, tz_offset_min).0) }
        }
        TimeRule::Hidden => Displayed { at: previous, precision: Precision::None, part: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(id: &str, level: Level) -> Entry {
        Entry { subject_type: SubjectType::Member, subject_id: id.into(), level, is_primary: false }
    }

    #[test]
    fn ceiling_layers_and_buckets_are_most_permissive() {
        let default = json!({"delay": {"min_s": 600, "max_s": 1800}, "time": {"mode": "part_of_day"}});
        let close =
            json!({"delay": {"min_s": 0, "max_s": 60}, "levels": ["front"], "time": {"mode": "round", "round_min": 5}});
        let other = json!({"levels": ["cocon"], "time": {"mode": "round", "round_min": 30}, "digest_only": true});
        let c = effective_ceiling(&default, &[&close, &other], &json!({}));
        assert_eq!(c.delay, DelayRange { min_s: 0, max_s: 60 });
        assert_eq!(c.levels.iter().collect::<BTreeSet<_>>(), BTreeSet::from([&Level::Front, &Level::Cocon]));
        assert_eq!(c.time, TimeRule::Round { round_min: 5 });
        assert!(!c.digest_only); // the other bucket inherits the default (false), which is more open
        let c = effective_ceiling(&default, &[&other], &json!({}));
        assert!(c.digest_only);
        // a per-follow override wins over everything
        let c = effective_ceiling(&default, &[&close], &json!({"switch_notifications": false}));
        assert!(!c.switch_notifications);
        // no input → the Gentle default
        assert_eq!(effective_ceiling(&json!({}), &[], &json!({})), Ceiling::default());
    }

    #[test]
    fn custom_layers_and_front_grants_are_explicit_and_merge_as_unions() {
        let p = |id: &str, layer: &str| crate::front_system::Presence {
            subject_type: SubjectType::Member,
            subject_id: id.into(),
            layer_id: layer.into(),
            is_primary: false,
        };
        let c = effective_ceiling(&json!({}), &[], &json!({}));
        assert!(c.fronts.is_empty() && c.layers.is_empty(), "nothing beyond Body is granted by default");
        let (buckets, policies) = (BTreeSet::new(), BTreeMap::new());
        let front = [p("kai", "front"), p("rin", "quiet"), p("ash", "present")];
        let shown = |c: &Ceiling| {
            view_layers(&front, &Audience { ceiling: c, follower_buckets: &buckets, policies: &policies })
        };
        assert_eq!(shown(&c).iter().map(Seen::level).collect::<Vec<_>>(), vec!["front"]);
        // a custom layer needs its own grant, even when every original level is shared
        let c =
            effective_ceiling(&json!({"levels": ["front", "cocon", "present"], "layers": ["quiet"]}), &[], &json!({}));
        let levels: BTreeSet<_> = shown(&c).iter().map(|s| s.level().to_string()).collect();
        assert_eq!(levels, BTreeSet::from(["front".into(), "present".into(), "quiet".into()]));
        let a = json!({"fronts": ["head"], "layers": ["quiet"]});
        let b = json!({"fronts": ["dream"]});
        let c = effective_ceiling(&json!({}), &[&a, &b], &json!({}));
        assert_eq!(c.fronts, vec!["dream", "head"]);
        assert_eq!(c.layers, vec!["quiet"]);
        // pings for a custom layer are opt-in; reveal is not
        let quiet = Seen::Subject {
            subject_type: SubjectType::Member,
            subject_id: "rin".into(),
            level: "quiet".into(),
            is_primary: false,
        };
        let mut prefs = Prefs::default();
        assert!(!wanted(&quiet, &prefs, &BTreeMap::new()));
        prefs.layers = vec!["quiet".into()];
        assert!(wanted(&quiet, &prefs, &BTreeMap::new()));
        // stored legacy views keep their exact JSON
        let legacy = json!({"t": "subject", "subject_type": "member", "subject_id": "kai", "level": "front", "is_primary": true});
        let seen: Seen = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(&seen).unwrap(), legacy);
    }

    #[test]
    fn presets_parse() {
        for p in ["close", "gentle", "private", "digest", "off"] {
            let c = effective_ceiling(&preset(p).unwrap(), &[], &json!({}));
            assert_eq!(c.switch_notifications, p != "off", "{p}");
        }
    }

    #[test]
    fn view_hides_members_and_levels() {
        let ceiling = Ceiling { hidden_subjects: HiddenSubjects::Someone, ..Ceiling::default() };
        let mut policies = BTreeMap::new();
        policies.insert("rin".to_string(), MemberPolicy { announce: Announce::Nobody, ..Default::default() });
        policies.insert(
            "ash".to_string(),
            MemberPolicy { announce: Announce::Buckets(vec!["close".into()]), ..Default::default() },
        );
        let buckets = BTreeSet::new();
        let a = Audience { ceiling: &ceiling, follower_buckets: &buckets, policies: &policies };
        let v = view(
            &[e("kai", Level::Front), e("rin", Level::Front), e("ash", Level::Front), e("moss", Level::Present)],
            &a,
        );
        assert_eq!(
            v,
            vec![
                Seen::Subject {
                    subject_type: SubjectType::Member,
                    subject_id: "kai".into(),
                    level: "front".into(),
                    is_primary: false
                },
                Seen::Someone { level: "front".into() },
            ]
        );
        let close: BTreeSet<String> = ["close".to_string()].into();
        let a = Audience { ceiling: &ceiling, follower_buckets: &close, policies: &policies };
        assert_eq!(view(&[e("ash", Level::Front)], &a).len(), 1);
        let off = Ceiling { switch_notifications: false, share_current_front: false, ..Ceiling::default() };
        let a = Audience { ceiling: &off, follower_buckets: &buckets, policies: &policies };
        assert!(view(&[e("kai", Level::Front)], &a).is_empty());
    }

    #[test]
    fn pending_views_only_lose_detail() {
        use crate::front_system::Presence;
        use SubjectType::{Group, Member, State};
        let ceiling =
            Ceiling { hidden_subjects: HiddenSubjects::Someone, layers: vec!["custom".into()], ..Ceiling::default() };
        let policies =
            BTreeMap::from([("hidden".into(), MemberPolicy { announce: Announce::Nobody, ..Default::default() })]);
        let a = Audience { ceiling: &ceiling, follower_buckets: &BTreeSet::new(), policies: &policies };
        let person = |kind, id: &str, layer: &str| Presence {
            subject_type: kind,
            subject_id: id.into(),
            layer_id: layer.into(),
            is_primary: false,
        };
        let named = |e: &Presence| Seen::Subject {
            subject_type: e.subject_type,
            subject_id: e.subject_id.clone(),
            level: e.layer_id.clone(),
            is_primary: e.is_primary,
        };
        let kai = person(Member, "kai", "front");
        let june = person(Member, "june", "front");
        let hidden = person(Member, "hidden", "front");
        let someone = Seen::Someone { level: "front".into() };
        for (old, front, expected) in [
            (vec![], vec![june.clone()], vec![]),
            (vec![named(&kai)], vec![kai.clone(), june.clone()], vec![named(&kai)]),
            (vec![named(&kai)], vec![kai.clone(), hidden.clone()], vec![named(&kai)]),
            (vec![named(&hidden)], vec![hidden.clone()], vec![someone.clone()]),
            (vec![someone.clone()], vec![kai.clone(), june, hidden], vec![someone]),
            (vec![named(&kai)], vec![person(Member, "kai", "custom")], vec![]),
            (
                vec![named(&kai)],
                vec![Presence { is_primary: true, ..kai.clone() }],
                vec![named(&Presence { is_primary: true, ..kai.clone() })],
            ),
        ] {
            assert_eq!(narrow(&plan(&old, &[], &front, &a), &a), expected);
        }
        for kind in [Member, Group, State] {
            let e = person(kind, "kai", "custom");
            assert_eq!(plan(&[named(&e)], &[], std::slice::from_ref(&e), &a), [named(&e)]);
            assert!(plan(&[], &[], std::slice::from_ref(&e), &a).is_empty());
            // who the op itself put there comes in, alone
            let front = [e.clone(), person(Member, "other", "custom")];
            assert_eq!(plan(&[], std::slice::from_ref(&e), &front, &a), [named(&e)]);
        }
        let (kai, june) = (person(Member, "kai", "front"), person(Member, "june", "front"));
        let someone = Seen::Someone { level: "front".into() };
        let planned = [named(&kai), someone.clone()];
        assert_eq!(plan(&planned, &[], std::slice::from_ref(&kai), &a), [named(&kai)]);
        assert_eq!(plan(&planned, &[], std::slice::from_ref(&june), &a), [someone]);
        // a switch names June: "someone" was her, and goes
        assert_eq!(plan(&planned, std::slice::from_ref(&june), std::slice::from_ref(&june), &a), [named(&june)]);
        // hidden while planned: kept in the plan, not in what is shown
        let hidden = person(Member, "hidden", "front");
        assert_eq!(plan(&[named(&hidden)], &[], std::slice::from_ref(&hidden), &a), [named(&hidden)]);
    }

    #[test]
    fn diff_respects_prefs_and_leaving_rules() {
        let ceiling = Ceiling { announce_leaving: true, ..Ceiling::default() };
        let policies = BTreeMap::new();
        let buckets = BTreeSet::new();
        let a = Audience { ceiling: &ceiling, follower_buckets: &buckets, policies: &policies };
        let before = view(&[e("kai", Level::Front)], &a);
        let after = view(&[e("june", Level::Front), e("rin", Level::Cocon)], &a);
        let groups = BTreeMap::from([("stars".to_string(), BTreeSet::from(["june".to_string()]))]);
        let prefs = Prefs::default(); // front only, no switch-outs
        let d = diff(&before, &after, &a, &prefs, &groups);
        assert_eq!(d.arrived.len(), 1);
        assert!(d.left.is_empty());
        let prefs =
            Prefs { switch_outs: true, subjects: SubjectFilter::Only(vec!["stars".into()]), ..Prefs::default() };
        let d = diff(&before, &after, &a, &prefs, &groups);
        assert_eq!((d.arrived.len(), d.left.len()), (1, 0)); // kai isn't in stars
        let prefs = Prefs { switch_outs: true, ..Prefs::default() };
        assert_eq!(diff(&before, &after, &a, &prefs, &groups).left.len(), 1);
    }

    #[test]
    fn schedule_settles_delays_and_spreads_late_arrivals() {
        let c = Ceiling::default();
        let s = |notify, occurred, accepted, draws| ScheduleIn {
            occurred_at: occurred,
            accepted_at: accepted,
            notify,
            settle_ms: DEFAULT_SETTLE_MS,
            member_extra: &[],
            draws,
        };
        let d = Draws { delay: 0, ..Default::default() };
        assert_eq!(due_at(&c, &s(Notify::Default, 1_000_000, 1_000_000, d)), 1_000_000 + 15_000 + 300_000);
        assert_eq!(due_at(&c, &s(Notify::Now, 1_000_000, 1_000_000, d)), 1_015_000);
        let no_now = Ceiling { allow_now: false, ..c.clone() };
        assert_eq!(due_at(&no_now, &s(Notify::Now, 1_000_000, 1_000_000, d)), 1_315_000);
        // a live switch that took 300 ms to arrive is not "late": no random spread
        let live = due_at(&c, &s(Notify::Now, 1_000_000, 1_000_300, Draws { late: 99_000, ..d }));
        assert_eq!(live, 1_015_300);
        // a switch from 3 h ago arriving now is delivered within 2 min of settling
        let late = due_at(&c, &s(Notify::Default, 0, 3 * HOUR, Draws { late: 50_000, ..d }));
        assert_eq!(late, 3 * HOUR + 15_000 + 50_000);
    }

    #[test]
    fn supersede_collapses_or_sequences() {
        let p = vec![Pending { id: "a".into(), due_at: 100_000 }, Pending { id: "b".into(), due_at: 200_000 }];
        assert_eq!(supersede(Stacking::Collapse, &p, 150_000), (vec!["a".into(), "b".into()], 150_000));
        assert_eq!(supersede(Stacking::Sequence, &p, 150_000), (vec![], 201_000));
    }

    #[test]
    fn quiet_hours_cross_midnight() {
        let q = QuietHours { from: "23:00".into(), to: "08:00".into() };
        let day = 10 * DAY;
        assert_eq!(quiet_until(day + 23 * HOUR + 30 * MIN, &q, 0), Some(day + DAY + 8 * HOUR));
        assert_eq!(quiet_until(day + 2 * HOUR, &q, 0), Some(day + 8 * HOUR));
        assert_eq!(quiet_until(day + 12 * HOUR, &q, 0), None);
        // local time: 23:30 at UTC+2 is 21:30 UTC
        assert_eq!(quiet_until(day + 21 * HOUR + 30 * MIN, &q, 120), Some(day + DAY + 6 * HOUR));
    }

    #[test]
    fn routing() {
        let c = Ceiling::default();
        let p = Prefs::default();
        let r = |c: &Ceiling, p: &Prefs, notify, empty, sent| {
            route(&RouteIn {
                due_at: 10 * DAY + 12 * HOUR,
                notify,
                diff_empty: empty,
                sent_today: sent,
                tz_offset_min: 0,
                digest_draw: 0,
                ceiling: c,
                prefs: p,
            })
        };
        assert_eq!(r(&c, &p, Notify::Default, false, 0), Route::Deliver { at: 10 * DAY + 12 * HOUR });
        assert_eq!(r(&c, &p, Notify::Silent, false, 0), Route::RevealOnly);
        assert_eq!(r(&c, &p, Notify::Default, true, 0), Route::RevealOnly);
        let capped = Ceiling { max_per_day: Some(3), ..c.clone() };
        assert_eq!(r(&capped, &p, Notify::Default, false, 3), Route::Digest { at: 10 * DAY + 20 * HOUR });
        let quiet = Prefs { quiet_hours: Some(QuietHours { from: "11:00".into(), to: "13:00".into() }), ..p.clone() };
        assert_eq!(r(&c, &quiet, Notify::Default, false, 0), Route::Deliver { at: 10 * DAY + 13 * HOUR });
        let drop = Prefs { quiet_behaviour: QuietBehaviour::Drop, ..quiet.clone() };
        assert_eq!(r(&c, &drop, Notify::Default, false, 0), Route::RevealOnly);

        // the follower is 9 hours ahead: 12:00 for the system is 21:00 for them, so their
        // "23:00–08:00" doesn't apply yet, while "20:00–22:00" holds it until 22:00 their time
        let night = |from: &str, to: &str| Prefs {
            quiet_hours: Some(QuietHours { from: from.into(), to: to.into() }),
            tz_offset_min: Some(9 * 60),
            ..p.clone()
        };
        assert_eq!(
            r(&c, &night("23:00", "08:00"), Notify::Default, false, 0),
            Route::Deliver { at: 10 * DAY + 12 * HOUR }
        );
        assert_eq!(
            r(&c, &night("20:00", "22:00"), Notify::Default, false, 0),
            Route::Deliver { at: 10 * DAY + 13 * HOUR }
        );
        // the ceiling's window stays in the system's time, even with a follower offset
        let sys_quiet =
            Ceiling { quiet_hours: Some(QuietHours { from: "11:00".into(), to: "13:00".into() }), ..c.clone() };
        let tz_only = Prefs { tz_offset_min: Some(9 * 60), ..p.clone() };
        assert_eq!(r(&sys_quiet, &tz_only, Notify::Default, false, 0), Route::Deliver { at: 10 * DAY + 13 * HOUR });
        // and their daily digest comes at 20:00 their time (11:00 for the system)
        let digest = Prefs { delivery: Delivery::DigestDaily, tz_offset_min: Some(9 * 60), ..p.clone() };
        assert_eq!(r(&c, &digest, Notify::Default, false, 0), Route::Digest { at: 11 * DAY + 11 * HOUR });
    }

    #[test]
    fn displayed_times() {
        let t = 10 * DAY + 14 * HOUR + 37 * MIN + 12_000;
        let d = displayed(t, t + HOUR, TimeRule::Round { round_min: 15 }, 0, None, 0);
        assert_eq!(d.at, Some(10 * DAY + 14 * HOUR + 30 * MIN));
        let d = displayed(t, t + HOUR, TimeRule::PartOfDay, 0, None, 0);
        assert_eq!((d.at, d.part), (Some(10 * DAY + 12 * HOUR), Some(PartOfDay::Afternoon)));
        // never after delivery, never before the previous one
        assert_eq!(displayed(t, t - 5_000, TimeRule::Exact, 0, None, 0).at, Some(t - 5_000));
        assert_eq!(displayed(t, t + HOUR, TimeRule::PartOfDay, 0, Some(t), 0).at, Some(t));
        assert_eq!(displayed(t, t, TimeRule::Hidden, 0, None, 0).precision, Precision::None);
    }

    fn layered_pool() -> Vec<crate::front_system::Presence> {
        let p = |id: &str, layer: &str, primary: bool| crate::front_system::Presence {
            subject_type: SubjectType::Member,
            subject_id: id.into(),
            layer_id: layer.into(),
            is_primary: primary,
        };
        vec![p("kai", "front", true), p("ash", "front", false), p("rin", "cocon", false), p("june", "quiet", false)]
    }

    #[test]
    fn a_layered_view_keeps_granted_layers_in_the_accounts_order() {
        // §7.1/D-267: granted layers with entries, in `layer_order`; an unlisted layer id last by id.
        let c =
            effective_ceiling(&json!({"levels": ["front", "cocon", "present"], "layers": ["quiet"]}), &[], &json!({}));
        let (buckets, policies) = (BTreeSet::new(), BTreeMap::new());
        let a = Audience { ceiling: &c, follower_buckets: &buckets, policies: &policies };
        let order = vec!["cocon".to_string(), "front".to_string()];
        let view = view_layered(&layered_pool(), &order, &a);
        assert_eq!(
            view.layers.iter().map(|l| l.layer_id.as_str()).collect::<Vec<_>>(),
            ["cocon", "front", "quiet"],
            "listed layers in the account's order, unlisted last by id"
        );
        assert_eq!(
            view.layers[1].entries,
            vec![
                SeenEntry::Subject {
                    subject_type: SubjectType::Member,
                    subject_id: "kai".into(),
                    is_primary: true,
                    stuck: false,
                },
                SeenEntry::Subject {
                    subject_type: SubjectType::Member,
                    subject_id: "ash".into(),
                    is_primary: false,
                    stuck: false,
                },
            ]
        );
        assert!(view.layers[0].entries.iter().all(|e| matches!(e, SeenEntry::Subject { stuck: false, .. })));
    }

    #[test]
    fn a_layered_view_shows_a_hidden_member_as_someone_once_per_layer() {
        let c = effective_ceiling(&json!({"levels": ["front"], "hidden_subjects": "someone"}), &[], &json!({}));
        let buckets = BTreeSet::new();
        let policies = BTreeMap::from([(
            "ash".to_string(),
            serde_json::from_value::<MemberPolicy>(json!({"announce": "nobody"})).unwrap(),
        )]);
        let a = Audience { ceiling: &c, follower_buckets: &buckets, policies: &policies };
        let view = view_layered(&layered_pool(), &[], &a);
        assert_eq!(view.layers.len(), 1, "only `front` is granted");
        let entries = &view.layers[0].entries;
        assert_eq!(entries.len(), 2, "kai and one Someone, never two");
        assert!(
            matches!(entries[0], SeenEntry::Subject { ref subject_id, is_primary: true, .. } if subject_id == "kai")
        );
        assert!(matches!(entries[1], SeenEntry::Someone));
    }

    #[test]
    fn a_layered_view_is_empty_when_the_ceiling_shares_nothing() {
        let c =
            effective_ceiling(&json!({"switch_notifications": false, "share_current_front": false}), &[], &json!({}));
        let (buckets, policies) = (BTreeSet::new(), BTreeMap::new());
        let a = Audience { ceiling: &c, follower_buckets: &buckets, policies: &policies };
        assert!(view_layered(&layered_pool(), &[], &a).layers.is_empty());
        assert!(view_layers(&layered_pool(), &a).is_empty(), "the flat view agrees");
    }

    #[test]
    fn a_layered_view_does_not_name_a_layer_it_hides_completely() {
        // §7.1/D-267: only layers with at least one entry appear; under `hidden_subjects: omit` a
        // layer whose every member is hidden must be absent, not an empty SeenLayer (which would
        // leak that someone is on it).
        let c = effective_ceiling(&json!({"levels": ["front", "cocon"], "hidden_subjects": "omit"}), &[], &json!({}));
        let buckets = BTreeSet::new();
        let policies = BTreeMap::from([(
            "ash".to_string(),
            serde_json::from_value::<MemberPolicy>(json!({"announce": "nobody"})).unwrap(),
        )]);
        let a = Audience { ceiling: &c, follower_buckets: &buckets, policies: &policies };
        let pool = vec![
            crate::front_system::Presence {
                subject_type: SubjectType::Member,
                subject_id: "ash".into(),
                layer_id: "front".into(),
                is_primary: false,
            },
            crate::front_system::Presence {
                subject_type: SubjectType::Member,
                subject_id: "kai".into(),
                layer_id: "cocon".into(),
                is_primary: false,
            },
        ];
        let view = view_layered(&pool, &[], &a);
        assert_eq!(view.layers.len(), 1, "the fully hidden `front` layer is absent: {:?}", view.layers);
        assert_eq!(view.layers[0].layer_id, "cocon");
    }
}
