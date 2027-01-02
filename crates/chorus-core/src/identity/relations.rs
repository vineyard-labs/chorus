//! IDENTITY §§3.1–3.2, 13.1. Device display never grants access.
use super::*;
use crate::op::{Op, OpError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Acting {
    All,
    Display,
}

/// The ten effect field keys on `reltype.set` / `relationship.set` (IDENTITY §3.2, D-537).
pub const EFFECT_KEYS: [&str; 10] =
    ["see", "act", "side", "shown", "listed", "posts", "see_messages", "inseparable", "one_shown", "present"];

/// Account-owned D-540 starter template ids: Dual, Equivalent, Overseer, Contains (no Duality).
pub fn template(account: &str, id: &str) -> Option<&'static str> {
    if id == contains_type_id(account) {
        Some("contains")
    } else if id == stable_id(account, "reltype:dual") {
        Some("dual")
    } else if id == stable_id(account, "reltype:equivalent") {
        Some("equivalent")
    } else if id == stable_id(account, "reltype:overseer") {
        Some("overseer")
    } else {
        None
    }
}

/// Permanent built-in template ids that live `reltype.delete` cannot delete (§5.4.1, IDENTITY_STEP2 §6.1).
pub fn is_permanent_template(account: &str, id: &str) -> bool {
    matches!(template(account, id), Some("contains" | "dual"))
}

/// The four D-540 starter templates in their stable order: Dual, Equivalent, Overseer, Contains
/// (no separate Duality template).
pub const STARTER_TEMPLATES: [&str; 4] = ["dual", "equivalent", "overseer", "contains"];

/// Every D-540 starter template for `account` as `(name, stable_id, [v1_patch, v2_patch])`, built
/// through [`template_patches`] so the bridge export and the named helpers share one definition.
pub fn template_patches_all(account: &str) -> Vec<(&'static str, String, [Value; 2])> {
    STARTER_TEMPLATES
        .iter()
        .filter_map(|name| template_patches(account, name).map(|(id, patches)| (*name, id, patches)))
        .collect()
}

/// Build the `(stable_id, [v1_patch, v2_patch])` pair for one of the four D-540 starter templates
/// (`"dual"`, `"equivalent"`, `"overseer"`, `"contains"`). One builder so web and Android write
/// identical templates.
pub fn template_patches(account: &str, name: &str) -> Option<(String, [Value; 2])> {
    let (ty, display_name) = match name {
        "dual" => (RelType::dual(account), "Dual"),
        "equivalent" => (RelType::equivalent(account), "Equivalent"),
        "overseer" => (RelType::overseer(account), "Overseer"),
        "contains" => (RelType::contains_for(account), "Contains"),
        _ => return None,
    };
    let mut v2 = serde_json::to_value(&ty).unwrap_or_default();
    if let Some(fields) = v2.as_object_mut() {
        for key in ["id", "deleted", "is_symmetric"] {
            fields.remove(key);
        }
        if let Some(Value::Object(effects)) = fields.remove("effects") {
            for (k, v) in effects {
                if !v.is_null() {
                    fields.insert(k, v);
                }
            }
        }
    }
    let v1 = serde_json::json!({"name": display_name, "is_symmetric": ty.is_symmetric});
    Some((ty.id, [v1, v2]))
}

/// What a device writes the first time it records a dual (§5.4.1): the template's stable id and its
/// `reltype.set` payloads, each field in the version that knows it. One builder, so web and Android
/// can't write two different templates.
pub fn dual_patches(account: &str) -> (String, [Value; 2]) {
    template_patches(account, "dual").expect("dual is a built-in template")
}

/// Whether a `relationship.set` payload carries any D-537 `"inherit"` override-reset token
/// (top-level effect key, directed `{forward, back}`, or `present` purpose / direction).
pub fn payload_has_inherit(payload: &Value) -> bool {
    let Some(obj) = payload.as_object() else { return false };
    let is_inherit = |v: &Value| v.as_str() == Some("inherit");
    let dir_has_inherit = |v: &Value| {
        is_inherit(v)
            || v.as_object()
                .is_some_and(|m| m.get("forward").is_some_and(is_inherit) || m.get("back").is_some_and(is_inherit))
    };
    for key in EFFECT_KEYS {
        let Some(val) = obj.get(key) else { continue };
        if is_inherit(val) {
            return true;
        }
        if key == "present" {
            if val.as_object().is_some_and(|m| m.values().any(dir_has_inherit)) {
                return true;
            }
        } else if key != "inseparable" && key != "one_shown" && dir_has_inherit(val) {
            return true;
        }
    }
    false
}

/// Decode one SQLite relationship effect column value back into the JSON wire form that
/// [`EffectOverrides`] deserializes (D-537): SQL `NULL` / `"inherit"` → `None` (absent = Inherit),
/// `"null"` → `Some(Value::Null)` (Defer), `"0"`/`"1"` for `inseparable` → `Bool`, JSON object/text
/// otherwise. Shared by server loaders and rebuild tests.
pub fn decode_sql_effect_override(key: &str, raw: Option<&str>) -> Option<Value> {
    let text = raw?;
    if text == "inherit" {
        return None;
    }
    if text == "null" {
        return Some(Value::Null);
    }
    if key == "inseparable" {
        return match text {
            "0" | "false" => Some(Value::Bool(false)),
            "1" | "true" => Some(Value::Bool(true)),
            _ => serde_json::from_str(text).ok(),
        };
    }
    if text.starts_with('{') { serde_json::from_str(text).ok() } else { Some(Value::String(text.to_string())) }
}

/// Decode all ten SQLite relationship effect columns into [`EffectOverrides`] (D-537).
pub fn decode_sql_effects(columns: &[(&str, Option<&str>)]) -> Result<EffectOverrides, serde_json::Error> {
    let mut map = serde_json::Map::new();
    for &(key, raw) in columns {
        if let Some(val) = decode_sql_effect_override(key, raw) {
            map.insert(key.to_string(), val);
        }
    }
    crate::json::from_value(Value::Object(map))
}

pub(super) fn is_contains(id: &str, account: &str) -> bool {
    id == CONTAINS_RELTYPE || id == contains_type_id(account)
}

/// Whether `type_id` is `account`'s Contains type (stable id or legacy `"contains"`).
pub fn is_contains_type(account: &str, type_id: &str) -> bool {
    is_contains(type_id, account)
}

/// Whether `type_id` is one of the non-Contains D-540 starter templates (`dual`, `equivalent`,
/// `overseer`), all of which are functional types (§5.4, §11.1).
pub fn is_functional_template(account: &str, type_id: &str) -> bool {
    matches!(template(account, type_id), Some("dual" | "equivalent" | "overseer"))
}

/// A row's ends as a caller holds them: the raw `ends` JSON of an op or projected row, or the
/// decoded ends of a resolver row.
#[derive(Clone, Copy, Debug)]
pub enum RowEnds<'a> {
    Raw(Option<&'a Value>),
    Decoded(&'a [End]),
}

/// IDENTITY §3.6, the one definition of the bridge (D-443): whether row `row_id` of type `type_id`
/// with `ends` is `account`'s stable legacy Contains link, the one row the `member_subsystem:` pref
/// competes with. It is the Contains type, with exactly two ends, in either order, a `from` member
/// `m` and a `to` group, at `legacy_contains_id(m)`. Any other row at that id (another type, an
/// extra end, a `to` that is no group) is an ordinary row, which the pref cannot express: the pref
/// never consumes it, retargets it or restores it (R2a1 r4 and r5, Astra High). Projection
/// (`row_deleted`, `observe` through [`is_pref_copy`]), the gate (`needs_for`) and the resolver
/// (`containment_links`) all ask this.
pub fn is_stable_bridge(account: &str, row_id: &str, type_id: Option<&str>, ends: RowEnds) -> bool {
    if !type_id.is_some_and(|t| is_contains(t, account)) {
        return false;
    }
    // The raw adapter: an end that does not decode is no member or group end.
    let decoded: Vec<End>;
    let ends: &[End] = match ends {
        RowEnds::Decoded(ends) => ends,
        RowEnds::Raw(raw) => {
            let Some(arr) = raw.and_then(Value::as_array) else { return false };
            let Ok(ends) =
                arr.iter().map(|end| crate::json::from_value::<End>(end.clone())).collect::<Result<Vec<End>, _>>()
            else {
                return false;
            };
            decoded = ends;
            &decoded
        }
    };
    let [a, b] = ends else { return false };
    let from_member =
        |e: &End| e.role == EndRole::From && e.kind == EndKind::Member && row_id == legacy_contains_id(account, &e.id);
    let to_group = |e: &End| e.role == EndRole::To && e.kind == EndKind::Group;
    (from_member(a) && to_group(b)) || (from_member(b) && to_group(a))
}

/// Whether a type is read from → to when its stored `directional` is unset: a v1 type carries only
/// `is_symmetric`, and a type that is not symmetric reads its v1 row from → to (§3.5). The server
/// loader, `device_config` and admission all read an unset value this way.
pub fn directional_or_default(directional: Option<bool>, symmetric: bool) -> bool {
    directional.unwrap_or(!symmetric)
}

/// IDENTITY §5.1–§5.3, the one shape rule (D-443): whether a row's `ends` fit type `ty`. A `pair`
/// type takes exactly two ends; a symmetric type only `peer` ends; a directional type none; and
/// when the type lists its allowed `ends`, every end's kind must be listed for its role. A type
/// without `arity` (v1) is not limited in number. Admission asks it when the type is already
/// stored (`ingest`), and the resolver asks it for every live row, so a row admitted before its
/// type arrived, or before the type changed shape, gives no effect its type does not allow, on
/// the server and on devices alike (R2a2, Astra's r4 Medium). A `group` type takes any number of
/// ends that validate (2–32).
pub fn ends_fit_type(ty: &RelType, ends: &[End]) -> bool {
    if ty.arity.as_deref() == Some("pair") && ends.len() != 2 {
        return false;
    }
    ends.iter().all(|e| {
        let role = match e.role {
            EndRole::From => "from",
            EndRole::To => "to",
            EndRole::Peer => "peer",
        };
        let kind = match e.kind {
            EndKind::Member => "member",
            EndKind::Group => "group",
            EndKind::State => "state",
        };
        !(ty.is_symmetric && e.role != EndRole::Peer)
            && !(ty.directional && e.role == EndRole::Peer)
            && (ty.ends.is_null()
                || ty.ends.get(role).and_then(Value::as_array).is_some_and(|k| k.iter().any(|x| x == kind)))
    })
}

/// IDENTITY §3.6: whether `op` is a materialized copy of the `member_subsystem:` pref, which
/// carries no link clock of its own. That is a `relationship.set` with a non-null
/// `migration_source` that is, by its own payload, the whole bridge row ([`is_stable_bridge`]: the
/// Contains type and the exact pair). The write alone decides, so the answer never depends on
/// which of the row's ops arrived first; any other sourced write (sparse, another type, another
/// shape or id) is an ordinary link control, and the gate counts it as one (R2a1 r5).
pub fn is_pref_copy(op: &Op) -> bool {
    is_sourced(op)
        && op.scope.strip_prefix("account:").zip(op.entity()).is_some_and(|(account, row)| {
            let type_id = op.payload.get("type_id").and_then(Value::as_str);
            is_stable_bridge(account, row, type_id, RowEnds::Raw(op.payload.get("ends")))
        })
}

/// IDENTITY §3.6: a `relationship.set` that names a `migration_source` but is no pref copy
/// ([`is_pref_copy`]). Projection and the resolver read it as a link control with its own clock,
/// which can point the bridge away from the pref an old device reads, so the gate counts it
/// (R2a1 r5, Astra).
pub fn is_sourced_link_control(op: &Op) -> bool {
    is_sourced(op) && !is_pref_copy(op)
}

fn is_sourced(op: &Op) -> bool {
    op.kind == "relationship.set" && op.payload.get("migration_source").is_some_and(|v| !v.is_null())
}

/// Whether a folded `reltype.set` field map for `Contains` matches §5.4's shipped template
/// (ignoring v1 cosmetic fields like `name`/`color`/`icon` and absent v2 fields in partial writes).
pub fn contains_type_matches_template(fields: &serde_json::Map<String, Value>) -> bool {
    let directed_eq = |v: &Value, expected: Directed| {
        crate::json::from_value::<Directed>(v.clone()).ok().is_some_and(|d| d == expected)
    };
    let is_off_directed = |v: &Value| {
        v.is_null()
            || crate::json::from_value::<Directed>(v.clone())
                .ok()
                .is_some_and(|d| d == Directed::OFF || d == Directed::default())
    };
    for (k, v) in fields {
        let ok = match k.as_str() {
            "name" | "inverse_name" | "color" | "icon" | "deleted_at" | "created_at" | "account_id" | "clocks" => true,
            "is_symmetric" => v == false || v.as_i64() == Some(0),
            "arity" => v == "pair",
            "directional" => v == true,
            "reciprocal" => v == false,
            "transitive" => v == true,
            "exclusive" => v == "from",
            "template" => v == "contains",
            "priority" => v.as_i64() == Some(0),
            "ends" => *v == serde_json::json!({"from": ["member"], "to": ["group"]}),
            "see" | "act" | "side" => directed_eq(v, Directed::BACK),
            "posts" => directed_eq(v, Directed::FORWARD),
            "inseparable" => v.is_null() || v == false,
            "one_shown" => v.is_null() || v == "off",
            "shown" | "listed" | "see_messages" => is_off_directed(v),
            "present" => v.is_null() || v == "off",
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Whether a `reltype.set` field map carries any non-null effect (active effect or explicit veto).
/// A Basic name-only custom type (v1 fields only, or v2 with absent/null effects) returns `false`.
pub fn reltype_fields_are_functional(fields: &serde_json::Map<String, Value>) -> bool {
    EFFECT_KEYS.iter().any(|k| fields.get(*k).is_some_and(|v| !v.is_null()))
}

/// Whether `see_messages` is enabled or explicitly overridden on a payload (`reltype.set` or
/// `relationship.set`, D-265 / §11.1).
pub fn payload_enables_see_messages(payload: &serde_json::Map<String, Value>, is_type: bool) -> bool {
    let Some(v) = payload.get("see_messages") else { return false };
    if !is_type {
        // Any explicit override on a row (including null defer, "off" veto, or direction) counts.
        return v.as_str() != Some("inherit");
    }
    if v.is_null() {
        return false;
    }
    // On a type, any non-off `see_messages` value enables it (templates write `"off"`).
    crate::json::from_value::<Directed>(v.clone()).ok().is_none_or(|d| d != Directed::OFF && d != Directed::default())
}

/// IDENTITY_STEP2 §3 (R2a2), the positive legacy fast path: whether `cfg` holds nothing that a
/// reader answering from D-098's listing, the recorded front and the legacy front tables would get
/// wrong. True ONLY when every one of these holds:
///
/// - no active (unreversed) remap;
/// - the Contains type is absent or exactly the shipped template ([`RelType::contains_for`]), not
///   deleted;
/// - no row of any other type live at `at` with an effect beyond display (`acting` under the
///   release, asked only where §5.3 step 1 decides live rows);
/// - every Contains row, deleted ones included (`live_rows` can revive one whose id a newer pref
///   replaces), is the stable bridge ([`is_stable_bridge`]) with no time window, no condition, no
///   priority and no effect override: what the `member_subsystem:` pref says;
/// - `identity.fronting_layers` is unset and every front's `access` pool is unchanged
///   ([`super::presence::access_pool_is_legacy`] over stage 2's `fronts`), so the `access` pool is the
///   recorded Fronting and Co-conscious, and nothing above can widen it (no `present` edge);
/// - no `chat_exclude:` pref, not even a cleared one.
///
/// Anything else is answered by the resolver. The server's one gate for its listing shortcuts
/// (`access::identity::uses_legacy_fast_path`, D-443); false costs only time.
pub fn legacy_fast_path(cfg: &Config, fronts: &super::presence::Fronts, at: i64) -> bool {
    let account = cfg.account_id.as_str();
    if cfg.lineage.remaps.iter().any(|r| !r.reversed)
        || !super::presence::access_pool_is_legacy(fronts)
        || !cfg.prefs.fronting_layers.is_empty()
        || !cfg.prefs.chat_exclude.is_empty()
    {
        return false;
    }
    let contains_id = contains_type_id(account);
    if let Some(ty) = cfg.types.get(&contains_id) {
        let shipped = RelType::contains_for(account);
        if ty.deleted
            || ty.arity != shipped.arity
            || ty.ends != shipped.ends
            || ty.is_symmetric != shipped.is_symmetric
            || ty.directional != shipped.directional
            || ty.reciprocal != shipped.reciprocal
            || ty.transitive != shipped.transitive
            || ty.exclusive != shipped.exclusive
            || ty.priority != shipped.priority
            || ty.effects != shipped.effects
        {
            return false;
        }
    }
    // every Contains row, live or deleted, is the plain bridge (a pref-era `contains` id has no
    // type row and is read as the template): `live_rows` revives one whose id a newer
    // `member_subsystem:` pref replaces, tombstone or not (R2a2 review L1), so a deleted row that
    // is not the plain bridge could still give the resolver something the pref alone does not
    let contains_rows_plain =
        cfg.relations.iter().filter(|r| is_contains(&r.type_id, account)).all(|r| plain_bridge(account, r));
    contains_rows_plain && !super::expand::rows_act_beyond_display(cfg, fronts, at)
}

/// A Contains row (live or deleted: `live_rows` can revive a deleted bridge) that says exactly
/// what the `member_subsystem:` pref says (§3.6).
fn plain_bridge(account: &str, r: &Relation) -> bool {
    is_stable_bridge(account, &r.id, Some(&r.type_id), RowEnds::Decoded(&r.ends))
        && r.since_at.is_none()
        && r.until_at.is_none()
        && condition::row_is_unconditional(r)
        && r.priority.is_none()
        && r.effects.is_all_inherit()
}

/// Which effects of a type act (IDENTITY_STEP2 §3, D-536). Every type acts only once the release
/// enables `ident4`, because R2a2 flips that capability together with the server's loader of
/// non-Contains rows and the backfill. Until then the step-1 set holds exactly as on deploy 5:
/// Contains acts, every other type is display only, so the web remap preview and `identityShown`
/// cannot claim access the server does not enforce (R2a1 r2, Astra H1, Fox H1).
pub fn acting(ty: &RelType, account: &str, enabled_caps: &[&str]) -> Acting {
    if is_contains(&ty.id, account) || enabled_caps.contains(&crate::sync::CAP_IDENT4) {
        Acting::All
    } else {
        Acting::Display
    }
}

/// Replay-derived creation and explicit-link provenance for one `relationship` row
/// (IDENTITY §3.6, §5.3 step 2). Shared by core `model` projection and server `project.rs`
/// (`project_relationship_link`) so live ingest, rebuilds, and device projections agree verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationshipProvenance {
    /// Minimum accepted `seq` among valid `relationship.set` ops (None if all are pending).
    pub created_seq: Option<u64>,
    /// Minimum `hlc` among valid `relationship.set` ops.
    pub created_hlc: Option<Hlc>,
    /// Winning explicit (non-migration) link control's clock: greatest HLC, smallest op id.
    pub link_hlc: Option<Hlc>,
    /// Winning explicit (non-migration) link control's op id.
    pub link_op_id: Option<String>,
    /// Explicit `ends` JSON array from the winning explicit `relationship.set` that carried
    /// `ends`, persisted separately from `migration_source` writes so a delayed higher-HLC
    /// migration materialization can never overwrite an explicit user target (§3.6).
    pub explicit_ends: Option<Value>,
    /// Whether the winning explicit link control was a tombstone (`relationship.delete`).
    pub explicit_deleted: bool,
}

fn link_control_beats(hlc: Hlc, id: &str, cur_hlc: Option<Hlc>, cur_id: Option<&str>) -> bool {
    let Some(cur_hlc) = cur_hlc else { return true };
    match hlc.cmp(&cur_hlc) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match cur_id.filter(|s| !s.is_empty()) {
            Some(prev) => id < prev,
            None => !id.is_empty(),
        },
    }
}

impl RelationshipProvenance {
    /// Read stored provenance fields back from a projected `model::Row.fields` map.
    pub fn from_fields(fields: &serde_json::Map<String, Value>) -> Self {
        Self {
            created_seq: fields.get("created_seq").and_then(Value::as_u64),
            created_hlc: fields.get("created_hlc").and_then(Value::as_str).and_then(|s| s.parse().ok()),
            link_hlc: fields.get("link_hlc").and_then(Value::as_str).and_then(|s| s.parse().ok()),
            link_op_id: fields.get("link_op_id").and_then(Value::as_str).map(str::to_string),
            explicit_ends: fields.get("explicit_ends").filter(|v| v.is_array()).cloned(),
            explicit_deleted: fields.get("explicit_deleted").is_some_and(|v| v == true || v.as_i64() == Some(1)),
        }
    }

    /// Write provenance fields onto a projected `model::Row.fields` map.
    pub fn write_to_fields(&self, fields: &mut serde_json::Map<String, Value>) {
        if let Some(seq) = self.created_seq {
            fields.insert("created_seq".into(), Value::from(seq));
        }
        if let Some(hlc) = self.created_hlc {
            fields.insert("created_hlc".into(), Value::String(hlc.to_string()));
        }
        if let Some(hlc) = self.link_hlc {
            fields.insert("link_hlc".into(), Value::String(hlc.to_string()));
        }
        if let Some(id) = &self.link_op_id {
            fields.insert("link_op_id".into(), Value::String(id.clone()));
        }
        if let Some(ends) = &self.explicit_ends {
            fields.insert("explicit_ends".into(), ends.clone());
        } else {
            fields.remove("explicit_ends");
        }
        if self.explicit_deleted {
            fields.insert("explicit_deleted".into(), Value::Bool(true));
        } else {
            fields.remove("explicit_deleted");
        }
    }

    /// The ends a projected row reads, given its LWW `ends` field (IDENTITY §3.6, R2a1 r2 Fox L1):
    /// the winning explicit control's ends; none when that control is a v1 write, whose ends are
    /// its own `from_member_id` / `to_id` fields (an older v2 `ends` it outranks no longer speaks
    /// for the row); the LWW field while no explicit control has won. One answer for
    /// `device_config` and the server's `relation_end` index.
    pub fn link_ends<'a>(&'a self, lww: Option<&'a Value>) -> Option<&'a Value> {
        match &self.explicit_ends {
            Some(ends) => Some(ends),
            None if self.link_hlc.is_some() && !self.explicit_deleted => None,
            None => lww,
        }
    }

    /// Whether projected row `row_id` of type `type_id` is deleted (IDENTITY §3.6, R2a1 r2 Astra
    /// H2). `tombstoned` is the row's LWW `deleted_at`, which only a delete ever sets. The stable
    /// legacy Contains row with a link clock follows its winning explicit link control both ways,
    /// before the pref competes with it: an explicit write newer than an unlink relinks it. Every
    /// other row keeps its tombstone, a row of another type at that id among them (R2a1 r4, Astra
    /// Medium), and an explicit delete always deletes.
    pub fn row_deleted(
        &self,
        account: &str,
        row_id: &str,
        type_id: Option<&str>,
        ends: Option<&Value>,
        tombstoned: bool,
    ) -> bool {
        if self.link_hlc.is_some() && is_stable_bridge(account, row_id, type_id, RowEnds::Raw(ends)) {
            self.explicit_deleted
        } else {
            tombstoned || self.explicit_deleted
        }
    }

    /// Fold one already-validated `relationship.*` op into provenance (order-independent).
    pub fn observe(&mut self, op: &Op) {
        match op.kind.as_str() {
            "relationship.set" => {
                if let Some(seq) = op.seq.and_then(|s| u64::try_from(s).ok()) {
                    self.created_seq = Some(self.created_seq.map_or(seq, |cur| cur.min(seq)));
                }
                self.created_hlc = Some(self.created_hlc.map_or(op.hlc, |cur| cur.min(op.hlc)));
                // IDENTITY §3.6: a write carrying a non-null `migration_source` on the stable legacy
                // row is a materialized fallback of the `member_subsystem:` pref and carries no
                // link clock of its own. Only that row is a pref copy: on any other row the same
                // write is an ordinary link control (R2a1 r2, Astra H3). §3.6's materialization is
                // the whole row, so the write itself must name the Contains type and the exact
                // pair: a sparse sourced edit, or one of another type, keeps its link clock, and
                // the answer never depends on which of the row's ops arrived first (R2a1 r4).
                if is_pref_copy(op) {
                    return;
                }
                let explicit_ends = op.payload.get("ends").filter(|v| v.is_array());
                let v1_ends =
                    op.v == 1 && (op.payload.get("from_member_id").is_some() || op.payload.get("to_id").is_some());
                if (explicit_ends.is_some() || v1_ends)
                    && link_control_beats(op.hlc, &op.id, self.link_hlc, self.link_op_id.as_deref())
                {
                    self.link_hlc = Some(op.hlc);
                    self.link_op_id = Some(op.id.clone());
                    self.explicit_ends = explicit_ends.cloned();
                    self.explicit_deleted = false;
                }
            }
            "relationship.delete" if link_control_beats(op.hlc, &op.id, self.link_hlc, self.link_op_id.as_deref()) => {
                self.link_hlc = Some(op.hlc);
                self.link_op_id = Some(op.id.clone());
                self.explicit_ends = None;
                self.explicit_deleted = true;
            }
            _ => {}
        }
    }
}

/// Fold replay-derived creation and explicit-link provenance over all ops of one `relationship`
/// entity (IDENTITY §3.6, §5.3 step 2). Order-independent; ignores invalid, opaque, or purged ops.
pub fn fold_legacy_contains_link<'a>(ops: impl IntoIterator<Item = &'a Op>) -> RelationshipProvenance {
    let mut prov = RelationshipProvenance::default();
    for op in ops {
        if !matches!(crate::op::validate(op), Ok(crate::op::Known::Yes(_))) {
            continue;
        }
        prov.observe(op);
    }
    prov
}

pub(crate) fn validate_patch(op: &Op) -> Result<(), OpError> {
    let p = &op.payload;
    let bad = || OpError::BadPayload("invalid v2 relation patch".into());
    let is_type = op.kind == "reltype.set";
    let has = |k: &str| p.get(k).is_some();
    if !condition::valid_patch(op)
        || ["directional", "reciprocal", "transitive", "certain"].iter().any(|k| has(k) && !p[k].is_boolean())
        || (has("priority")
            && (is_type || !p["priority"].is_null())
            && !p["priority"].as_i64().is_some_and(|i| (-1000..=1000).contains(&i)))
        || ["since_at", "until_at"].iter().any(|k| !p[k].is_null() && !p[k].is_i64())
        || matches!((p["since_at"].as_i64(),p["until_at"].as_i64()),(Some(a),Some(b)) if a>=b)
        || ["type_id", "supersedes", "migration_source"]
            .iter()
            .any(|k| has(k) && !p[k].is_null() && p[k].as_str().is_none_or(str::is_empty))
    {
        return Err(bad());
    }
    if is_type {
        // D-537: "inherit" is refused on reltype.set; Effects parser rejects it and any unknown keys.
        let effects: Effects = crate::json::from_value(p.clone()).map_err(|_| bad())?;
        if let Some(PresentValue::ByPurpose(map)) = &effects.present
            && map.keys().any(|k| !expand::PURPOSES.contains(&k.as_str()))
        {
            return Err(bad());
        }
    } else {
        // D-537: "inherit" requires relationship.set v3; refused on v2.
        if op.v < 3 && payload_has_inherit(p) {
            return Err(bad());
        }
        let overrides: EffectOverrides = crate::json::from_value(p.clone()).map_err(|_| bad())?;
        if let Override::Set(PresentOverride::ByPurpose(map)) = &overrides.present
            && map.keys().any(|k| !expand::PURPOSES.contains(&k.as_str()))
        {
            return Err(bad());
        }
    }
    if p["one_shown"].is_object() && !p["one_shown"]["scopes"].is_array() {
        return Err(bad());
    }
    if is_type {
        if let Some(value) = p.get("template") {
            let account = op.scope.strip_prefix("account:").ok_or_else(bad)?;
            let name = value.as_str().ok_or_else(bad)?;
            if op.entity().and_then(|id| template(account, id)) != Some(name) {
                return Err(bad());
            }
        }
        if has("arity") && !matches!(p["arity"].as_str(), Some("group" | "pair")) {
            return Err(bad());
        }
        let directional = p["directional"].as_bool();
        if has("exclusive")
            && !(p["exclusive"].is_boolean()
                || (matches!(p["exclusive"].as_str(), Some("from" | "to")) && directional != Some(false)))
        {
            return Err(bad());
        }
        if has("ends") {
            let ends = p["ends"].as_object().ok_or_else(bad)?;
            let peer = ends.contains_key("peer");
            if directional == Some(peer)
                || if peer {
                    ends.len() != 1
                } else {
                    ends.len() != 2 || !ends.contains_key("from") || !ends.contains_key("to")
                }
                || ends.values().any(|v| {
                    !v.as_array().is_some_and(|k| {
                        !k.is_empty() && k.iter().all(|x| matches!(x.as_str(), Some("member" | "group")))
                    })
                })
            {
                return Err(bad());
            }
        }
    } else {
        if (has("form") && p["form"] != "v2")
            || (!has("form") && ["type_id", "note", "to_label", "visibility"].iter().any(|k| has(k)))
        {
            return Err(bad());
        }
        if has("ends") {
            let ends: Vec<End> = crate::json::from_value(p["ends"].clone()).map_err(|_| bad())?;
            let role = |r| ends.iter().any(|e| e.role == r);
            if !(2..=32).contains(&ends.len())
                || ends.iter().any(|e| e.id.is_empty() || e.kind == EndKind::State)
                || // At most 32 ends. Compare in place without allocating an index.
                ends.iter().enumerate().any(|(i,e)|ends[..i].iter().any(|p|p.kind==e.kind && p.id==e.id))
                || if role(EndRole::Peer) {
                    role(EndRole::From) || role(EndRole::To)
                } else {
                    !role(EndRole::From) || !role(EndRole::To)
                }
            {
                return Err(bad());
            }
        }
    }
    Ok(())
}

/// Client projections carry account-scoped rows and the already folded current fronts.
/// Never use this device view as a server authorization decision.
pub fn device_config(projection: &Value, account: &str) -> Config {
    let mut cfg = Config { account_id: account.into(), ..Config::default() };
    let rows = |table: &str| {
        projection["rows"][table].as_object().into_iter().flatten().filter_map(|(id, row)| {
            let f = &row["fields"];
            (row["exists"] == true
                && ["account_id", "created_by_account_id"]
                    .iter()
                    .all(|k| f[k].as_str().is_none_or(|a| a.is_empty() || a == account)))
            .then_some((id, f))
        })
    };
    cfg.lineage = lineage::from_device(projection, account);
    if let Some((_, fields)) = rows("system").find(|(id, _)| id.as_str() == account) {
        cfg.time_rules = condition::from_fields(fields);
    }
    for (id, f) in rows("member") {
        cfg.members.insert(
            id.clone(),
            Member {
                id: id.clone(),
                archived: !f["archived_at"].is_null(),
                deleted: !f["deleted_at"].is_null(),
                is_self: f["is_self"] == true || f["is_self"] == 1,
                visibility: f["visibility"].clone(),
                notify_policy: crate::json::from_value(f["notify_policy"].clone()).unwrap_or_default(),
                ..Member::default()
            },
        );
    }
    for (id, f) in rows("member_group") {
        cfg.groups.insert(
            id.clone(),
            Group {
                id: id.clone(),
                kind: if f["kind"] == "group" { GroupKind::Group } else { GroupKind::Subsystem },
                parent: f["effective_parent_id"].as_str().or_else(|| f["parent_id"].as_str()).map(str::to_owned),
                deleted: !f["deleted_at"].is_null(),
                visibility: f["visibility"].clone(),
                members: Vec::new(),
            },
        );
    }
    for (key, present) in projection["sets"]["group_membership"].as_object().into_iter().flatten() {
        if present == true
            && let Some((id, json)) = key.split_once('|')
            && let Some(group) = cfg.groups.get_mut(id)
            && let Ok(v) = serde_json::from_str::<Value>(json)
            && let Some(m) = v["member_id"].as_str()
        {
            group.members.push(m.into())
        }
    }
    let prefix = format!("{account}||");
    // Unacknowledged account prefs (empty author) override stamped values.
    for prefix in [prefix.as_str(), "||"] {
        for (id, f) in rows("pref") {
            let Some(key) = id.strip_prefix(prefix) else { continue };
            let v = &f["value"];
            match key {
                "identity.limit" => cfg.limit = v.as_u64().map_or(DEFAULT_LIMIT, |n| n.clamp(1, 32) as u8),
                "identity.fronting_layers" => {
                    cfg.prefs.fronting_layers = crate::json::from_value(v.clone()).unwrap_or_default()
                }
                "chat.hide_private" => cfg.prefs.hide_private = v != false,
                _ => {
                    if let Some(m) = key.strip_prefix("member_subsystem:") {
                        let clock = f["hlc"].as_str().and_then(|s| s.parse().ok()).unwrap_or_default();
                        let op_id = f["op_id"].as_str().unwrap_or_default().to_string();
                        cfg.prefs.member_subsystem.insert(m.into(), (v.as_str().map(str::to_owned), clock, op_id));
                    } else if let Some(c) = key.strip_prefix("chat_exclude:") {
                        cfg.prefs.chat_exclude.insert(c.into(), crate::json::from_value(v.clone()).unwrap_or_default());
                    }
                }
            }
        }
    }
    for (id, f) in rows("relationship_type") {
        if let Some(ty) = type_from_fields(id, f) {
            cfg.types.insert(id.clone(), ty);
        }
    }
    for (id, f) in rows("relationship") {
        if let Some(row) = relation_from_fields(account, id, f, &cfg.types, &cfg.members) {
            cfg.relations.push(row);
        }
    }
    cfg
}

/// The relation type a projected `relationship_type` row's fields describe (IDENTITY §3.3), field
/// names as the op catalogue writes them (`directional`, `exclusive`, the effect keys, …). The one
/// reading of a stored type (D-443): `device_config` passes the device projection's fields, and the
/// server loader (`access::identity`) its SQL columns under the same names. An unset `directional`
/// follows [`directional_or_default`]. `None` for fields that do not decode.
pub fn type_from_fields(id: &str, f: &Value) -> Option<RelType> {
    let mut data = f.clone();
    data["id"] = Value::from(id);
    data["deleted"] = Value::from(!f["deleted_at"].is_null());
    data["effects"] = f.clone();
    let symmetric = f["is_symmetric"] == true || f["is_symmetric"] == 1;
    data["is_symmetric"] = Value::Bool(symmetric);
    if f["directional"].is_null() {
        data["directional"] = Value::Bool(directional_or_default(None, symmetric));
    }
    crate::json::from_value(data).ok()
}

/// The relation a projected `relationship` row's fields describe (IDENTITY §3.3, §3.6), read
/// against the account's `types` and `members`: the ends are the winning link control's
/// ([`RelationshipProvenance::link_ends`]), deletion is [`RelationshipProvenance::row_deleted`]
/// (the stable bridge with a link clock follows its winning explicit link control both ways, and a
/// deleted bridge keeps its ends), and a v1 row names its two members in its own columns. The one
/// reading of a stored row (D-443) for `device_config` and the server loader. `None` for a row
/// that does not decode, or a v1 row whose ends are not two of the account's members.
pub fn relation_from_fields(
    account: &str,
    id: &str,
    f: &Value,
    types: &BTreeMap<String, RelType>,
    members: &BTreeMap<String, Member>,
) -> Option<Relation> {
    let mut data = f.clone();
    data["id"] = Value::from(id);
    data["effects"] = f.clone();
    data["effects_for"] = Value::Null;
    if !f["created_seq"].is_null() {
        data["created_seq"] = f["created_seq"].clone();
    }
    if !f["created_hlc"].is_null() {
        data["created_hlc"] = f["created_hlc"].clone();
    }
    if !f["link_hlc"].is_null() {
        data["link_clock"] = f["link_hlc"].clone();
    }
    if !f["link_op_id"].is_null() {
        data["link_op"] = f["link_op_id"].clone();
    }
    let prov = f.as_object().map(RelationshipProvenance::from_fields).unwrap_or_default();
    let ends = prov.link_ends(f.get("ends").filter(|v| v.is_array())).cloned();
    if let Some(fields) = data.as_object_mut() {
        match ends {
            Some(ends) => fields.insert("ends".into(), ends),
            None => fields.remove("ends"),
        };
    }
    data["deleted"] =
        Value::Bool(prov.row_deleted(account, id, f["type_id"].as_str(), data.get("ends"), !f["deleted_at"].is_null()));
    let mut row = crate::json::from_value::<Relation>(data).ok()?;
    // §3.6: a row that names a `migration_source` is the pref's, and its effects are the switches written with it, for
    // the group that `ends` as last written names. Whoever's member those ends name need not be asked: a write that
    // names another one is the row's own, so it decides the link too, and then no switch counts.
    if !f["migration_source"].is_null() {
        let to = f["ends"].as_array().and_then(|ends| ends.iter().find(|e| e["role"] == "to"));
        row.effects_for = Some(to.and_then(|e| e["id"].as_str()).unwrap_or_default().into());
    }
    if row.ends.is_empty() {
        let (Some(from), Some(to)) = (f["from_member_id"].as_str(), f["to_id"].as_str()) else {
            return None;
        };
        if f["to_kind"] != "member" || !members.contains_key(from) || !members.contains_key(to) {
            return None;
        }
        let same = types.get(&row.type_id).is_some_and(|t| t.is_symmetric);
        for (id, role) in [(from, EndRole::From), (to, EndRole::To)] {
            row.ends.push(End { id: id.into(), kind: EndKind::Member, role: if same { EndRole::Peer } else { role } });
        }
    }
    Some(row)
}

/// Own display at `at` (milliseconds). Pass rows for system (time_rules), member, member_group,
/// relationship_type, relationship, pref, remap, remap_entry and remap_member,
/// sets.group_membership, and front_systems[account].resolved (or legacy
/// fronts[account].current). No messages. Returns groups in priority order
/// (rows leading first, members current and ordered), hidden_lists of current
/// ids and hidden_fronts keyed by front, containing stored member ids.
pub fn identity_shown(projection: &Value, account: &str, at: i64) -> expand::Hidden {
    let cfg = device_config(projection, account);
    let resolved = &projection["front_systems"][account]["resolved"];
    // D-181: an unavailable follow keeps its own entries for recovery display, while deleted
    // fronts are not displayed and neither unavailable nor deleted fronts satisfy a condition.
    // Both the displayed set and the condition input go through condition's shared adapters.
    let mut decoded: Vec<(&str, bool, crate::front_system::FollowState, Vec<crate::front_system::Presence>)> =
        Vec::new();
    if let Some(named) = resolved.as_object() {
        for (id, front) in named {
            let (deleted, state, entries) = condition::projected_front(front);
            decoded.push((id.as_str(), deleted, state, entries));
        }
    } else {
        let entries: Vec<crate::front::Entry> =
            crate::json::from_value(projection["fronts"][account]["current"].clone()).unwrap_or_default();
        decoded.push((
            account,
            false,
            crate::front_system::FollowState::Independent,
            entries.iter().map(crate::front_history::presence).collect(),
        ));
    }
    let active: Vec<_> =
        decoded.iter().filter(|(_, deleted, _, _)| !deleted).map(|(id, _, _, e)| (*id, e.as_slice())).collect();
    let recorded = condition::recorded_projected(&decoded);
    let conditions = condition::eligibility(&cfg, &recorded, at);
    expand::shown(&cfg, &active, at, &conditions)
}
