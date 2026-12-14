//! IDENTITY §§3.1–3.2, 13.1. Device display never grants access.
use super::*;
use crate::op::{Op, OpError};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Acting {
    All,
    Display,
}

/// Account-owned template ids are permanent, including before a type row exists.
pub fn template(account: &str, id: &str) -> Option<&'static str> {
    if id == contains_type_id(account) {
        Some("contains")
    } else if id == stable_id(account, "reltype:dual") {
        Some("dual")
    } else {
        None
    }
}

/// What a device writes the first time it records a dual (§5.4.1): the template's stable id and its
/// `reltype.set` payloads, each field in the version that knows it. One builder, so web and Android
/// can't write two different templates.
pub fn dual_patches(account: &str) -> (String, [Value; 2]) {
    let ty = RelType::dual(account);
    let mut v2 = serde_json::to_value(&ty).unwrap_or_default();
    if let Some(fields) = v2.as_object_mut() {
        for key in ["id", "deleted", "is_symmetric"] {
            fields.remove(key);
        }
        if let Some(Value::Object(effects)) = fields.remove("effects") {
            fields.extend(effects);
        }
    }
    (ty.id, [serde_json::json!({"name": "Dual", "is_symmetric": true}), v2])
}

pub(super) fn is_contains(id: &str, account: &str) -> bool {
    id == CONTAINS_RELTYPE || id == contains_type_id(account)
}

/// Whether `relations` hold a row other than Contains (I3f r2 merge, Fox clash 2). A reader that
/// answers from D-098's listing alone (the server's no-remap fast paths) is right only while this is
/// false and the account has no remaps: any other row may reach stage 3, and step 2 lets its
/// `see`/`act` change who is kept. Contains is what the legacy `member_subsystem:` pref states too.
pub fn beyond_containment(relations: &[Relation], account: &str) -> bool {
    relations.iter().any(|r| !is_contains(&r.type_id, account))
}

pub fn acting(ty: &RelType, account: &str) -> Acting {
    if is_contains(&ty.id, account) { Acting::All } else { Acting::Display }
}

pub(crate) fn validate_patch(op: &Op) -> Result<(), OpError> {
    let p = &op.payload;
    let bad = || OpError::BadPayload("invalid v2 relation patch".into());
    let is_type = op.kind == "reltype.set";
    let has = |k: &str| p.get(k).is_some();
    if has("condition")
        || (!p["see_messages"].is_null() && p["see_messages"] != "off")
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
    let effects: Effects = serde_json::from_value(p.clone()).map_err(|_| bad())?;
    if let Some(PresentValue::ByPurpose(map)) = &effects.present
        && map.keys().any(|k| !matches!(k.as_str(), "authorship" | "mentions" | "reading" | "chat_alerts" | "access"))
    {
        return Err(bad());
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
            let ends: Vec<End> = serde_json::from_value(p["ends"].clone()).map_err(|_| bad())?;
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
    for (id, f) in rows("member") {
        cfg.members.insert(
            id.clone(),
            Member {
                id: id.clone(),
                archived: !f["archived_at"].is_null(),
                deleted: !f["deleted_at"].is_null(),
                is_self: f["is_self"] == true || f["is_self"] == 1,
                visibility: f["visibility"].clone(),
                notify_policy: serde_json::from_value(f["notify_policy"].clone()).unwrap_or_default(),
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
                    cfg.prefs.fronting_layers = serde_json::from_value(v.clone()).unwrap_or_default()
                }
                "chat.hide_private" => cfg.prefs.hide_private = v != false,
                _ => {
                    if let Some(m) = key.strip_prefix("member_subsystem:") {
                        cfg.prefs
                            .member_subsystem
                            .insert(m.into(), (v.as_str().map(str::to_owned), Hlc::default(), String::new()));
                    } else if let Some(c) = key.strip_prefix("chat_exclude:") {
                        cfg.prefs.chat_exclude.insert(c.into(), serde_json::from_value(v.clone()).unwrap_or_default());
                    }
                }
            }
        }
    }
    for table in ["relationship_type", "relationship"] {
        for (id, f) in rows(table) {
            let mut data = f.clone();
            data["id"] = Value::from(id.clone());
            data["deleted"] = Value::from(!f["deleted_at"].is_null());
            data["effects"] = f.clone();
            if table == "relationship_type" {
                let symmetric = f["is_symmetric"] == true || f["is_symmetric"] == 1;
                data["is_symmetric"] = Value::Bool(symmetric);
                if f["directional"].is_null() {
                    data["directional"] = Value::Bool(!symmetric);
                }
                if let Ok(ty) = serde_json::from_value(data) {
                    cfg.types.insert(id.clone(), ty);
                }
            } else if let Ok(mut row) = serde_json::from_value::<Relation>(data) {
                if row.ends.is_empty() {
                    let (Some(from), Some(to)) = (f["from_member_id"].as_str(), f["to_id"].as_str()) else { continue };
                    if f["to_kind"] != "member" || !cfg.members.contains_key(from) || !cfg.members.contains_key(to) {
                        continue;
                    }
                    let same = cfg.types.get(&row.type_id).is_some_and(|t| t.is_symmetric);
                    for (id, role) in [(from, EndRole::From), (to, EndRole::To)] {
                        row.ends.push(End {
                            id: id.into(),
                            kind: EndKind::Member,
                            role: if same { EndRole::Peer } else { role },
                        });
                    }
                }
                cfg.relations.push(row);
            }
        }
    }
    cfg
}

/// Own display at `at` (milliseconds). Pass only rows for member, member_group,
/// relationship_type, relationship, pref, remap, remap_entry and remap_member,
/// sets.group_membership, and front_systems[account].resolved (or legacy
/// fronts[account].current). No messages. Returns groups in priority order
/// (rows leading first, members current and ordered), hidden_lists of current
/// ids and hidden_fronts keyed by front, containing stored member ids.
pub fn identity_shown(projection: &Value, account: &str, at: i64) -> expand::Hidden {
    let cfg = device_config(projection, account);
    let resolved = &projection["front_systems"][account]["resolved"];
    let mut fronts = Vec::new();
    if let Some(named) = resolved.as_object() {
        for (id, front) in named {
            if front["deleted"] != true {
                let entries: Vec<crate::front_system::Presence> =
                    serde_json::from_value(front["effective"].clone()).unwrap_or_default();
                fronts.push((id.as_str(), entries));
            }
        }
    } else {
        let entries: Vec<crate::front::Entry> =
            serde_json::from_value(projection["fronts"][account]["current"].clone()).unwrap_or_default();
        fronts.push((account, entries.iter().map(crate::front_history::presence).collect()));
    }
    let active: Vec<_> = fronts.iter().map(|(id, e)| (*id, e.as_slice())).collect();
    expand::shown(&cfg, &active, at)
}
