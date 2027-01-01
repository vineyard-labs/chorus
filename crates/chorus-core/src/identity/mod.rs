//! The identity resolver (D-180): one answer to "who counts as whom, where, when".
//!
//! This is the design in `docs/IDENTITY.md` §1, built in slices (§13). **I1** is the skeleton with
//! containment only: stage 1 is the identity (no remaps), stage 2 is today's front system plus the
//! D-085 `access` pool, stage 3 applies containment (`Contains` rows, or the `member_subsystem:`
//! pref while a link has not been migrated) and stage 4 answers chats, speakers, side and profile
//! posts. Remaps and general relationship conditions share this resolver; exclusions, blends,
//! several layers per member, locks, layer following and views are later slices.
//!
//! Pure as the rest of core: no IO, no clock, no randomness. Every time is a parameter, every id
//! comes from the inputs, and every collection is a `BTreeMap`/`BTreeSet` or sorted through
//! `crate::sort`, so the same inputs give byte-identical output on the server, Android and the web.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::hlc::Hlc;
use crate::notify;

pub mod access;
pub mod condition;
pub mod counting;
pub mod expand;
pub mod explain;
pub mod held;
pub mod held_wire;
pub mod preview;
mod relations;
pub use expand::{GraphCache, Released, Surface};
pub use relations::*;
pub mod lineage;
pub mod plan;
pub mod presence;
pub mod release;
pub mod remap;

/// §1.2: `pref identity.limit`, 1..=32 (owner, R01/R02/R05). It bounds layer following only
/// (§1.6), which is I6: the value is carried here from the start so no caller has to change.
pub const DEFAULT_LIMIT: u8 = 8;

/// The shipped `Contains` type id used by pref-sourced links (§5.4, §3.6). A migrated account
/// writes the real stable id (`stable_id(account, "reltype:contains")`, §3.1); an account that has
/// only the pref — every account until I1's record side lands — has no type row, so the resolver
/// supplies the template's values and this name.
pub const CONTAINS_RELTYPE: &str = "contains";

/// `identity_cache.version` (§3.4): the shape of [`Config`] a cached copy follows, bumped whenever
/// that shape changes.
/// - 1: D-521's three-valued `RelType.exclusive` (it was a bool).
/// - 2: D-537's four-state `EffectOverrides` on `Relation.effects`.
/// - 3: D-200's timezone-bound explicit offset schedules and row conditions (R2b).
/// - 4: `Relation.effects_for`, the group a pref's row had its switches written for (S1a).
pub const CONFIG_VERSION: i64 = 4;

// ─── §1.2 inputs ─────────────────────────────────────────────────────────────

/// Everything the resolver reads about one account: structure only, all plain (ENCRYPTION §2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub account_id: String,
    #[serde(default)]
    pub time_rules: TimeRules,
    /// `identity.limit`, 1..=32; [`DEFAULT_LIMIT`] when absent.
    #[serde(default = "default_limit")]
    pub limit: u8,
    #[serde(default)]
    pub members: BTreeMap<String, Member>,
    #[serde(default)]
    pub groups: BTreeMap<String, Group>,
    /// Blend states (§6). I1 never reads them; I5 fills compositions.
    #[serde(default)]
    pub states: BTreeMap<String, State>,
    /// Relation types (§5.1), templates included.
    #[serde(default)]
    pub types: BTreeMap<String, RelType>,
    /// Live and tombstoned rows (§5.2), sorted by id.
    #[serde(default)]
    pub relations: Vec<Relation>,
    #[serde(default)]
    pub lineage: lineage::Lineage,
    /// Per (front, layer) follow links (§7.5). I1 has none; I6 fills it.
    #[serde(default)]
    pub layer_follow: LayerFollow,
    /// The lock register the presence fold used (§7.3). I1 has none; I6 fills it.
    #[serde(default)]
    pub locks: Locks,
    #[serde(default)]
    pub prefs: Prefs,
    /// Config op ids that are held (§8.1). They are already left out of `Config`; the set is
    /// carried so the ingest ledger and `Unsettled` items can name them. D-262: an erased op (a
    /// true discard of something never applied) is absent from this set and from every fold, because
    /// `op::is_purged` makes it opaque everywhere — the resolver never sees it.
    #[serde(default)]
    pub held: BTreeSet<String>,
    /// The capability set [`acting`] reads; `None` (always, outside tests) is
    /// [`crate::sync::ENABLED_CAPS_FOR_RELEASE`]. Tests set it to exercise a later release (with
    /// `ident4`, every type acts) before that release ships. Never serialized, so no client or
    /// cache can choose it.
    #[serde(skip)]
    pub release_caps: Option<&'static [&'static str]>,
}

impl Config {
    /// The capabilities this resolution runs under (see [`Config::release_caps`]).
    pub fn enabled_caps(&self) -> &'static [&'static str] {
        self.release_caps.unwrap_or(crate::sync::ENABLED_CAPS_FOR_RELEASE)
    }

    /// Whether `id` is a member of ours who exists and is not deleted. An archived one is.
    pub fn has_member(&self, id: &str) -> bool {
        self.members.get(id).is_some_and(|m| !m.deleted)
    }
}

fn default_limit() -> u8 {
    DEFAULT_LIMIT
}

impl Default for Config {
    fn default() -> Self {
        Config {
            account_id: String::new(),
            time_rules: TimeRules::default(),
            limit: DEFAULT_LIMIT,
            members: BTreeMap::new(),
            groups: BTreeMap::new(),
            states: BTreeMap::new(),
            types: BTreeMap::new(),
            relations: Vec::new(),
            lineage: lineage::Lineage::default(),
            layer_follow: LayerFollow::default(),
            locks: Locks::default(),
            prefs: Prefs::default(),
            held: BTreeSet::new(),
            release_caps: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub deleted: bool,
    /// A person account's own member (D-003): always the speaker, and never inferred from a child.
    #[serde(default)]
    pub is_self: bool,
    /// §6.2, every version with its `since_at`. I1 never reads it; I5 fills the parts.
    #[serde(default)]
    pub composition: Vec<Dated>,
    /// The member's v1 `Audience`. Only stage 3's `others` reading uses it (§1.6), which is not I1.
    #[serde(default)]
    pub visibility: Value,
    #[serde(default)]
    pub notify_policy: notify::MemberPolicy,
}

impl Default for Member {
    fn default() -> Self {
        Member {
            id: String::new(),
            archived: false,
            deleted: false,
            is_self: false,
            composition: Vec::new(),
            visibility: Value::Null,
            notify_policy: notify::MemberPolicy::default(),
        }
    }
}

impl Member {
    /// An active member: present, not archived and not deleted. Parts and inferred pools use only
    /// these (§5.6, D-110).
    pub fn active(&self) -> bool {
        !self.archived && !self.deleted
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    /// A plain group: never expanded by containment (today's `with_parts` expands subsystems only).
    #[default]
    Group,
    /// A subsystem (D-092): its members are the subsystem's parts.
    Subsystem,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    #[serde(default)]
    pub kind: GroupKind,
    /// The effective parent (SYNC §5.3 cuts `parent_id` cycles so this is a tree). Carried for
    /// handle paths and nested subsystems; I1 never walks it.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    /// The group's v1 `Audience` (`GROUP_FIELDS`). Stage 3's `others` reading only (§1.6).
    #[serde(default)]
    pub visibility: Value,
    /// Present memberships, by member id. Activity is checked on the members themselves.
    #[serde(default)]
    pub members: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub id: String,
    #[serde(default)]
    pub deleted: bool,
    /// §6.2. I1 never reads it; I5 fills it.
    #[serde(default)]
    pub composition: Vec<Dated>,
}

/// One version of a composition (§6.2), in force from `since_at` (null = −∞).
///
/// I1 carries the field so `Config` is complete and never reads the contents; I5 adds the parts,
/// the share and the form. `audience` and `alerts` are read now because D-269 fixes their defaults:
/// a composition missing either reads `widen`/`loosen` (owner 2026-11-17: a new blend's audience and
/// permissions are the union of its parts').
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dated {
    #[serde(default)]
    pub since_at: Option<i64>,
    #[serde(default)]
    pub audience: CompositionAudience,
    #[serde(default)]
    pub alerts: CompositionAlerts,
}

/// §6.2 (D-269): what a blend does to its parts' audience. A missing value widens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionAudience {
    #[default]
    Widen,
    Narrow,
}

/// §6.2 (D-269): what a blend does to its parts' announce policy. A missing value loosens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionAlerts {
    #[default]
    Loosen,
    Tighten,
}

/// §1.2's account offset schedule: plain, versioned, explicit coverage. Core converts UTC with
/// these integers and never with an OS time-zone database. Relationship conditions use the
/// persisted schedule; device view conditions arrive in I7.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRules {
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub tz: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz_clock: Option<Hlc>,
    /// `[utc_ms, offset_min]`, sorted and unique.
    #[serde(default)]
    pub transitions: Vec<(i64, i32)>,
    #[serde(default)]
    pub covered_until: i64,
}

/// §7.5: the current follow link per (front, layer), with its `follow:<layer>` clock.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerFollow {
    /// front id → layer id → link.
    #[serde(default)]
    pub links: BTreeMap<String, BTreeMap<String, LayerFollowLink>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerFollowLink {
    /// The source front.
    pub front: String,
    /// The source layer.
    pub layer: String,
    pub clock: Hlc,
}

/// §7.3: the lock register in force for `Moment.presence`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locks {
    /// front → layer → subject → strength.
    #[serde(default)]
    pub register: BTreeMap<String, BTreeMap<String, BTreeMap<String, LockStrength>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockStrength {
    Lock,
    Stuck,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    /// `chat.hide_private`, on unless false (§9.6, D-155). It covers internal chats only.
    #[serde(default = "default_true")]
    pub hide_private: bool,
    /// `identity.fronting_layers` (D-260): the layers whose members count as fronting. Absent or
    /// null (an empty list) means today's Fronting and Co-conscious; an explicit `[]` is refused
    /// when written (§3.2), so an empty list here is always "unset".
    #[serde(default, deserialize_with = "pref_layers")]
    pub fronting_layers: Vec<String>,
    /// `member_subsystem:<member>` → (group id or null, winning clock, winning op id). The fallback
    /// of §5.6/§3.6; an equal clock is broken by the smaller op id.
    #[serde(default, with = "pref_links")]
    pub member_subsystem: BTreeMap<String, PrefLink>,
    /// `chat_exclude:<channel>` → our members the chat is closed to (§5.7). I1 never applies it
    /// (exclusions are I4); the field is carried so the input shape does not change.
    #[serde(default)]
    pub chat_exclude: BTreeMap<String, Vec<String>>,
}

/// One `member_subsystem:` write: its value, its clock, and the op that carried it (§3.6). The op
/// id may be left out of the fixture JSON, where it is only needed to break an equal clock.
pub type PrefLink = (Option<String>, Hlc, String);

mod pref_links {
    use super::{Hlc, PrefLink};
    use crate::map::Map as BTreeMap;
    use serde::ser::SerializeMap;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(links: &BTreeMap<String, PrefLink>, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(links.len()))?;
        for (member, (value, clock, op)) in links {
            if op.is_empty() {
                map.serialize_entry(member, &(value, clock))?;
            } else {
                map.serialize_entry(member, &(value, clock, op))?;
            }
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, PrefLink>, D::Error> {
        let raw: BTreeMap<String, Vec<Value>> = BTreeMap::deserialize(d)?;
        let mut out = BTreeMap::new();
        for (member, items) in raw {
            if items.len() != 2 && items.len() != 3 {
                return Err(serde::de::Error::custom(format!("a pref link takes 2 or 3 items, not {}", items.len())));
            }
            let value: Option<String> = crate::json::from_value(items[0].clone()).map_err(serde::de::Error::custom)?;
            let clock: Hlc = crate::json::from_value(items[1].clone()).map_err(serde::de::Error::custom)?;
            let op = if items.len() == 3 {
                crate::json::from_value::<String>(items[2].clone()).map_err(serde::de::Error::custom)?
            } else {
                String::new()
            };
            out.insert(member, (value, clock, op));
        }
        Ok(out)
    }
}

fn default_true() -> bool {
    true
}

/// A pref written as a list, or null for "never set" (D-260, §1.2). `[]` itself is refused at
/// write time, so an empty list here is always the absent value.
fn pref_layers<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            hide_private: true,
            fronting_layers: Vec::new(),
            member_subsystem: BTreeMap::new(),
            chat_exclude: BTreeMap::new(),
        }
    }
}

impl Prefs {
    /// D-260: the layers whose members count as fronting; absent means Fronting and Co-conscious.
    pub fn fronting_layers(&self) -> Vec<String> {
        if self.fronting_layers.is_empty() {
            vec!["front".to_string(), "cocon".to_string()]
        } else {
            self.fronting_layers.clone()
        }
    }
}

// ─── §1.4 effects, §5.1 types, §5.2 rows ─────────────────────────────────────

/// §1.4's fixed vocabulary. `present` is resolved per purpose by §5.3 step 4; see
/// `expand::counted` for how that is carried in I1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Act,
    Inseparable,
    Listed,
    OneShown,
    Posts,
    See,
    SeeMessages,
    Shown,
    Side,
    Present,
}

/// §1.4: a directed effect's value is `{forward, back}`, each `true`, `false` or null, where null
/// leaves that direction to the next relation by priority. The short forms of §1.4 are accepted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Directed {
    pub forward: Option<bool>,
    pub back: Option<bool>,
}

impl Directed {
    pub const FORWARD: Directed = Directed { forward: Some(true), back: None };
    pub const BACK: Directed = Directed { forward: None, back: Some(true) };
    pub const BOTH: Directed = Directed { forward: Some(true), back: Some(true) };
    pub const OFF: Directed = Directed { forward: Some(false), back: Some(false) };

    /// The value this direction contributes; `None` defers to the next relation by priority.
    pub fn in_direction(&self, forward: bool) -> Option<bool> {
        if forward { self.forward } else { self.back }
    }

    /// Flip the two directions (`forward` becomes `back`).
    pub fn reversed(&self) -> Directed {
        Directed { forward: self.back, back: self.forward }
    }
}

impl Serialize for Directed {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match (self.forward, self.back) {
            (None, None) => s.serialize_none(),
            (Some(true), None) => s.serialize_str("forward"),
            (None, Some(true)) => s.serialize_str("back"),
            (Some(true), Some(true)) => s.serialize_str("both"),
            (Some(false), Some(false)) => s.serialize_str("off"),
            (forward, back) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(2))?;
                m.serialize_entry("forward", &forward)?;
                m.serialize_entry("back", &back)?;
                m.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Directed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::Null => Ok(Directed::default()),
            Value::String(s) => match s.as_str() {
                "forward" => Ok(Directed::FORWARD),
                "back" => Ok(Directed::BACK),
                "both" => Ok(Directed::BOTH),
                "off" => Ok(Directed::OFF),
                other => Err(serde::de::Error::custom(format!("unknown effect value {other:?}"))),
            },
            Value::Object(m) => {
                if m.keys().any(|k| k != "forward" && k != "back") {
                    return Err(serde::de::Error::custom("directed effect may only carry forward and back"));
                }
                let side = |k: &str| -> Result<Option<bool>, D::Error> {
                    match m.get(k) {
                        None | Some(Value::Null) => Ok(None),
                        Some(Value::Bool(b)) => Ok(Some(*b)),
                        Some(other) => Err(serde::de::Error::custom(format!("effect {k} must be a bool: {other}"))),
                    }
                };
                Ok(Directed { forward: side("forward")?, back: side("back")? })
            }
            other => Err(serde::de::Error::custom(format!("effect must be a string, object or null: {other}"))),
        }
    }
}

/// §1.4's `one_shown` value: `null` (absent), `"off"`, or `{scopes: [...]}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OneShown {
    Off,
    In(Vec<ShowScope>),
}

impl Serialize for OneShown {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            OneShown::Off => s.serialize_str("off"),
            OneShown::In(scopes) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("scopes", scopes)?;
                m.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for OneShown {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::String(s) if s == "off" => Ok(OneShown::Off),
            Value::Object(m) => {
                if m.len() != 1 || !m.contains_key("scopes") {
                    return Err(serde::de::Error::custom("one_shown object must carry only scopes"));
                }
                let scopes = m.get("scopes").cloned().unwrap_or(Value::Null);
                if !scopes.is_array() {
                    return Err(serde::de::Error::custom("one_shown.scopes must be an array"));
                }
                crate::json::from_value(scopes).map(OneShown::In).map_err(serde::de::Error::custom)
            }
            other => Err(serde::de::Error::custom(format!("one_shown must be \"off\" or {{scopes}}: {other}"))),
        }
    }
}

/// Where `one_shown` suppresses (§1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShowScope {
    Fronts,
    Lists,
    Others,
}

/// §1.4's `present`: `"off"` turns every purpose off; an object sets purposes on their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentValue {
    Off,
    ByPurpose(BTreeMap<String, Directed>),
}

impl Serialize for PresentValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            PresentValue::Off => s.serialize_str("off"),
            PresentValue::ByPurpose(purposes) => purposes.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for PresentValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::String(s) if s == "off" => Ok(PresentValue::Off),
            Value::Object(_) => {
                crate::json::from_value(v).map(PresentValue::ByPurpose).map_err(serde::de::Error::custom)
            }
            other => Err(serde::de::Error::custom(format!("present must be \"off\" or a purpose map: {other}"))),
        }
    }
}

/// D-537: four-state sparse per-row effect override (`IDENTITY.md` §5.2).
/// - `Inherit`: absent key or explicit v3 `"inherit"` — follow the row's type.
/// - `Defer`: explicit `null` — ignore the type and defer to lower-priority relations.
/// - `Set(T)`: explicit value (including `false`/`"off"` priority vetoes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Override<T> {
    #[default]
    Inherit,
    Defer,
    Set(T),
}

impl<T> Override<T> {
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    pub fn merge_over(self, ty: Option<T>) -> Option<T> {
        match self {
            Override::Inherit => ty,
            Override::Defer => None,
            Override::Set(v) => Some(v),
        }
    }
}

/// D-537: per-direction override on a relationship row (`forward` and `back` each independently
/// `Inherit`, `Defer`, `Set(true)`, or `Set(false)`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectedOverride {
    pub forward: Override<bool>,
    pub back: Override<bool>,
}

impl DirectedOverride {
    pub const FORWARD: Self = Self { forward: Override::Set(true), back: Override::Defer };
    pub const BACK: Self = Self { forward: Override::Defer, back: Override::Set(true) };
    pub const BOTH: Self = Self { forward: Override::Set(true), back: Override::Set(true) };
    pub const OFF: Self = Self { forward: Override::Set(false), back: Override::Set(false) };

    pub fn merge_over(self, ty: Option<Directed>) -> Option<Directed> {
        let ty = ty.unwrap_or_default();
        let d = Directed { forward: self.forward.merge_over(ty.forward), back: self.back.merge_over(ty.back) };
        if d.forward.is_none() && d.back.is_none() { None } else { Some(d) }
    }
}

impl From<Directed> for DirectedOverride {
    fn from(d: Directed) -> Self {
        Self {
            forward: d.forward.map_or(Override::Defer, Override::Set),
            back: d.back.map_or(Override::Defer, Override::Set),
        }
    }
}

/// D-537: per-purpose `present` override on a relationship row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentOverride {
    Off,
    ByPurpose(BTreeMap<String, Override<DirectedOverride>>),
}

impl From<PresentValue> for PresentOverride {
    fn from(p: PresentValue) -> Self {
        match p {
            PresentValue::Off => Self::Off,
            PresentValue::ByPurpose(map) => {
                Self::ByPurpose(map.into_iter().map(|(k, d)| (k, Override::Set(d.into()))).collect())
            }
        }
    }
}

fn serialize_bool_override<S: Serializer>(v: &Override<bool>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Override::Inherit => s.serialize_str("inherit"),
        Override::Defer => s.serialize_none(),
        Override::Set(b) => s.serialize_bool(*b),
    }
}

fn parse_bool_override(v: &Value) -> Result<Override<bool>, String> {
    match v {
        Value::Null => Ok(Override::Defer),
        Value::Bool(b) => Ok(Override::Set(*b)),
        Value::String(s) if s == "inherit" => Ok(Override::Inherit),
        other => Err(format!("override must be bool, null or \"inherit\": {other}")),
    }
}

fn serialize_directed_override_value<S: Serializer>(v: &Override<DirectedOverride>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Override::Inherit => s.serialize_str("inherit"),
        Override::Defer => s.serialize_none(),
        Override::Set(d) => match (d.forward, d.back) {
            (Override::Inherit, Override::Inherit) => s.serialize_str("inherit"),
            (Override::Defer, Override::Defer) => s.serialize_none(),
            (Override::Set(true), Override::Defer) => s.serialize_str("forward"),
            (Override::Defer, Override::Set(true)) => s.serialize_str("back"),
            (Override::Set(true), Override::Set(true)) => s.serialize_str("both"),
            (Override::Set(false), Override::Set(false)) => s.serialize_str("off"),
            (forward, back) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(2))?;
                let encode = |o: Override<bool>| match o {
                    Override::Inherit => Value::String("inherit".into()),
                    Override::Defer => Value::Null,
                    Override::Set(b) => Value::Bool(b),
                };
                m.serialize_entry("forward", &encode(forward))?;
                m.serialize_entry("back", &encode(back))?;
                m.end()
            }
        },
    }
}

fn parse_directed_override_value(v: &Value) -> Result<Override<DirectedOverride>, String> {
    match v {
        Value::Null => Ok(Override::Defer),
        Value::String(s) => match s.as_str() {
            "inherit" => Ok(Override::Inherit),
            "forward" => Ok(Override::Set(DirectedOverride::FORWARD)),
            "back" => Ok(Override::Set(DirectedOverride::BACK)),
            "both" => Ok(Override::Set(DirectedOverride::BOTH)),
            "off" => Ok(Override::Set(DirectedOverride::OFF)),
            other => Err(format!("unknown effect override {other:?}")),
        },
        Value::Object(m) => {
            if m.keys().any(|k| k != "forward" && k != "back") {
                return Err("directed effect override may only carry forward and back".into());
            }
            let side = |k: &str| -> Result<Override<bool>, String> {
                match m.get(k) {
                    None => Ok(Override::Inherit),
                    Some(v) => parse_bool_override(v),
                }
            };
            let d = DirectedOverride { forward: side("forward")?, back: side("back")? };
            if d.forward == Override::Inherit && d.back == Override::Inherit {
                Ok(Override::Inherit)
            } else {
                Ok(Override::Set(d))
            }
        }
        other => Err(format!("directed effect override must be string, object or null: {other}")),
    }
}

mod override_bool {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Override<bool>, s: S) -> Result<S::Ok, S::Error> {
        serialize_bool_override(v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Override<bool>, D::Error> {
        let v = Value::deserialize(d)?;
        parse_bool_override(&v).map_err(serde::de::Error::custom)
    }
}

mod override_directed {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Override<DirectedOverride>, s: S) -> Result<S::Ok, S::Error> {
        serialize_directed_override_value(v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Override<DirectedOverride>, D::Error> {
        let v = Value::deserialize(d)?;
        parse_directed_override_value(&v).map_err(serde::de::Error::custom)
    }
}

mod override_one_shown {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Override<OneShown>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Override::Inherit => s.serialize_str("inherit"),
            Override::Defer => s.serialize_none(),
            Override::Set(os) => os.serialize(s),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Override<OneShown>, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::Null => Ok(Override::Defer),
            Value::String(s) if s == "inherit" => Ok(Override::Inherit),
            _ => crate::json::from_value(v).map(Override::Set).map_err(serde::de::Error::custom),
        }
    }
}

mod override_present {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Override<PresentOverride>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Override::Inherit => s.serialize_str("inherit"),
            Override::Defer => s.serialize_none(),
            Override::Set(PresentOverride::Off) => s.serialize_str("off"),
            Override::Set(PresentOverride::ByPurpose(map)) => {
                use serde::ser::SerializeMap;
                let mut m = s.serialize_map(Some(map.len()))?;
                for (k, val) in map {
                    struct Wrap<'a>(&'a Override<DirectedOverride>);
                    impl Serialize for Wrap<'_> {
                        fn serialize<S2: Serializer>(&self, s2: S2) -> Result<S2::Ok, S2::Error> {
                            serialize_directed_override_value(self.0, s2)
                        }
                    }
                    m.serialize_entry(k, &Wrap(val))?;
                }
                m.end()
            }
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Override<PresentOverride>, D::Error> {
        let v = Value::deserialize(d)?;
        match &v {
            Value::Null => Ok(Override::Defer),
            Value::String(s) if s == "inherit" => Ok(Override::Inherit),
            Value::String(s) if s == "off" => Ok(Override::Set(PresentOverride::Off)),
            Value::Object(map) => {
                let mut out = BTreeMap::new();
                for (k, val) in map {
                    let parsed = parse_directed_override_value(val).map_err(serde::de::Error::custom)?;
                    out.insert(k.clone(), parsed);
                }
                Ok(Override::Set(PresentOverride::ByPurpose(out)))
            }
            other => Err(serde::de::Error::custom(format!(
                "present override must be \"inherit\", null, \"off\" or a purpose map: {other}"
            ))),
        }
    }
}

/// D-537: a relationship row's four-state sparse effect overrides (`relationship.set` v2–v3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectOverrides {
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub see: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub act: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_bool")]
    pub inseparable: Override<bool>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_one_shown")]
    pub one_shown: Override<OneShown>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub side: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub shown: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_present")]
    pub present: Override<PresentOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub listed: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub posts: Override<DirectedOverride>,
    #[serde(skip_serializing_if = "Override::is_inherit", with = "override_directed")]
    pub see_messages: Override<DirectedOverride>,
}

impl From<Effects> for EffectOverrides {
    fn from(e: Effects) -> Self {
        let dir = |d: Option<Directed>| d.map_or(Override::Inherit, |v| Override::Set(v.into()));
        Self {
            see: dir(e.see),
            act: dir(e.act),
            inseparable: e.inseparable.map_or(Override::Inherit, Override::Set),
            one_shown: e.one_shown.map_or(Override::Inherit, Override::Set),
            side: dir(e.side),
            shown: dir(e.shown),
            present: e.present.map_or(Override::Inherit, |v| Override::Set(v.into())),
            listed: dir(e.listed),
            posts: dir(e.posts),
            see_messages: dir(e.see_messages),
        }
    }
}

impl EffectOverrides {
    pub fn is_all_inherit(&self) -> bool {
        self.see.is_inherit()
            && self.act.is_inherit()
            && self.inseparable.is_inherit()
            && self.one_shown.is_inherit()
            && self.side.is_inherit()
            && self.shown.is_inherit()
            && self.present.is_inherit()
            && self.listed.is_inherit()
            && self.posts.is_inherit()
            && self.see_messages.is_inherit()
    }

    fn merge_dir(ov: Override<DirectedOverride>, ty: Option<Directed>) -> Option<Directed> {
        match ov {
            Override::Inherit => ty,
            Override::Defer => None,
            Override::Set(d) => d.merge_over(ty),
        }
    }

    fn merge_present(ov: &Override<PresentOverride>, ty: Option<&PresentValue>) -> Option<PresentValue> {
        match ov {
            Override::Inherit => ty.cloned(),
            Override::Defer => None,
            Override::Set(PresentOverride::Off) => Some(PresentValue::Off),
            Override::Set(PresentOverride::ByPurpose(map)) => {
                let mut out = BTreeMap::new();
                for purpose in expand::PURPOSES {
                    let ty_dir = match ty {
                        None => None,
                        Some(PresentValue::Off) => Some(Directed::OFF),
                        Some(PresentValue::ByPurpose(m)) => m.get(purpose).copied(),
                    };
                    let row_ov = map.get(purpose).copied().unwrap_or(Override::Inherit);
                    if let Some(d) = Self::merge_dir(row_ov, ty_dir) {
                        out.insert(purpose.to_string(), d);
                    }
                }
                if out.is_empty() { None } else { Some(PresentValue::ByPurpose(out)) }
            }
        }
    }

    /// D-537: resolve this row's four-state sparse overrides over its type's defaults.
    pub fn merged_over(&self, ty: &Effects) -> Effects {
        Effects {
            see: Self::merge_dir(self.see, ty.see),
            act: Self::merge_dir(self.act, ty.act),
            inseparable: self.inseparable.merge_over(ty.inseparable),
            one_shown: self.one_shown.clone().merge_over(ty.one_shown.clone()),
            side: Self::merge_dir(self.side, ty.side),
            shown: Self::merge_dir(self.shown, ty.shown),
            present: Self::merge_present(&self.present, ty.present.as_ref()),
            listed: Self::merge_dir(self.listed, ty.listed),
            posts: Self::merge_dir(self.posts, ty.posts),
            see_messages: Self::merge_dir(self.see_messages, ty.see_messages),
        }
    }
}

/// One relation type's effect fields (§3.2 `reltype.set`). A row overrides any of them for itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub see: Option<Directed>,
    pub act: Option<Directed>,
    pub inseparable: Option<bool>,
    pub one_shown: Option<OneShown>,
    pub side: Option<Directed>,
    pub shown: Option<Directed>,
    pub present: Option<PresentValue>,
    pub listed: Option<Directed>,
    pub posts: Option<Directed>,
    /// D-265: reads messages kept to the other end (message `members` audiences only). Off in every
    /// template; only an explicit type or row edit turns it on.
    pub see_messages: Option<Directed>,
}

impl Effects {
    /// The direct (non-`present`, non-`inseparable`, non-`one_shown`) effect value, if this set
    /// carries one.
    pub fn of(&self, effect: Effect) -> Option<&Directed> {
        match effect {
            Effect::See => self.see.as_ref(),
            Effect::Act => self.act.as_ref(),
            Effect::Side => self.side.as_ref(),
            Effect::Shown => self.shown.as_ref(),
            Effect::Listed => self.listed.as_ref(),
            Effect::Posts => self.posts.as_ref(),
            Effect::SeeMessages => self.see_messages.as_ref(),
            Effect::Inseparable | Effect::OneShown | Effect::Present => None,
        }
    }
}

/// §5.1/§5.4: a relation type. A template is an ordinary type the account can edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelType {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arity: Option<String>,
    /// Template metadata. validate_patch checks roles and kinds on write.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub ends: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    /// v1 `is_symmetric`: one row reads the same from every end, ends are `peer`, every effect
    /// applies both ways.
    #[serde(default)]
    pub is_symmetric: bool,
    /// The row is read from → to. A type that is neither symmetric nor directional applies its
    /// effects both ways.
    #[serde(default)]
    pub directional: bool,
    /// A pair counts only when a row exists in each direction (§5.3 step 2). I1 ships no such
    /// template and does not implement the unit rule; see `expand::edges`.
    #[serde(default)]
    pub reciprocal: bool,
    /// Paths may use any number of this type's edges (§5.3 step 5).
    #[serde(default)]
    pub transitive: bool,
    /// An unexpanded endpoint is claimed by at most one live row of this type (§5.3 step 2): every
    /// end, or only the ends of one role (D-521).
    #[serde(default)]
    pub exclusive: Exclusive,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub effects: Effects,
}

impl RelType {
    pub fn dual(account: &str) -> Self {
        let both = Some(Directed::BOTH);
        Self {
            id: stable_id(account, "reltype:dual"),
            arity: Some("group".into()),
            ends: serde_json::json!({"peer":["member"]}),
            template: Some("dual".into()),
            deleted: false,
            is_symmetric: true,
            directional: false,
            reciprocal: false,
            transitive: false,
            exclusive: Exclusive::Off,
            priority: 25,
            effects: Effects {
                see: both,
                act: both,
                side: both,
                inseparable: Some(false),
                one_shown: Some(OneShown::In(vec![ShowScope::Fronts, ShowScope::Lists, ShowScope::Others])),
                present: Some(PresentValue::ByPurpose(
                    ["mentions", "reading", "chat_alerts", "access", "authorship"]
                        .into_iter()
                        .map(|k| (k.to_string(), if k == "authorship" { Directed::OFF } else { Directed::BOTH }))
                        .collect(),
                )),
                shown: Some(Directed::OFF),
                listed: Some(Directed::OFF),
                posts: Some(Directed::OFF),
                see_messages: Some(Directed::OFF),
            },
        }
    }

    /// D-540 starter template: Equivalent (§5.4, D-263).
    pub fn equivalent(account: &str) -> Self {
        let both = Some(Directed::BOTH);
        Self {
            id: stable_id(account, "reltype:equivalent"),
            arity: Some("group".into()),
            ends: serde_json::json!({"peer":["member"]}),
            template: Some("equivalent".into()),
            deleted: false,
            is_symmetric: true,
            directional: false,
            reciprocal: false,
            transitive: true,
            exclusive: Exclusive::Off,
            priority: 30,
            effects: Effects {
                see: both,
                act: both,
                side: both,
                inseparable: Some(true),
                one_shown: Some(OneShown::Off),
                present: Some(PresentValue::ByPurpose(
                    expand::PURPOSES.into_iter().map(|k| (k.to_string(), Directed::BOTH)).collect(),
                )),
                shown: Some(Directed::OFF),
                listed: Some(Directed::OFF),
                posts: Some(Directed::OFF),
                see_messages: Some(Directed::OFF),
            },
        }
    }

    /// D-540 starter template: Overseer (§5.4).
    pub fn overseer(account: &str) -> Self {
        Self {
            id: stable_id(account, "reltype:overseer"),
            arity: Some("group".into()),
            ends: serde_json::json!({"from":["member"],"to":["member","group"]}),
            template: Some("overseer".into()),
            deleted: false,
            is_symmetric: false,
            directional: true,
            reciprocal: false,
            transitive: false,
            exclusive: Exclusive::Off,
            priority: 10,
            effects: Effects {
                see: Some(Directed::FORWARD),
                act: Some(Directed::OFF),
                inseparable: Some(false),
                one_shown: Some(OneShown::Off),
                side: Some(Directed::OFF),
                shown: Some(Directed::OFF),
                present: Some(PresentValue::Off),
                listed: Some(Directed::FORWARD),
                posts: Some(Directed::OFF),
                see_messages: Some(Directed::OFF),
            },
        }
    }

    /// The shipped `Contains` template with this account's stable id (§3.1, §5.4, D-540).
    pub fn contains_for(account: &str) -> Self {
        Self { id: contains_type_id(account), ..Self::contains() }
    }

    /// D-521: `exclusive` names a role only on a directional type, whose ends are `from`/`to`.
    pub fn exclusive_valid(&self) -> bool {
        match self.exclusive {
            Exclusive::Off | Exclusive::All => true,
            Exclusive::Role(EndRole::Peer) => false,
            Exclusive::Role(_) => self.directional && !self.is_symmetric,
        }
    }

    /// The shipped `Contains` template (§5.4): what the `member_subsystem:` pref means before the
    /// migration writes the type row (§3.6). Values equal today's behaviour.
    pub fn contains() -> RelType {
        RelType {
            id: CONTAINS_RELTYPE.into(),
            arity: Some("pair".into()),
            ends: serde_json::json!({"from":["member"],"to":["group"]}),
            template: Some("contains".into()),
            deleted: false,
            is_symmetric: false,
            directional: true,
            reciprocal: false,
            transitive: true,
            // D-521: one subsystem group per subsystem member, while any number of members may
            // contain the same group (a dual's halves share theirs, §5.4.1).
            exclusive: Exclusive::Role(EndRole::From),
            priority: 0,
            effects: Effects {
                see: Some(Directed::BACK),
                act: Some(Directed::BACK),
                inseparable: None,
                one_shown: Some(OneShown::Off),
                side: Some(Directed::BACK),
                shown: None,
                present: None,
                listed: None,
                posts: Some(Directed::FORWARD),
                see_messages: None,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndRole {
    From,
    To,
    Peer,
}

/// §5.1/§5.3 step 2: which of a type's ends a live row claims. `false`/`true` on the wire are
/// `Off`/`All` (today's meaning: every end); a role string (`"from"` or `"to"`) claims only that
/// role's ends (D-521). `"all"` and null are accepted as `true` and `false`. A role belongs on a
/// directional type ([`RelType::exclusive_valid`]); on any other type no end has that role, so it
/// claims nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Exclusive {
    #[default]
    Off,
    All,
    Role(EndRole),
}

impl Exclusive {
    /// Whether a row of this type claims (and is tested on) the ends of `role`.
    pub fn claims(self, role: EndRole) -> bool {
        match self {
            Exclusive::Off => false,
            Exclusive::All => true,
            Exclusive::Role(r) => r == role,
        }
    }

    pub fn is_on(self) -> bool {
        self != Exclusive::Off
    }
}

impl Serialize for Exclusive {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Exclusive::Off => s.serialize_bool(false),
            Exclusive::All => s.serialize_bool(true),
            Exclusive::Role(EndRole::From) => s.serialize_str("from"),
            Exclusive::Role(EndRole::To) => s.serialize_str("to"),
            Exclusive::Role(EndRole::Peer) => s.serialize_str("peer"),
        }
    }
}

impl<'de> Deserialize<'de> for Exclusive {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::Null | Value::Bool(false) => Ok(Exclusive::Off),
            Value::Bool(true) => Ok(Exclusive::All),
            Value::String(s) => match s.as_str() {
                "all" => Ok(Exclusive::All),
                "from" => Ok(Exclusive::Role(EndRole::From)),
                "to" => Ok(Exclusive::Role(EndRole::To)),
                other => Err(serde::de::Error::custom(format!(
                    "exclusive must be false, true, \"from\" or \"to\", not \"{other}\""
                ))),
            },
            other => {
                Err(serde::de::Error::custom(format!("exclusive must be false, true, \"from\" or \"to\", not {other}")))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndKind {
    Member,
    Group,
    State,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub role: EndRole,
    pub kind: EndKind,
    pub id: String,
}

/// §5.2: one relationship row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relation {
    pub id: String,
    pub type_id: String,
    #[serde(default)]
    pub ends: Vec<End>,
    /// In force for `at` in `[since_at, until_at)`; null = always.
    #[serde(default)]
    pub since_at: Option<i64>,
    #[serde(default)]
    pub until_at: Option<i64>,
    /// The editor's label for "not sure this holds" (§5.2). D-261: the resolver never reads it — an
    /// uncertain row acts exactly like a certain one; only the label and the editor's warning differ.
    #[serde(default = "default_true")]
    pub certain: bool,
    #[serde(default)]
    pub deleted: bool,
    /// The row's priority; null uses the type's.
    #[serde(default)]
    pub priority: Option<i32>,
    /// Effect overrides, kept independently by LWW-F (§3.2, D-537). The per-subsystem switches are these.
    #[serde(default)]
    pub effects: EffectOverrides,
    /// On a row written with a `migration_source` (§3.6), the group its effects were written for: they count only
    /// while the pref decides the link and names this one. `""` is for none; null on any other row, whose effects are
    /// its own. [`relation_from_fields`] sets it and [`expand`] asks it.
    #[serde(default)]
    pub effects_for: Option<String>,
    /// §9.2's relationship subset, interpreted only by [`condition`].
    #[serde(default)]
    pub condition: Option<Value>,
    /// The first accepted creation seq (exclusivity visit order, §5.3 step 2); null while pending.
    #[serde(default)]
    pub created_seq: Option<u64>,
    /// Creation clock, used for pending rows and as the second visit key (HLC then id).
    #[serde(default)]
    pub created_hlc: Option<Hlc>,
    /// §3.6: the greatest clock among this row's own explicit link controls (`ends`, delete,
    /// restore). null means the row is a materialized fallback of the `member_subsystem:` pref, so
    /// the pref's winning clock is its clock.
    #[serde(default)]
    pub link_clock: Option<Hlc>,
    /// The op that carried that control: an equal clock is broken by the smaller op id (§3.6), and
    /// a control without one loses to a control that has one.
    #[serde(default)]
    pub link_op: Option<String>,
}

impl Default for Relation {
    fn default() -> Self {
        Relation {
            id: String::new(),
            type_id: String::new(),
            ends: Vec::new(),
            since_at: None,
            until_at: None,
            certain: true,
            deleted: false,
            priority: None,
            effects: EffectOverrides::default(),
            effects_for: None,
            condition: None,
            created_seq: None,
            created_hlc: None,
            link_clock: None,
            link_op: None,
        }
    }
}

/// §3.1: a stable id from a name, so two devices that ship a template or migrate the same link
/// write the same entity (precedent: D-090's profile field ids). A UUIDv8 from the first 16 bytes
/// of SHA-256 of `chorus.identity:<account id>:<name>`, version and variant bits set.
pub fn stable_id(account: &str, name: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("chorus.identity:{account}:{name}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

/// The stable id of the shipped Contains type (§3.1, §3.6).
pub fn contains_type_id(account: &str) -> String {
    stable_id(account, "reltype:contains")
}

/// Look up a type in `cfg.types`, falling back to the built-in Contains template before S1a
/// materializes it.
pub(super) fn lookup_type(cfg: &Config, type_id: &str) -> Option<RelType> {
    cfg.types
        .get(type_id)
        .cloned()
        .or_else(|| (type_id == contains_type_id(&cfg.account_id)).then(|| RelType::contains_for(&cfg.account_id)))
}

/// The stable id of the legacy `member_subsystem:` link's row (§3.6).
pub fn legacy_contains_id(account: &str, member: &str) -> String {
    stable_id(account, &format!("contains:{member}"))
}

// ─── §1.3 the resolver's output ──────────────────────────────────────────────

/// The time the answer is for, and the presence at that time.
pub struct Moment<'a> {
    pub at: i64,
    /// Folded with held ops left out (§8). Stage 2 re-resolves `presence.system`, so the fold and
    /// the resolver agree by construction; the cached `resolved` is what devices already hold.
    pub presence: &'a crate::front_projection::Current,
    /// "Read as": devices only; the server passes None (§1.2, D-155).
    pub reader: Option<&'a str>,
}

pub struct Resolution {
    /// Stage 2.
    pub presence: Settle<presence::Fronts>,
    /// Stage 3. Stage 4 is queried lazily from this with [`access`] (§1.3, §1.7).
    pub counted: Settle<expand::Counted>,
}

/// §1.6. `Settled` is the normal case; `Unsettled` still carries the deterministic fallback, so a
/// caller always has a usable answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Settle<T> {
    Settled { value: T, rounds: u8, closed: Vec<Vec<String>> },
    Unsettled { value: T, trace: Vec<T> },
}

impl<T> Settle<T> {
    /// A value reached without iteration (nothing in I1 iterates, §1.6's Φ₂ is I6).
    pub fn settled(value: T) -> Self {
        Settle::Settled { value, rounds: 0, closed: Vec::new() }
    }

    /// The value to use, settled or the fallback (§1.6 "Always a usable state").
    pub fn value(&self) -> &T {
        match self {
            Settle::Settled { value, .. } | Settle::Unsettled { value, .. } => value,
        }
    }

    pub fn is_settled(&self) -> bool {
        matches!(self, Settle::Settled { .. })
    }
}

/// §1.5: why a member is in a result. Names are the caller's job (`explain::sentence`), because
/// they are sealed and the server never builds sentences.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Recorded presence.
    Here {
        front: String,
        layers: Vec<String>,
    },
    /// Devices only.
    ReadAs,
    Edge {
        relation: String,
        reltype: String,
        effect: Effect,
        from: String,
        to: String,
    },
    /// A relation's condition was true / false.
    Condition {
        relation: String,
        held: bool,
    },
    /// A higher relation overrode a lower one.
    Priority {
        winner: String,
        loser: String,
        effect: Effect,
    },
    Listed {
        chat: String,
        member: String,
    },
    /// `via` is an inseparable edge (§5.7).
    Excluded {
        chat: String,
        member: String,
        via: Option<String>,
    },
    Lineage {
        remap: String,
        entry: String,
        from: String,
    },
    Maintainer {
        remap: String,
    },
    Blend {
        member: String,
        part: String,
    },
    Shown {
        relation: String,
        scope: ShowScope,
        picked: String,
    },
    ClosedCycle {
        members: Vec<String>,
    },
    Unsettled {
        stage: u8,
        rounds: u8,
    },
    /// Stage 5 only.
    Unknown {
        input: String,
    },
    /// A default rule decided this, e.g. "hide_private".
    Default {
        rule: &'static str,
    },
}

/// Resolve stages 1–3 for `cfg` at `m` (§1.3). Stage 4 is lazy (§1.7).
pub fn resolve(cfg: &Config, m: &Moment<'_>) -> Resolution {
    let fronting = cfg.prefs.fronting_layers();
    let presence = presence::resolve(&m.presence.system, &cfg.layer_follow, &cfg.locks, cfg.limit, &fronting);
    let counted = expand::counted(cfg, presence.value(), m.at);
    Resolution { presence, counted }
}

/// [`resolve`], reusing `cache`'s config-derived graph while `revision` (the caller's config
/// revision), the release and [`timed_bounds`]'s window are unchanged ([`expand::GraphCache`]).
/// The answer is exactly [`resolve`]'s.
pub fn resolve_reusing(cfg: &Config, m: &Moment<'_>, revision: &str, cache: &mut GraphCache) -> Resolution {
    let fronting = cfg.prefs.fronting_layers();
    let presence = presence::resolve(&m.presence.system, &cfg.layer_follow, &cfg.locks, cfg.limit, &fronting);
    let counted = expand::counted_reusing(cfg, presence.value(), m.at, revision, cache);
    Resolution { presence, counted }
}

/// `(latest timed boundary <= at, earliest timed boundary > at)` over the timed rows stages 1–3
/// read (IDENTITY §1.7): the time-rule transitions and their coverage, lineage remaps' windows,
/// relations' `since_at`/`until_at` (`expand` enforces those), and blend compositions' `since_at`.
/// The server's identity entries and [`expand::GraphCache`] both hold for this window (D-443:
/// one answer to "until when does this resolve hold").
/// `TimeRules`' coverage only bounds when the account actually has time rules: the default
/// `covered_until == 0` would otherwise clamp every interval to `[0, …)` for no reason.
pub fn timed_bounds(config: &Config, at: i64) -> (i64, i64) {
    let (mut le, mut gt) = condition::next_time_bounds(config, at);
    let mut consider = |b: i64| {
        if b <= at {
            le = le.max(b);
        } else {
            gt = gt.min(b);
        }
    };
    for rule in &config.relations {
        if let Some(since) = rule.since_at {
            consider(since);
        }
        if let Some(until) = rule.until_at {
            consider(until);
        }
    }
    for remap in &config.lineage.remaps {
        if remap.reversed {
            continue;
        }
        consider(remap.effective_at);
        if let Some(until) = remap.until_at {
            consider(until);
        }
    }
    for part in config.members.values().flat_map(|m| m.composition.iter()) {
        if let Some(since) = part.since_at {
            consider(since);
        }
    }
    for part in config.states.values().flat_map(|s| s.composition.iter()) {
        if let Some(since) = part.since_at {
            consider(since);
        }
    }
    (le, gt)
}

#[cfg(test)]
mod conformance;
#[cfg(test)]
mod tests;
