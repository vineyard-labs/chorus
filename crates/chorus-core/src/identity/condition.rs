//! D-200 / D-443: the sole relationship-condition and offset-schedule interpreter.
//! All moments, recorded presence and UTC transitions come from the caller.
use super::{Config, TimeRules, lineage};
use crate::{
    front::SubjectType,
    front_system::{FollowState, Presence, ResolvedFront},
    hlc::Hlc,
    model::Row,
    op::Op,
};
use serde_json::{Value, json};

pub type Recorded<'a> = [(&'a str, &'a [Presence])];
const MINUTE: i128 = 60_000;
const DAY: i128 = 86_400_000;

/// D-181: which resolved fronts count as recorded presence for a condition. A deleted front is
/// never present, and an unavailable follow's retained own entries are display-only recovery
/// fallback. This is the one predicate every front adapter (resolver, preview, display bridge)
/// uses; display bridges keep unavailable entries in their displayed set, only conditions exclude
/// them.
pub fn recorded_presence(deleted: bool, state: FollowState) -> bool {
    !deleted && state != FollowState::Unavailable
}

/// Decode `(deleted, state, effective)` from one projected resolved front. Partial and legacy
/// front objects are tolerated: a missing `deleted` is false, a missing `state` is independent,
/// and an unknown state is treated as unavailable so it never acts as recorded presence.
pub fn projected_front(front: &Value) -> (bool, FollowState, Vec<Presence>) {
    let deleted = front.get("deleted").and_then(Value::as_bool).unwrap_or(false);
    let state = match front.get("state").and_then(Value::as_str) {
        Some(s) => {
            serde_json::from_value::<FollowState>(Value::String(s.to_owned())).unwrap_or(FollowState::Unavailable)
        }
        None => FollowState::Independent,
    };
    let entries = front
        .get("effective")
        .cloned()
        .and_then(|v| serde_json::from_value::<Vec<Presence>>(v).ok())
        .unwrap_or_default();
    (deleted, state, entries)
}

/// The shared recorded-presence filter for projected fronts. The display bridge and any JSON front
/// adapter build their condition input through this and [`recorded_presence`], never their own copy.
pub fn recorded_projected<'a>(
    fronts: &'a [(&'a str, bool, FollowState, Vec<Presence>)],
) -> Vec<(&'a str, &'a [Presence])> {
    fronts
        .iter()
        .filter(|(_, deleted, state, _)| recorded_presence(*deleted, *state))
        .map(|(id, _, _, effective)| (*id, effective.as_slice()))
        .collect()
}

/// Resolved-front adapter for stage 2 presence; uses the same predicate as [`recorded_projected`].
pub fn recorded(fronts: &crate::map::Map<String, ResolvedFront>) -> Vec<(&str, &[Presence])> {
    fronts
        .iter()
        .filter(|(_, f)| recorded_presence(f.deleted, f.state))
        .map(|(id, f)| (id.as_str(), f.effective.as_slice()))
        .collect()
}

fn minute(s: &Value) -> Option<i64> {
    let s = s.as_str()?;
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' || [0, 1, 3, 4].iter().any(|&i| !b[i].is_ascii_digit()) {
        return None;
    }
    let h = (b[0] - b'0') as i64 * 10 + (b[1] - b'0') as i64;
    let m = (b[3] - b'0') as i64 * 10 + (b[4] - b'0') as i64;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Validate only the relationship subset (64 nodes, depth 8); states wait for I6.
pub fn valid(expr: &Value) -> bool {
    fn walk(v: &Value, depth: usize, count: &mut usize) -> bool {
        *count += 1;
        if depth > 8 || *count > 64 {
            return false;
        }
        if v.is_boolean() {
            return true;
        }
        let Some(m) = v.as_object().filter(|m| m.len() == 1) else { return false };
        match m.iter().next().unwrap() {
            (k, v) if k == "all" || k == "any" => {
                v.as_array().is_some_and(|xs| xs.iter().all(|x| walk(x, depth + 1, count)))
            }
            (k, v) if k == "not" => walk(v, depth + 1, count),
            (k, v) if k == "present" => {
                let Some(p) = v.as_object() else { return false };
                let who = &v["who"];
                let owned = who == "anyone"
                    || who.as_object().is_some_and(|w| {
                        w.len() == 1
                            && w.iter().all(|(k, id)| {
                                matches!(k.as_str(), "member" | "group") && id.as_str().is_some_and(|s| !s.is_empty())
                            })
                    });
                owned
                    && p.keys().all(|k| matches!(k.as_str(), "who" | "front" | "layers"))
                    && p.get("front").is_none_or(|f| f.as_str().is_some_and(|s| !s.is_empty()))
                    && p.get("layers").is_none_or(|ls| {
                        ls.as_array().is_some_and(|ls| {
                            ls.len() <= 32 && ls.iter().all(|l| l.as_str().is_some_and(|s| !s.is_empty()))
                        })
                    })
            }
            (k, v) if k == "time" => {
                v.as_object().is_some_and(|p| p.keys().all(|k| matches!(k.as_str(), "from" | "to" | "days" | "zone")))
                    && minute(&v["from"]).is_some()
                    && minute(&v["to"]).is_some()
                    && v["zone"] == "system"
                    && v.get("days").is_none_or(|ds| {
                        ds.as_array().is_some_and(|ds| {
                            ds.len() <= 7 && ds.iter().all(|d| d.as_i64().is_some_and(|d| (1..=7).contains(&d)))
                        })
                    })
            }
            _ => false,
        }
    }
    walk(expr, 1, &mut 0)
}

pub fn valid_patch(op: &Op) -> bool {
    op.payload.get("condition").is_none_or(|e| e.is_null() || valid(e))
}

/// A time test is false outside explicit coverage; no timezone database is consulted.
fn offset(rules: &TimeRules, at: i64) -> Option<i32> {
    if rules.version != 1 || at >= rules.covered_until {
        return None;
    }
    let i = rules.transitions.partition_point(|(t, _)| *t <= at);
    i.checked_sub(1).map(|i| rules.transitions[i].1)
}

/// Evaluate against recorded stage-2 presence, never inferred relation pools.
pub fn eval(cfg: &Config, fronts: &Recorded<'_>, at: i64, expr: &Value) -> bool {
    if !valid(expr) {
        return false;
    }
    eval_valid(cfg, fronts, at, expr)
}

fn eval_valid(cfg: &Config, fronts: &Recorded<'_>, at: i64, e: &Value) -> bool {
    if let Some(b) = e.as_bool() {
        return b;
    }
    if let Some(xs) = e.get("all").and_then(Value::as_array) {
        return xs.iter().all(|x| eval_valid(cfg, fronts, at, x));
    }
    if let Some(xs) = e.get("any").and_then(Value::as_array) {
        return xs.iter().any(|x| eval_valid(cfg, fronts, at, x));
    }
    if let Some(x) = e.get("not") {
        return !eval_valid(cfg, fronts, at, x);
    }
    if let Some(p) = e.get("present") {
        let front = p["front"].as_str().unwrap_or(&cfg.account_id);
        let Some((_, entries)) = fronts.iter().find(|(id, _)| *id == front) else { return false };
        let who = &p["who"];
        let ids: Vec<String> = if let Some(m) = who["member"].as_str() {
            lineage::resolve_current(&cfg.lineage, &[m.to_string()], at)
        } else if let Some(g) = who["group"].as_str() {
            cfg.groups
                .get(g)
                .filter(|g| !g.deleted)
                .map(|g| lineage::resolve_current(&cfg.lineage, &g.members, at))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        return entries.iter().any(|p| {
            if p.subject_type != SubjectType::Member
                || e["present"].get("layers").is_some_and(|ls| !ls.as_array().unwrap().iter().any(|l| l == &p.layer_id))
            {
                return false;
            }
            let matches =
                |id: &String| cfg.members.get(id).is_some_and(|m| m.active()) && (who == "anyone" || ids.contains(id));
            if cfg.lineage.remaps.is_empty() {
                matches(&p.subject_id)
            } else {
                lineage::resolve_current(&cfg.lineage, std::slice::from_ref(&p.subject_id), at).iter().any(matches)
            }
        });
    }
    let t = &e["time"];
    let Some(off) = offset(&cfg.time_rules, at) else { return false };
    let local = i128::from(at) + i128::from(off) * MINUTE;
    let day = local.div_euclid(DAY);
    let min = local.rem_euclid(DAY) / MINUTE;
    // ISO weekdays: 1970-01-01 was Thursday. An overnight range belongs to the
    // weekday on which it starts (including its early-morning tail).
    let from = i128::from(minute(&t["from"]).unwrap());
    let to = i128::from(minute(&t["to"]).unwrap());
    let owner_day = day - i128::from(from > to && min < to);
    let weekday = (owner_day + 3).rem_euclid(7) + 1;
    let on_day =
        t.get("days").is_none_or(|ds| ds.as_array().unwrap().iter().any(|d| d.as_i64() == Some(weekday as i64)));
    on_day
        && if from < to {
            from <= min && min < to
        } else if from > to {
            min >= from || min < to
        } else {
            true
        }
}

/// A conditional row always requires the full resolver, even when it currently holds.
pub fn row_is_unconditional(row: &super::Relation) -> bool {
    row.condition.is_none()
}

/// Copy the optional SQL value into the same field the device projector decodes.
pub fn insert_projected(fields: &mut serde_json::Map<String, Value>, value: Option<Value>) {
    if let Some(value) = value {
        fields.insert("condition".into(), value);
    }
}

/// Cache key: a presence-only switch may reuse the graph only if every row's
/// condition has the same answer. No caller reads `Relation.condition` itself.
pub fn eligibility(cfg: &Config, fronts: &Recorded<'_>, at: i64) -> Vec<bool> {
    cfg.relations.iter().map(|r| r.condition.as_ref().is_none_or(|e| eval(cfg, fronts, at, e))).collect()
}

/// Nearest bounds for every condition's local-time boundaries. Offset changes
/// and coverage are also bounds, including when `at` is outside coverage.
pub fn next_time_bounds(cfg: &Config, at: i64) -> (i64, i64) {
    let mut lo = i64::MIN;
    let mut hi = i64::MAX;
    let mut add = |b: i128| {
        if let Ok(b) = i64::try_from(b) {
            if b <= at { lo = lo.max(b) } else { hi = hi.min(b) }
        }
    };
    for &(t, _) in &cfg.time_rules.transitions {
        add(t.into());
    }
    if !cfg.time_rules.transitions.is_empty() {
        add(cfg.time_rules.covered_until.into());
    }
    if let Some(off) = offset(&cfg.time_rules, at) {
        let off = i128::from(off) * MINUTE;
        let day = (i128::from(at) + off).div_euclid(DAY);
        fn visit(e: &Value, day: i128, off: i128, add: &mut impl FnMut(i128)) {
            if let Some(t) = e.get("time")
                && let (Some(from), Some(to)) = (minute(&t["from"]), minute(&t["to"]))
            {
                for d in (day - 1)..=(day + 1) {
                    for m in [0, from, to] {
                        add(d * DAY + i128::from(m) * MINUTE - off);
                    }
                }
            }
            for k in ["all", "any"] {
                for x in e.get(k).and_then(Value::as_array).into_iter().flatten() {
                    visit(x, day, off, add);
                }
            }
            if let Some(x) = e.get("not") {
                visit(x, day, off, add);
            }
        }
        for r in &cfg.relations {
            if let Some(e) = &r.condition {
                visit(e, day, off, &mut add);
            }
        }
    }
    (lo, hi)
}

/// All explicit ids in a condition, shared by server ingest and access/reference.
/// An unknown id is left to the caller's usual offline-ordering ownership rule.
pub fn references(op: &Op) -> Vec<(&'static str, &str)> {
    fn walk<'a>(e: &'a Value, out: &mut Vec<(&'static str, &'a str)>) {
        if let Some(p) = e.get("present") {
            for (key, table) in [("member", "member"), ("group", "member_group")] {
                if let Some(id) = p["who"][key].as_str() {
                    out.push((table, id));
                }
            }
            if let Some(id) = p["front"].as_str() {
                out.push(("named_front", id));
            }
            for l in p["layers"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                if !matches!(l, "front" | "cocon" | "present") {
                    out.push(("front_layer", l));
                }
            }
        }
        for k in ["all", "any"] {
            for x in e.get(k).and_then(Value::as_array).into_iter().flatten() {
                walk(x, out);
            }
        }
        if let Some(x) = e.get("not") {
            walk(x, out);
        }
    }
    let mut out = Vec::new();
    if let Some(e) = op.payload.get("condition") {
        walk(e, &mut out);
    }
    out
}

/// Structural validation only: devices supply IANA zone names and transitions.
/// Initial forward coverage / automatic renewal is the device writer's contract.
pub fn valid_time_rules(v: &Value) -> bool {
    if !v.as_object().is_some_and(|m| {
        m.keys().all(|k| matches!(k.as_str(), "version" | "tz" | "tz_clock" | "transitions" | "covered_until"))
    }) {
        return false;
    }
    let Ok(r) = serde_json::from_value::<TimeRules>(v.clone()) else { return false };
    r.version == 1
        && !r.tz.is_empty()
        && r.tz.len() <= 128
        && r.tz.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        })
        && !r.transitions.is_empty()
        && r.transitions.len() <= 4096
        && r.transitions.windows(2).all(|w| w[0].0 < w[1].0)
        && r.transitions.iter().all(|(_, o)| (-1440..=1440).contains(o))
        && r.transitions.last().is_some_and(|(t, _)| *t < r.covered_until)
}

/// Bind a renewal to the winning timezone (and its clock, when supplied), retaining
/// all offsets before `at`. Returns `None` for stale-zone or stale-clock writes.
pub fn merge_time_rules(
    previous: &TimeRules,
    incoming: &TimeRules,
    zone: &str,
    zone_clock: Option<Hlc>,
    at: i64,
) -> Option<TimeRules> {
    if incoming.tz != zone || incoming.tz_clock.is_some_and(|c| Some(c) != zone_clock) {
        return None;
    }
    if !valid_time_rules(&json!(incoming)) {
        return None;
    }
    if previous.transitions.is_empty() {
        return Some(incoming.clone());
    }
    let cutoff = at.min(previous.covered_until);
    let new_offset = offset(incoming, cutoff)?;
    let mut merged = incoming.clone();
    merged.transitions = previous.transitions.iter().copied().filter(|(t, _)| *t < cutoff).collect();
    merged.transitions.push((cutoff, new_offset));
    merged.transitions.extend(incoming.transitions.iter().copied().filter(|(t, _)| *t > cutoff));
    Some(merged)
}

/// Called by the one incremental projector, before ordinary LWW fields apply.
/// Replay is sorted by `(HLC, op id)` by the model, as for every other field.
pub(crate) fn project_time_rules(row: &mut Row, op: &Op) {
    let current_clock = row.clocks.get("timezone");
    let zone_wins = op.payload.get("timezone").is_some() && current_clock.is_none_or(|c| op.hlc > c);
    let zone =
        if zone_wins { op.payload["timezone"].as_str() } else { row.fields.get("timezone").and_then(Value::as_str) }
            .unwrap_or("Etc/UTC");
    let zone_clock = if zone_wins { Some(op.hlc) } else { current_clock };
    let mut previous: TimeRules =
        row.fields.get("time_rules").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let had_schedule = previous.version != 0;
    if zone_wins && previous.tz != zone {
        // A zone change ends future coverage and keeps only offsets strictly before the change.
        previous.covered_until = previous.covered_until.min(op.time());
        previous.transitions.retain(|(t, _)| *t < previous.covered_until);
    }
    if zone_wins && had_schedule {
        // Bind retained schedule metadata to the winning zone and its field clock (zone-only
        // change or same-zone newer clock). Offsets and coverage are untouched here.
        previous.tz = zone.to_string();
        previous.tz_clock = zone_clock;
    }
    let merged = op
        .payload
        .get("time_rules")
        .filter(|_| row.clocks.wins("time_rules", op.hlc))
        .and_then(|v| serde_json::from_value::<TimeRules>(v.clone()).ok())
        .and_then(|r| merge_time_rules(&previous, &r, zone, zone_clock, op.time()))
        .map(|mut r| {
            // The projected schedule always labels the winning zone; once a schedule existed,
            // its binding clock is the winning timezone field clock that renewals must match.
            r.tz = zone.to_string();
            if had_schedule {
                r.tz_clock = zone_clock;
            }
            r
        });
    if let Some(r) = merged {
        previous = r;
        row.clocks.0.insert("time_rules".into(), op.hlc);
    }
    if previous.version != 0 {
        row.fields.insert("time_rules".into(), json!(previous));
    }
}

/// Projection adapters all decode the same persisted value.
pub fn from_fields(fields: &Value) -> TimeRules {
    fields.get("time_rules").and_then(|r| serde_json::from_value(r.clone()).ok()).unwrap_or_default()
}
