//! Whose is what a write names (`docs/ACCESS.md` §2.1, G0 and G5): the speaker, the entity, the scope it lives in, the
//! ids in the payload, the file. An id the server does not know yet passes: made offline, it is still on its way.

use chorus_core::op::{self, Op};
use rusqlite::{Connection, OptionalExtension, params};

use super::denial::{StandingSite, WriteDenial};
use super::str_of;
use super::target::{channel_lacks_view, read_target_reachable};

#[cfg(test)]
mod tests;

/// Messages, reactions and posts speak as members (`authors`, each segment's `authors`, a
/// reaction's `member_id`, the envelope's `member_id`): those must be the author account's own.
/// An id the server doesn't know yet passes (a member created offline, still on its way); one
/// that belongs to another account is refused, or anyone in a shared space could post as someone
/// else's member.
pub(crate) fn foreign_speaker(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    let k = o.kind.as_str();
    // (D-132: `handover.ack` and `checklist.set` name the member taking or ticking it)
    if !(k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("post.")
        || k.starts_with("handover.")
        || k.starts_with("checklist."))
    {
        return Ok(None);
    }
    let p = &o.payload;
    let ids = |v: Option<&serde_json::Value>| -> Vec<String> {
        v.and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    let mut named: Vec<String> = ids(p.get("authors"));
    for seg in p.get("segments").and_then(serde_json::Value::as_array).into_iter().flatten() {
        named.extend(ids(seg.get("authors")));
    }
    named.extend(p.get("member_id").and_then(serde_json::Value::as_str).map(str::to_string));
    named.extend(o.member_id.clone());
    let mut st = conn.prepare_cached("SELECT account_id FROM member WHERE id = ?1")?;
    for id in named {
        let owner: Option<Option<String>> = st.query_row([&id], |r| r.get(0)).optional()?;
        if owner.flatten().is_some_and(|a| a != author) {
            return Ok(Some("that member belongs to another account".into()));
        }
    }
    Ok(None)
}

/// A message or attachment belongs to the account that created it: another account can't
/// change an attachment's fields (alt text, spoiler) or send a second create for an existing id,
/// which would overwrite its text or file. (Moderation of messages goes through the channel
/// rules in [`super::rules`]: delete, restore and pin.)
pub(crate) fn foreign_item(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    let Some(spec) = op::spec(&o.kind) else { return Ok(None) };
    let table = match (spec.table, spec.action) {
        ("relationship", op::Action::Set | op::Action::Delete) => "relationship",
        (
            "post",
            op::Action::Append | op::Action::Revise | op::Action::Set | op::Action::Delete | op::Action::Restore,
        ) => "post",
        ("message" | "attachment", op::Action::Append) | ("attachment", op::Action::Set) => spec.table,
        _ => return Ok(None),
    };
    let Some(id) = o.entity() else { return Ok(None) };
    let owner: Option<Option<String>> = conn
        .prepare_cached(&format!("SELECT account_id FROM {table} WHERE id = ?1"))?
        .query_row([id], |r| r.get(0))
        .optional()?;
    Ok(owner.flatten().filter(|a| a != author).map(|_| format!("that {table} belongs to another account")))
}

/// The catalogue kinds that write `table`'s rows (see [`op::home_table`]), as an SQL list.
fn kinds_writing(table: &str) -> &'static str {
    static LISTS: std::sync::OnceLock<std::collections::HashMap<&'static str, String>> = std::sync::OnceLock::new();
    let lists = LISTS.get_or_init(|| {
        let mut m: std::collections::HashMap<&'static str, Vec<String>> = Default::default();
        for s in op::CATALOGUE {
            if let Some(t) = op::home_table(s) {
                m.entry(t).or_default().push(format!("'{}'", s.kind));
            }
        }
        m.into_iter().map(|(t, ks)| (t, ks.join(", "))).collect()
    });
    lists.get(table).map(String::as_str).unwrap_or("''")
}

/// The ownership query [`foreign_scope`] runs for an entity of `table`: an earlier applied op in
/// another scope with a kind writing that table. For `member` (the only table with the partial
/// covering index `op_member_scope`, migration 0046) two ordered ranges answer the `scope <> ?2`
/// existence check from the index without scanning the entity's same-scope history.
fn foreign_scope_sql(table: &str) -> String {
    let kinds = kinds_writing(table);
    if table == "member" {
        return format!(
            "SELECT scope FROM (
                 SELECT scope FROM op WHERE entity_id = ?1 AND scope < ?2 AND status = 'applied'
                   AND kind IN ({kinds}) LIMIT 1
             )
             UNION ALL
             SELECT scope FROM (
                 SELECT scope FROM op WHERE entity_id = ?1 AND scope > ?2 AND status = 'applied'
                   AND kind IN ({kinds}) LIMIT 1
             ) LIMIT 1"
        );
    }
    format!(
        "SELECT scope FROM op WHERE entity_id = ?1 AND scope <> ?2 AND status = 'applied'
         AND kind IN ({kinds}) LIMIT 1"
    )
}

/// An entity lives in the scope it was made in (SYNC.md §3). Projection folds every op on an
/// entity id into its row, so an op on it from any other scope — one the author can write,
/// such as their own account — would change someone else's member, bucket, feed or follow.
/// An entity the server hasn't seen yet passes (made offline, still on its way).
///
/// The channel reach suppression and live `post.poll_close` deferral are **live-only**: a channel
/// in another space the author may not see answers as an id the log never saw through the later
/// `view` rule, and a live `post.poll_close` goes through readability/hold first (`polls.rs`) so
/// private/purged posts never leak existence (`ACCESS.md` §2.3). A restore replay asks the rule
/// raw, as the reference's `check_foreign_scope` does, so a replayed op cannot write into a hidden
/// foreign channel (review r9 high 1) or overwrite another account's `poll_close`.
pub(crate) fn foreign_scope(conn: &Connection, author: &str, o: &Op, replay: bool) -> anyhow::Result<Option<String>> {
    let Some(spec) = op::spec(&o.kind) else { return Ok(None) };
    // A follower's prefs live in the *follower's* scope (D-066), not the follow's first scope
    // (the target's account). Check that scope matches the follow's `follower_account_id` when
    // known, through the single `op::follow_prefs_scope_ok` choke point (D-443).
    if o.kind == "follow.set_prefs" {
        let Some(id) = o.entity() else { return Ok(None) };
        let follower: Option<String> = conn
            .prepare_cached("SELECT follower_account_id FROM follow WHERE id = ?1")?
            .query_row([id], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten()
            .filter(|f| !f.is_empty());
        let follower = match follower {
            Some(f) => Some(f),
            None => conn
                .prepare_cached(&format!(
                    "SELECT COALESCE(json_extract(op.payload, '$.follower_account_id'), op.account_id)
                     FROM op
                     WHERE op.entity_id = ?1 AND op.kind = 'follow.request' AND op.status = 'applied'
                       AND NOT {}
                     ORDER BY op.hlc LIMIT 1",
                    crate::data_locations::is_purged_sql("op")
                ))?
                .query_row([id], |r| r.get::<_, Option<String>>(0))
                .optional()?
                .flatten()
                .filter(|f| !f.is_empty()),
        };
        return Ok(follower
            .filter(|f| !op::follow_prefs_scope_ok(&o.scope, f))
            .map(|_| "that follow belongs to another account".to_string()));
    }
    let Some(table) = op::home_table(spec) else { return Ok(None) };
    // an account's and a system's row is keyed by the account id itself
    if matches!(o.kind.as_str(), "account.set" | "system.set") {
        return Ok((o.scope.strip_prefix("account:") != o.entity())
            .then(|| format!("that {table} belongs to another account")));
    }
    if !replay && o.kind == "post.poll_close" {
        return Ok(None);
    }
    let Some(id) = o.entity() else { return Ok(None) };
    let other: Option<String> =
        conn.prepare_cached(&foreign_scope_sql(table))?.query_row(params![id, o.scope], |r| r.get(0)).optional()?;
    let whose = if o.scope.starts_with("space:") { "is in another space" } else { "belongs to another account" };
    if table == "channel" && other.is_some() {
        // Reach before the scope mismatch, as [`foreign_space`] does for `read.*` and
        // `channel.*` (round 7): a channel in another space the author may not see answers as an id
        // the log never saw, through the later `view` rule. Only a channel it can see is named as
        // being elsewhere; otherwise "in another space" tells it that channel exists
        // (`ACCESS.md` §2.3). A restore replay asks it raw (review r9 high 1).
        let Some(home) = crate::access::chain::channel_space(conn, id)? else { return Ok(None) };
        if home != o.scope.strip_prefix("space:").unwrap_or("")
            && !replay
            && channel_lacks_view(conn, author, &home, id)?
        {
            return Ok(None);
        }
    }
    Ok(other.map(|_| format!("that {table} {whose}")))
}

/// Owner account of a row, if the server has it.
fn owner_of(conn: &Connection, table: &str, id: &str) -> anyhow::Result<Option<String>> {
    Ok(conn
        .prepare_cached(&format!("SELECT account_id FROM {table} WHERE id = ?1"))?
        .query_row([id], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

/// Payload ids that must be the author's own: the member and field of a field value, the
/// profile a highlight goes on, a member put into a group, and the attachments a message or post
/// carries (else anyone could show another account's private file under their own public post).
/// Ids the server doesn't know yet pass, as in [`foreign_speaker`].
pub(crate) fn foreign_reference(
    conn: &Connection,
    author: &str,
    o: &Op,
    preserved: bool,
) -> anyhow::Result<Option<String>> {
    let p = |k: &str| o.payload.get(k).and_then(serde_json::Value::as_str);
    let mut named: Vec<(&str, &str)> = Vec::new();
    match o.kind.as_str() {
        "field.set_value" => {
            named.extend(p("member_id").map(|m| ("member", m)));
            named.extend(p("field_id").map(|f| ("field_def", f)));
        }
        "relationship.set" => {
            if !preserved && let Some(id) = o.entity() {
                // A group row cannot switch to v1 (or vice versa) by a later sparse edit.
                let marked = p("form") == Some("v2");
                if (marked || o.v == 1)
                    && conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM op WHERE kind='relationship.set' AND entity_id=?1 AND scope=?2 AND
 ((?3 AND v=1) OR (NOT ?3 AND v>=2 AND json_extract(payload,'$.form')='v2')))",
                        params![id, o.scope, marked],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    return Ok(Some("relationship form conflict".into()));
                }
                if o.v >= 2 {
                    let stored = conn
                        .query_row(
                            "SELECT type_id,ends,since_at,until_at FROM relationship WHERE id=?1 AND account_id=?2",
                            params![id, author],
                            |r| {
                                Ok((
                                    r.get::<_, Option<String>>(0)?,
                                    r.get::<_, Option<String>>(1)?,
                                    r.get::<_, Option<i64>>(2)?,
                                    r.get::<_, Option<i64>>(3)?,
                                ))
                            },
                        )
                        .optional()?
                        .unwrap_or_default();
                    let time = |k: &str, old| o.payload.get(k).map_or(old, serde_json::Value::as_i64);
                    if matches!((time("since_at",stored.2),time("until_at",stored.3)),(Some(a),Some(b)) if a>=b) {
                        return Ok(Some("invalid relation interval".into()));
                    }
                    let old = stored.1.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
                    let ty = o.payload.get("type_id").map_or(stored.0.as_deref(), serde_json::Value::as_str);
                    let ends = o.payload.get("ends").or(old.as_ref()).and_then(serde_json::Value::as_array);
                    if (o.payload.get("ends").is_some() || o.payload.get("type_id").is_some())
                        && let (Some(ty), Some(ends)) = (ty, ends)
                    {
                        let shape = conn
                            .query_row(
                                "SELECT is_directional,is_symmetric,arity,ends FROM relationship_type
 WHERE id=?1 AND account_id=?2",
                                params![ty, author],
                                |r| {
                                    Ok((
                                        r.get::<_, Option<bool>>(0)?,
                                        r.get::<_, bool>(1)?,
                                        r.get::<_, Option<String>>(2)?,
                                        r.get::<_, Option<String>>(3)?,
                                    ))
                                },
                            )
                            .optional()?;
                        // core's one shape rule, which the resolver also asks of every live row, so a
                        // row admitted before its type still gives nothing the type refuses (R2a2)
                        if let Some((directional, symmetric, arity, kinds)) = shape {
                            let ty = chorus_core::identity::RelType {
                                arity,
                                ends: kinds
                                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                                    .unwrap_or_default(),
                                is_symmetric: symmetric,
                                directional: chorus_core::identity::directional_or_default(directional, symmetric),
                                ..Default::default()
                            };
                            let fits = serde_json::from_value::<Vec<chorus_core::identity::End>>(
                                serde_json::Value::Array(ends.clone()),
                            )
                            .is_ok_and(|ends| chorus_core::identity::ends_fit_type(&ty, &ends));
                            if !fits {
                                return Ok(Some("relation ends disagree with type".into()));
                            }
                        }
                    }
                }
            }
            for end in o.payload["ends"].as_array().into_iter().flatten() {
                if let Some(id) = end["id"].as_str() {
                    named.push((if end["kind"] == "group" { "member_group" } else { "member" }, id));
                }
            }
            named.extend(p("from_member_id").map(|m| ("member", m)));
            named.extend(p("type_id").map(|t| ("relationship_type", t)));
            for (table, id) in chorus_core::identity::condition::references(o) {
                if table == "named_front" || table == "front_layer" {
                    // Front/layer ids are account-scoped; Body's id is its account.
                    if table == "named_front" && id == author {
                        continue;
                    }
                    // The author's own row wins over another account's Body id (a client-chosen
                    // front UUID may collide with any account id; reference `owns(author)` does
                    // the same). Only when the author owns nothing with this id does another
                    // account's account id mean another account's Body.
                    let owner: Option<String> = conn
                        .query_row(
                            &format!("SELECT account_id FROM {table} WHERE id=?1 ORDER BY account_id=?2 DESC LIMIT 1"),
                            params![id, author],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if owner.as_deref().is_some_and(|a| a != author) {
                        return Ok(Some(format!("that {table} belongs to another account")));
                    }
                    if owner.is_none()
                        && table == "named_front"
                        && conn.query_row("SELECT EXISTS(SELECT 1 FROM account WHERE id=?1)", [id], |r| {
                            r.get::<_, bool>(0)
                        })?
                    {
                        return Ok(Some("that named_front belongs to another account".into()));
                    }
                } else {
                    named.push((table, id));
                }
            }
        }
        // IDENTITY §3.2 (I3a): own members and companions, a full scope naming every live member,
        // one create per id (`remap::refusal`)
        "remap.create" => return crate::remap::refusal(conn, author, o),
        "highlight.add" | "highlight.remove" | "highlight.reorder" => {
            named.extend(p("profile_member_id").map(|m| ("member", m)));
        }
        // taking another account's member out of one's own group stays possible
        "group.add_member" => named.extend(p("member_id").map(|m| ("member", m))),
        // a member's state (D-138) and chat exclusions (D-189, D-264) name the account's own members
        "pref.set" => {
            let key = p("key");
            named.extend(key.and_then(chorus_core::member_state::member_of).map(|m| ("member", m)));
            if let Some(key) = key
                && chorus_core::identity::access::chat_exclude_channel(key).is_some()
                && let Some(ids) = o.payload.get("value").and_then(serde_json::Value::as_array)
            {
                for id in ids.iter().filter_map(serde_json::Value::as_str).filter(|id| !id.is_empty()) {
                    named.push(("member", id));
                }
            }
        }
        "message.send" | "message.edit" | "message.forward" | "post.create" | "post.edit" => {
            for a in o.payload.get("attachments").and_then(serde_json::Value::as_array).into_iter().flatten() {
                named.extend(a.as_str().map(|a| ("attachment", a)));
            }
        }
        _ => {}
    }
    for (table, id) in named {
        if owner_of(conn, table, id)?.is_some_and(|a| a != author) {
            let what = match table {
                "field_def" => "field",
                "relationship_type" => "relationship type",
                _ => table,
            };
            return Ok(Some(format!("that {what} belongs to another account")));
        }
    }
    Ok(None)
}

/// A file is named by its hash, and naming one is what lets an account read it back
/// (`blobs::can_read`: one's own attachments, avatars and banners). So an op may name a stored file
/// only if its author uploaded it, sent its bytes since (`blob_holder`), or can read it now (a
/// forward copies a readable file). A file the server doesn't have yet passes: its bytes are
/// still coming, and whoever sends them is its uploader.
pub(crate) fn unproven_blob(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    for key in crate::ingest::BLOB_KEYS {
        let Some(hash) = o.payload.get(*key).and_then(serde_json::Value::as_str) else { continue };
        if !crate::blobs::may_name(conn, author, hash)? {
            return Ok(Some(format!("{key} names a file this account hasn't uploaded")));
        }
    }
    Ok(None)
}

/// Stored v1 target for sparse writes.
pub(crate) fn stored_target(
    conn: &Connection,
    id: &str,
    author: &str,
) -> anyhow::Result<Option<(Option<String>, Option<String>)>> {
    Ok(conn
        .query_row(
            "SELECT to_kind,to_id FROM relationship WHERE id=?1 AND account_id=?2",
            params![id, author],
            // a set without `to_kind` upserts the row with it empty
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()?)
}

/// What `o` refers to in a space other than `space` ("channel" or "message"), if anything, that
/// `author` may reach: a `read.*` target it may not see is not named, so it answers as unknown.
/// Things not projected yet are left alone (their op waits in the log like any early op).
///
/// The reach suppressions (`channel_lacks_view`, `read_target_reachable`) are **live-only**: they
/// hide that a target the author cannot see exists (§2.3), and a live refusal would otherwise name
/// it. A restore replay asked the same-space rule raw — the reference's `check_foreign_space` has
/// no suppression — so a replayed op whose target lives in a space the author may not see is
/// refused "in another space" instead of being accepted (review r9 high 1).
pub(super) fn foreign_space(
    conn: &Connection,
    author: &str,
    o: &Op,
    space: &str,
    replay: bool,
) -> anyhow::Result<Option<&'static str>> {
    let p = &o.payload;
    let k = o.kind.as_str();
    let channel_space =
        |id: &str| -> rusqlite::Result<Option<String>> { crate::access::chain::channel_space(conn, id) };
    let message_space =
        |id: &str| -> rusqlite::Result<Option<String>> { crate::access::chain::message_space(conn, id) };
    let (what, home) = if k == "channel.create" {
        // a channel is created in the op's space: `space_id` may only repeat it
        if str_of(p, "space_id").is_some_and(|s| s != space) {
            return Ok(Some("channel"));
        }
        if let Some(id) = o.entity() {
            let existing = crate::access::chain::channel_structure(conn, id)?;
            if let Some((home, kind, parent, special)) = existing {
                if home.as_deref().is_some_and(|home| home != space) {
                    return Ok(Some("channel"));
                }
                // These are create-only fields on channel.set. Recreating the same id must
                // not move a channel across scopes or redirect a private thread to an open
                // parent (or turn a private channel into such a thread). Missing fields are
                // untouched by the core's LWW fold; matching repeated creates remain valid.
                // (D-132: nor give an existing channel a role, or take its role away)
                for (key, before) in
                    [("space_id", home), ("kind", kind), ("parent_message_id", parent), ("special", special)]
                {
                    if let Some(after) = p.get(key)
                        && after.as_str() != before.as_deref()
                    {
                        return Ok(Some("channel (its structural fields are create-only)"));
                    }
                }
            }
        }
        match str_of(p, "parent_message_id") {
            Some(parent) => ("message", message_space(parent)?),
            None => return Ok(None),
        }
    } else if k.starts_with("channel.") {
        let home = o.entity().map(channel_space).transpose()?.flatten();
        // Reach before the space mismatch, as for `read.*` (review r4 high 1, round 7): a channel
        // in another space the author may not see answers as an id the log never saw, through the
        // later `view` rule. Only a channel it can see is named as being elsewhere; otherwise
        // "in another space" tells it that channel exists (`ACCESS.md` §2.3).
        if let (Some(h), Some(cid)) = (home.as_deref(), o.entity())
            && h != space
            && !replay
            && channel_lacks_view(conn, author, h, cid)?
        {
            return Ok(None);
        }
        ("channel", home)
    } else if k.starts_with("read.") {
        // Reach before the space mismatch (review r4 high 1): a `read.*` target in another space
        // the author may not see answers exactly as an id the log never saw (`ACCESS.md` 2.3's
        // view-first text through the read-side rule). Only a target it can see is named as
        // being elsewhere; otherwise "in another space" tells it that message or channel exists.
        if let Some(cid) = str_of(p, "channel_id")
            && let Some(home) = channel_space(cid)?
            && home != space
        {
            return Ok(if !replay && channel_lacks_view(conn, author, &home, cid)? { None } else { Some("channel") });
        }
        match crate::access::subject::of(o).map(message_space).transpose()?.flatten() {
            Some(home) if home != space => {
                return Ok(
                    if replay || read_target_reachable(conn, author, crate::access::subject::of(o).unwrap_or_default())?
                    {
                        Some("channel")
                    } else {
                        None
                    },
                );
            }
            _ => return Ok(None),
        }
    } else if matches!(k, "message.send" | "message.forward") {
        ("channel", str_of(p, "channel_id").map(channel_space).transpose()?.flatten())
    } else if k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("read.")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        if k.starts_with("reaction.") && str_of(p, "target_type") == Some("post") {
            return Ok(None);
        }
        ("message", crate::access::subject::of(o).map(message_space).transpose()?.flatten())
    } else {
        return Ok(None);
    };
    Ok(home.is_some_and(|h| h != space).then_some(what))
}

/// `ACCESS.md` §2.2's one construction of the same-space refusal (G5): both `write_decision` and
/// `replay_refusal` answer through it, so the class is declared once.
pub(super) fn foreign_space_denial(elsewhere: &str) -> WriteDenial {
    WriteDenial::standing(StandingSite::ForeignSpace, format!("that {elsewhere} is in another space"))
}

/// `ACCESS.md` §2.2's restore replay: the **G5 checks a replay still asks**, and nothing else —
/// exactly the reference's `eval_write_replay` (`g5_replay_checks`). The same-space rule
/// (`foreign_space`: "that channel/message is in another space") and, for a send/forward, a
/// `reply_to`/`forward_of_id` naming another account's message that is not public. Every reach
/// check (G2–G4), a hold, authorship and G6–G8 are skipped: the op was judged when first written,
/// and re-deciding them now would refuse an op the restore must keep (review r8 high 1). `None`
/// live: the live path asks [`write_decision`], which contains this rule and everything else.
pub(crate) fn replay_refusal(
    conn: &Connection,
    author: &str,
    o: &Op,
    preserved: bool,
) -> anyhow::Result<Option<WriteDenial>> {
    if !preserved {
        return Ok(None);
    }
    if let Some(space) = o.scope.strip_prefix("space:")
        && let Some(elsewhere) = foreign_space(conn, author, o, space, true)?
    {
        return Ok(Some(foreign_space_denial(elsewhere)));
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        // `g5_replay_checks`'s `refer_private`: the message exists now (a purged one keeps only its
        // tombstone, and the reference's world drops it, so a tombstone is not this rule), belongs
        // to another account and is not public. The text is §2.3's never-seen one, as in live mode
        // (the reference words it "message is private to another account").
        for key in chorus_core::op::REFERENCE_KEYS {
            let Some(id) = str_of(&o.payload, key) else { continue };
            let sql = format!(
                "SELECT coalesce((EXISTS (SELECT 1 FROM message vm_r WHERE vm_r.id = ?1)
                   AND {} <> ?2 AND NOT {}), 0)",
                crate::access::chain::message_account_sql("?1"),
                crate::access::item::message_public_sql("?1")
            );
            if conn.prepare_cached(&sql)?.query_row(params![id, author], |r| r.get::<_, bool>(0))? {
                return Ok(Some(WriteDenial::standing(StandingSite::ReferPrivate, "no such message")));
            }
        }
    }
    Ok(None)
}

/// A front change is its own account's, and so are the members, groups and states it puts in front.
pub(crate) fn foreign_front(conn: &Connection, author: &str, op: &Op) -> anyhow::Result<Option<String>> {
    if !op.kind.starts_with("front.") {
        return Ok(None);
    }
    if op.scope != format!("account:{author}") {
        return Ok(Some("front changes belong to the owning account".into()));
    }
    let Ok(Some(event)) = chorus_core::front_history::Event::from_op(author, op) else { return Ok(None) };
    use chorus_core::front_history::{Action, Change};
    let subjects: Vec<(chorus_core::front::SubjectType, &str)> = match &event.action {
        Action::Change(Change::Switch { entries, .. } | Change::Amend { entries: Some(entries), .. }) => {
            entries.iter().map(|e| (e.subject_type, e.subject_id.as_str())).collect()
        }
        Action::Change(Change::Add { entry, .. }) => vec![(entry.subject_type, &entry.subject_id)],
        Action::Change(Change::Update { subject_type, subject_id, .. }) => {
            vec![(*subject_type, subject_id)]
        }
        // Removing this account's saved reference never grants access to its subject, and
        // must remain possible when an offline reference later resolves to a foreign owner.
        Action::Change(Change::Remove { .. }) => vec![],
        _ => vec![],
    };
    for (kind, id) in subjects {
        if crate::fronts::subject_owner(conn, kind, id)?.is_some_and(|owner| owner != author) {
            return Ok(Some("front subjects belong to the owning account".into()));
        }
    }
    Ok(None)
}
