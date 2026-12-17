//! Channel and message reads, and message writes, over the API (API.md §3–§4, M2.7).
//!
//! Reads use the same rule as search (`search.rs`): the channel's space must be one the account
//! is in (`scope_access`), the channel one it may view (`perms.rs`), and a message must be the
//! account's own or visible (`crate::access::read::shared_message_sql`: public, in a channel the account
//! may view; it also hides threads under private asides). An API
//! token only ever reaches its own account's messages (API.md §2.3); device sessions see
//! everything their account can read. Writes become ordinary `message.send` ops made on the
//! server for the account, attributed to the token's pseudo-device (like `POST /front/switch`).

use chorus_core::front::SubjectType;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::access::read::{
    message_in_verified_channel_sql, message_sql, readable_channel_space, visible_channel_expr_sql,
};
use crate::api_data::{DataError, Principal};
use crate::ingest;

/// `authors` keeps their order (D-007, D-082: the first is the primary speaker): the message's
/// authors by `position`, then authors found only in segments, in segment then position order;
/// each member once, at their first place.
const COLS: &str = "m.id, m.channel_id, c.space_id, m.account_id, m.occurred_at, m.text, m.cw, m.visibility,
    COALESCE((SELECT json_group_array(member_id) FROM (
        SELECT member_id FROM (
            SELECT member_id, src, k1, k2, row_number() OVER (PARTITION BY member_id ORDER BY src, k1, k2) AS nth
            FROM (SELECT member_id, 0 AS src, position AS k1, 0 AS k2 FROM message_author WHERE message_id=m.id
                  UNION ALL
                  SELECT member_id, 1, idx, position FROM message_segment_author WHERE message_id=m.id))
        WHERE nth = 1 ORDER BY src, k1, k2)), '[]'),
    m.entities, m.reply_to_id, m.thread_channel_id, m.edited_at, m.pinned_at";

/// The D-098 kept-chat rule as `CurrentView` applies it: a chat kept to some of the reader's
/// members is readable only while one of them fronts. REST reads of messages call this so they
/// cannot serve a chat the view hides; the channel's own permissions stay the `message_sql()` and
/// `channel_space` checks they always were.
fn kept_chat_visible(conn: &Connection, p: &Principal, channel: &str) -> Result<bool, DataError> {
    crate::access::read::CurrentView::new(conn, p)?.kept_chat_visible(channel)
}

fn row(r: &Row<'_>) -> rusqlite::Result<Value> {
    let json_of = |s: Option<String>| s.and_then(|v| serde_json::from_str::<Value>(&v).ok());
    Ok(json!({
        "id": r.get::<_, String>(0)?, "channel_id": r.get::<_, String>(1)?,
        "space_id": r.get::<_, String>(2)?, "account_id": r.get::<_, String>(3)?,
        "occurred_at": r.get::<_, i64>(4)?, "text": r.get::<_, String>(5)?,
        "cw": r.get::<_, Option<String>>(6)?,
        "visibility": json_of(r.get(7)?),
        "authors": json_of(r.get(8)?).unwrap_or(json!([])),
        "entities": json_of(r.get(9)?).unwrap_or(json!([])),
        "reply_to": r.get::<_, Option<String>>(10)?,
        "thread_channel_id": r.get::<_, Option<String>>(11)?,
        "edited_at": r.get::<_, Option<i64>>(12)?,
        "pinned_at": r.get::<_, Option<i64>>(13)?,
    }))
}

fn need_read(p: &Principal) -> Result<(), DataError> {
    if p.allows("read:messages") { Ok(()) } else { Err(DataError::Scope("read:messages")) }
}

fn in_space(conn: &Connection, p: &Principal, space: &str) -> Result<bool, DataError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM scope_access WHERE account_id=?1 AND scope='space:'||?2)",
        params![p.account_id, space],
        |r| r.get(0),
    )?)
}

/// `GET /spaces/{id}/channels`: the space's channels, threads the caller can see included.
pub fn channels(conn: &Connection, p: &Principal, space: &str) -> Result<Option<Value>, DataError> {
    need_read(p)?;
    if !in_space(conn, p, space)? {
        return Ok(None);
    }
    let sql = format!(
        "SELECT c.id, c.kind, c.category, c.name, c.topic, c.parent_message_id, c.archived_at, c.avatar_blob FROM channel c
         WHERE c.space_id=?1 AND c.deleted_at IS NULL AND {visible}
         ORDER BY c.kind = 'thread', c.sort_key, c.name, c.id",
        visible = visible_channel_expr_sql("?2", "c.id", Some("?3")),
    );
    let mut st = conn.prepare(&sql)?;
    let rows: Vec<(String, Value)> = st
        .query_map(params![space, p.account_id, !p.is_device()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                json!({
                    "id": r.get::<_, String>(0)?, "kind": r.get::<_, Option<String>>(1)?,
                    "category": r.get::<_, Option<String>>(2)?, "name": r.get::<_, Option<String>>(3)?,
                    "avatar_blob": r.get::<_, Option<String>>(7)?, "topic": r.get::<_, Option<String>>(4)?, "parent_message_id": r.get::<_, Option<String>>(5)?,
                    "archived": r.get::<_, Option<i64>>(6)?.is_some(),
                }),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    // a kept chat is not listed to a reader whose current front cannot read it (D-098)
    let mut view = crate::access::read::CurrentView::new(conn, p)?;
    let mut items = Vec::with_capacity(rows.len());
    for (id, item) in rows {
        if view.kept_chat_visible(&id).unwrap_or(false) {
            items.push(item);
        }
    }
    Ok(Some(json!({"items": items})))
}

#[derive(Deserialize, Default)]
pub struct Page {
    /// Messages strictly before this time (epoch ms): the newest page by default.
    pub before: Option<i64>,
    /// Messages strictly after this time, oldest first.
    pub after: Option<i64>,
    /// A message id: that message with up to `limit / 2` on each side.
    pub around: Option<String>,
    pub limit: Option<usize>,
}

fn page(
    conn: &Connection,
    p: &Principal,
    channel: &str,
    older_than: Option<(i64, &str)>,
    newer_than: Option<(i64, &str)>,
    limit: i64,
) -> Result<Vec<Value>, DataError> {
    let readable = message_in_verified_channel_sql();
    let (cmp, order) = if newer_than.is_some() {
        ("(m.occurred_at, m.id) > (?4, ?5)", "ASC")
    } else {
        ("(m.occurred_at, m.id) < (?4, ?5)", "DESC")
    };
    let (t, id) = newer_than.or(older_than).unwrap_or((i64::MAX, ""));
    let sql = format!(
        "SELECT {COLS} FROM message m JOIN channel c ON c.id=m.channel_id
         WHERE m.channel_id=?1 AND {readable} AND {cmp}
         ORDER BY m.occurred_at {order}, m.id {order} LIMIT ?6"
    );
    let mut st = conn.prepare(&sql)?;
    let mut items = st
        .query_map(params![channel, p.account_id, !p.is_device(), t, id, limit], row)?
        .collect::<Result<Vec<_>, _>>()?;
    if order == "DESC" {
        items.reverse();
    }
    Ok(items)
}

/// `GET /channels/{id}/messages`: oldest first, 1–100 per page (default 50). `None` = 404.
pub fn list(conn: &Connection, p: &Principal, channel: &str, q: &Page) -> Result<Option<Value>, DataError> {
    need_read(p)?;
    if readable_channel_space(conn, p, channel)?.is_none() || !kept_chat_visible(conn, p, channel)? {
        return Ok(None);
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 100) as i64;
    let items = if let Some(around) = &q.around {
        let Some(m) = one(conn, p, around)?.filter(|m| m["channel_id"] == channel) else { return Ok(None) };
        let at = m["occurred_at"].as_i64().unwrap_or(0);
        let mut v = page(conn, p, channel, Some((at, around)), None, limit / 2)?;
        v.push(m);
        v.extend(page(conn, p, channel, None, Some((at, around)), limit / 2)?);
        v
    } else if let Some(after) = q.after {
        page(conn, p, channel, None, Some((after, "\u{10FFFF}")), limit)?
    } else {
        page(conn, p, channel, q.before.map(|b| (b, "")), None, limit)?
    };
    let mut items = items;
    crate::access::redact::link_replies(conn, p, &mut items)?;
    Ok(Some(json!({"items": items})))
}

/// One message the caller can read.
pub fn one(conn: &Connection, p: &Principal, id: &str) -> Result<Option<Value>, DataError> {
    one_impl(conn, p, id, true)
}

/// [`one`] for a caller that has already applied the channel rule (the message card runs
/// `CurrentView::message`, which includes it): skips the second view so a search page of cards does
/// not build one per message.
pub(crate) fn one_in_view(conn: &Connection, p: &Principal, id: &str) -> Result<Option<Value>, DataError> {
    one_impl(conn, p, id, false)
}

fn one_impl(conn: &Connection, p: &Principal, id: &str, check_channel: bool) -> Result<Option<Value>, DataError> {
    need_read(p)?;
    let sql =
        format!("SELECT {COLS} FROM message m JOIN channel c ON c.id=m.channel_id WHERE m.id=?1 AND {}", message_sql());
    let Some(item) = conn.query_row(&sql, params![id, p.account_id, !p.is_device()], row).optional()? else {
        return Ok(None);
    };
    // D-098: a message in a kept chat is readable only while one of the chat's members fronts
    if check_channel {
        let channel = item["channel_id"].as_str().unwrap_or_default().to_string();
        if !kept_chat_visible(conn, p, &channel)? {
            return Ok(None);
        }
    }
    let mut items = [item];
    crate::access::redact::link_replies(conn, p, &mut items)?;
    let [item] = items;
    Ok(Some(item))
}

/// Versions of an item, oldest first, from its `<table>_revision` rows; an unedited item's only
/// version is its row (`current`).
fn versions(conn: &Connection, table: &str, id: &str, current: Value) -> Result<Value, DataError> {
    let title = if table == "post" { "title" } else { "NULL" };
    let cw = if table == "message" { "cw" } else { "NULL" };
    let sql = format!(
        "SELECT rev, {title}, text, entities, {cw}, edited_at FROM {table}_revision WHERE {table}_id = ?1 ORDER BY rev"
    );
    let mut st = conn.prepare(&sql)?;
    let mut items = st
        .query_map([id], |r| {
            let entities: String = r.get(3)?;
            Ok(json!({
                "rev": r.get::<_, i64>(0)?, "title": r.get::<_, Option<String>>(1)?, "text": r.get::<_, String>(2)?,
                "entities": serde_json::from_str::<Value>(&entities).unwrap_or(json!([])),
                "cw": r.get::<_, Option<String>>(4)?, "at": r.get::<_, i64>(5)?,
            }))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if items.is_empty() {
        items.push(current);
    }
    if table == "message" {
        items.iter_mut().filter_map(Value::as_object_mut).for_each(|m| {
            m.remove("title");
        });
    }
    Ok(json!({"items": items}))
}

/// `GET /messages/{id}/revisions`: what a readable message said before each edit (SPEC §5.3),
/// oldest first; the last is what it says now. Same read rule as the message.
pub fn revisions(conn: &Connection, p: &Principal, id: &str) -> Result<Option<Value>, DataError> {
    let Some(m) = one(conn, p, id)? else { return Ok(None) };
    let current =
        json!({"rev": 0, "text": m["text"], "entities": m["entities"], "cw": m["cw"], "at": m["occurred_at"]});
    Ok(Some(versions(conn, "message", id, current)?))
}

/// `GET /posts/{id}/revisions` (the caller checked the post is readable): its versions.
pub fn post_revisions(conn: &Connection, post: &Value) -> Result<Value, DataError> {
    let id = post["id"].as_str().unwrap_or_default();
    let compact = crate::post_history::read(conn, id)?;
    if !compact.is_empty() {
        return Ok(json!({"items": compact}));
    }
    let current = json!({"rev": 0, "title": post["title"], "text": post["text"], "entities": post["entities"], "cw": post["cw"], "at": post["occurred_at"]});
    versions(conn, "post", id, current)
}

/// `GET /messages/{id}/thread`: the thread started under a readable message.
pub fn thread(conn: &Connection, p: &Principal, id: &str, q: &Page) -> Result<Option<Value>, DataError> {
    let Some(m) = one(conn, p, id)? else { return Ok(None) };
    let Some(thread) = m["thread_channel_id"].as_str() else { return Ok(Some(json!({"items": []}))) };
    list(conn, p, thread, q)
}

#[derive(Deserialize, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct MessageIn {
    /// Member ids or names of the account's own members; default: who is fronting (primary
    /// first), or a person account's own member.
    pub authors: Option<Vec<String>>,
    pub text: String,
    /// `markup` (default: Chorus markup, parsed like the apps do), `plain`, or `entities`.
    pub format: Option<String>,
    pub entities: Option<Value>,
    pub reply_to: Option<String>,
}

fn member_id(conn: &Connection, account: &str, who: &str) -> Result<String, DataError> {
    let mut st = conn.prepare_cached(
        "SELECT id FROM member WHERE account_id=?1 AND deleted_at IS NULL
           AND (id=?2 OR lower(name)=lower(?2) OR lower(display_name)=lower(?2)) ORDER BY id = ?2 DESC, id",
    )?;
    let ids: Vec<String> = st.query_map(params![account, who.trim()], |r| r.get(0))?.collect::<Result<_, _>>()?;
    match ids.as_slice() {
        [one] => Ok(one.clone()),
        [first, ..] if first == who.trim() => Ok(first.clone()),
        [] => Err(DataError::Bad(format!("no member called {who:?}"))),
        _ => Err(DataError::Bad(format!("more than one member is called {who:?}; use its id"))),
    }
}

/// Stage 3's authorship pool (off the legacy fast path, R2a2) as default-speaker fronters: a
/// configured front orders by its own pool, an unconfigured account speaks from its `front` level
/// only, as its legacy table read does. Public only so the fast-path equivalence test can compare
/// it with the legacy pool; production uses it through [`default_authors`].
#[doc(hidden)]
pub fn authorship_fronters(
    pool: &[chorus_core::identity::expand::Entry],
    configured: bool,
) -> Vec<chorus_core::speaker::Fronter> {
    use chorus_core::speaker::Fronter;
    pool.iter()
        .filter(|e| configured || e.layers.iter().any(|l| l == "front"))
        .map(|e| Fronter {
            member_id: e.member.clone(),
            is_primary: e.primary,
            level: if e.layers.iter().any(|l| l == "front") {
                "front".into()
            } else {
                e.layers.first().cloned().unwrap_or_default()
            },
        })
        .collect()
}

/// The legacy fast path's authorship pool (before lineage) and whether the account is configured:
/// a configured account's channel front's owned `authorship` entries, else the open
/// `front_interval` rows at `front`. Public only so the fast-path equivalence test can compare it
/// with stage 3's pool; production uses it through [`default_authors`].
#[doc(hidden)]
pub fn legacy_authorship_fronters(
    conn: &Connection,
    account: &str,
    channel: &str,
) -> Result<(Vec<chorus_core::speaker::Fronter>, bool), DataError> {
    let current = crate::fronts::current(conn, account)?;
    let configured = current.is_some();
    Ok((legacy_authorship_fronters_with(conn, account, channel, current.as_ref())?, configured))
}

fn legacy_authorship_fronters_with(
    conn: &Connection,
    account: &str,
    channel: &str,
    current: Option<&chorus_core::front_projection::Current>,
) -> Result<Vec<chorus_core::speaker::Fronter>, DataError> {
    use chorus_core::speaker::Fronter;
    if let Some(current) = current {
        let front = crate::fronts::channel_front(conn, account, channel)?;
        let pool = match current.resolved.get(&front).filter(|f| !f.deleted) {
            Some(f) => crate::fronts::owned_presence(conn, account, &f.authorship)?,
            None => Vec::new(),
        };
        Ok(pool
            .iter()
            .filter(|p| p.subject_type == SubjectType::Member)
            .map(|p| Fronter { member_id: p.subject_id.clone(), is_primary: p.is_primary, level: p.layer_id.clone() })
            .collect())
    } else {
        Ok(conn
            .prepare_cached(
                "SELECT subject_id, is_primary FROM front_interval WHERE account_id=?1 AND subject_type='member'
                   AND end_at IS NULL AND level='front' ORDER BY is_primary DESC, position",
            )?
            .query_map([account], |r| {
                Ok(Fronter { member_id: r.get(0)?, is_primary: r.get(1)?, level: "front".into() })
            })?
            .collect::<Result<_, _>>()?)
    }
}

/// Who speaks by default (D-074, D-103, API.md): the channel's speaker setting through core's one
/// rule (`access::identity::default_speaker`, lineage read at `now`): a person account's own
/// member; else the sticky member (the first chosen one in `members` mode), `latch`'s latest
/// authors here, or nobody for `off`; else the primary fronter, else the first member fronting.
/// A configured account (D-080) offers the authorship pool of the channel's selected front instead
/// of the legacy Body tables. An unconfigured account nobody fronts for, with one live member,
/// speaks as that member.
fn default_authors(conn: &Connection, account: &str, channel: &str, now: i64) -> Result<Vec<String>, DataError> {
    use crate::access::identity::PurposePool;
    use chorus_core::speaker::SpeakerContext;
    let current = crate::fronts::current(conn, account)?;
    let configured = current.is_some();
    let mut c = SpeakerContext::default();
    let mut pool_kind = chorus_core::speaker::FrontPool::Recorded;
    match crate::access::identity::present_pool(conn, account, channel, "authorship", now)? {
        PurposePool::Current(pool) => {
            // off the legacy fast path: stage 3's authorship pool, current ids (R2a2)
            let fronters = authorship_fronters(&pool, configured);
            if configured {
                c.eligible_fronting = Some(fronters);
            } else {
                c.fronting = fronters;
            }
            pool_kind = chorus_core::speaker::FrontPool::Current;
        }
        PurposePool::Legacy => {
            let fronters = legacy_authorship_fronters_with(conn, account, channel, current.as_ref())?;
            if configured {
                c.eligible_fronting = Some(fronters);
            } else {
                c.fronting = fronters;
            }
        }
    }
    c.members = conn
        .prepare_cached("SELECT id FROM member WHERE account_id=?1 AND deleted_at IS NULL ORDER BY id")?
        .query_map([account], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    c.self_member = conn
        .prepare_cached(
            "SELECT m.id FROM member m JOIN account a ON a.id = m.account_id AND a.kind = 'person'
             WHERE m.account_id=?1 AND m.is_self AND m.deleted_at IS NULL ORDER BY m.id LIMIT 1",
        )?
        .query_row([account], |r| r.get(0))
        .optional()?;
    c.last_authors = conn
        .prepare_cached(
            "SELECT member_id FROM message_author WHERE message_id = (
                SELECT id FROM message WHERE channel_id=?1 AND account_id=?2 AND deleted_at IS NULL
                ORDER BY occurred_at DESC, id DESC LIMIT 1)
             ORDER BY position",
        )?
        .query_map(params![channel, account], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let fallback = match crate::access::identity::default_speaker(conn, account, channel, c, pool_kind, now)? {
        Some(chosen) if !chosen.is_empty() => return Ok(chosen),
        Some(_) => !configured,
        // `off` names nobody (D-074)
        None => false,
    };
    // an unconfigured account nobody fronts for, with exactly one live member, speaks as it
    let own: Vec<String> = if fallback {
        conn.prepare_cached(
            "SELECT id FROM member WHERE account_id=?1 AND deleted_at IS NULL AND archived_at IS NULL LIMIT 2",
        )?
        .query_map([account], |r| r.get(0))?
        .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };
    match own.as_slice() {
        [one] => Ok(vec![one.clone()]),
        _ => Err(DataError::Bad("nobody is fronting; say who writes it with authors".into())),
    }
}

/// Names markup can mention: the account's own members, and the server's custom emoji.
fn markup_names(conn: &Connection, account: &str) -> Result<String, DataError> {
    let mut mentions = serde_json::Map::new();
    let mut st = conn.prepare("SELECT id, name FROM member WHERE account_id=?1 AND deleted_at IS NULL")?;
    for r in st.query_map([account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))? {
        let (id, name) = r?;
        if let Some(n) = name {
            mentions.insert(n.to_lowercase(), json!({"target_type": "member", "target_id": id}));
        }
    }
    let mut emoji = serde_json::Map::new();
    let mut st = conn.prepare("SELECT id, name FROM custom_emoji WHERE deleted_at IS NULL")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))? {
        let (id, name) = r?;
        if let Some(n) = name {
            emoji.insert(n, json!(id));
        }
    }
    Ok(json!({"mentions": mentions, "emoji": emoji}).to_string())
}

/// `POST /channels/{id}/messages` (API tokens need `write:messages`). Returns the accepted op.
pub fn send(
    conn: &Connection,
    p: &Principal,
    channel: &str,
    input: &MessageIn,
    now: i64,
) -> Result<Option<ingest::Accepted>, DataError> {
    if !p.allows("write:messages") {
        return Err(DataError::Scope("write:messages"));
    }
    let Some(space) = readable_channel_space(conn, p, channel)? else { return Ok(None) };
    // D-098: a chat kept to members none of whom front is not there for this reader. Saying why
    // (400, "kept to some of your members") would name it, and a send-as a listed member used to
    // write into it: both are a 404 with nothing written.
    // one view at the send's own `now` judges the chat and the message it replies to (I3f r2 F8)
    let mut view = crate::access::read::CurrentView::new_at(conn, p, now)?;
    if !view.kept_chat_visible(channel)? {
        return Ok(None);
    }
    let (text, entities) = match input.format.as_deref().unwrap_or("markup") {
        "markup" => {
            let rich: Value = serde_json::from_str(
                &chorus_core::api::parse_markup(&input.text, &markup_names(conn, &p.account_id)?)
                    .map_err(DataError::Bad)?,
            )
            .map_err(anyhow::Error::from)?;
            (rich["text"].as_str().unwrap_or_default().to_string(), rich["entities"].clone())
        }
        "plain" => (input.text.clone(), json!([])),
        "entities" => (input.text.clone(), input.entities.clone().unwrap_or(json!([]))),
        other => return Err(DataError::Bad(format!("format {other:?} must be markup, plain or entities"))),
    };
    if text.trim().is_empty() {
        return Err(DataError::Bad("the message is empty".into()));
    }
    let authors = match &input.authors {
        Some(list) if !list.is_empty() => {
            list.iter().map(|a| member_id(conn, &p.account_id, a)).collect::<Result<Vec<_>, _>>()?
        }
        _ => default_authors(conn, &p.account_id, channel, now)?,
    };
    let mut payload = json!({"channel_id": channel, "authors": authors, "text": text, "entities": entities});
    if let Some(r) = &input.reply_to {
        let seen = match one_in_view(conn, p, r)? {
            Some(m) => view.kept_chat_visible(m["channel_id"].as_str().unwrap_or_default())?,
            None => false,
        };
        if !seen {
            return Err(DataError::Bad("reply_to isn't a message you can see".into()));
        }
        payload["reply_to"] = json!(r);
    }
    let device = match &p.token_id {
        Some(id) => format!("token:{id}"),
        None => ingest::SERVER_DEVICE.to_string(),
    };
    let id = chorus_core::id::new_id(now as u64, rand::random());
    let (ack, op) = ingest::op_as(
        conn,
        &p.account_id,
        &device,
        "message.send",
        &format!("space:{space}"),
        Some(&id),
        payload,
        now,
        None,
    )?;
    match op {
        Some(o) => Ok(Some(o)),
        None => Err(DataError::Bad(ack.error.map(|e| e.message).unwrap_or_else(|| "message rejected".into()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_core::hlc::Hlc;
    use chorus_core::op::Op;

    const BODY: &str = "0192f8c2-0000-7000-8000-0000000000a1";
    const T: u64 = 1_790_000_000_000;

    fn front_op(conn: &Connection, i: u64, kind: &str, payload: Value) {
        let mut o: Op = serde_json::from_value(json!({"id":chorus_core::id::new_id(T+i*1000,[i as u8;10]),
            "scope":format!("account:{BODY}"),"kind":kind,"entity_id":BODY,
            "hlc":Hlc::new(T+i*1000,0,1),"device_at":T+i*1000,"occurred_at":T+i*1000,"received_at":T+i*1000,
            "account_id":BODY,"device_id":"0192f8c2-0000-7000-8000-0000000000d1","payload":payload}))
        .unwrap();
        o.seq = Some(crate::oplog::insert(conn, &o, false, false).unwrap());
        crate::fronts::after_op(conn, &o).unwrap();
    }

    fn default_author(conn: &Connection, account: &str, channel: &str) -> Result<String, DataError> {
        default_authors(conn, account, channel, T as i64).map(|mut v| v.remove(0))
    }

    #[test]
    fn empty_configured_pool_falls_back_only_to_the_person_self_member() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [BODY]).unwrap();
        conn.execute("INSERT INTO member(id,account_id,name,created_at) VALUES ('kai',?1,'Kai',0)", [BODY]).unwrap();
        assert_eq!(default_author(&conn, BODY, "c").unwrap(), "kai", "legacy fallback");
        front_op(&conn, 1, "front.define", json!({"authorship_layers":[]}));
        assert!(matches!(default_author(&conn, BODY, "c"), Err(DataError::Bad(_))));
        conn.execute("UPDATE account SET kind='person' WHERE id=?1", [BODY]).unwrap();
        assert!(default_author(&conn, BODY, "c").is_err(), "a person must have a self member");
        conn.execute("UPDATE member SET is_self=1 WHERE account_id=?1", [BODY]).unwrap();
        assert_eq!(default_author(&conn, BODY, "c").unwrap(), "kai");
    }

    #[test]
    fn configured_default_author_uses_the_channel_fronts_authorship_pool() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for m in ["kai", "rin"] {
            conn.execute("INSERT INTO member(id,account_id,name,created_at) VALUES (?1,?2,?1,0)", params![m, BODY])
                .unwrap();
        }
        // a stale legacy row must not be read once the account is configured
        conn.execute(
            "INSERT INTO front_interval(id,account_id,subject_type,subject_id,level,is_primary,position,start_at,start_switch_id,start_tz_offset_min)
             VALUES ('old',?1,'member','kai','front',1,0,0,'old',0)",
            [BODY],
        )
        .unwrap();
        assert_eq!(default_author(&conn, BODY, "c").unwrap(), "kai");
        front_op(
            &conn,
            1,
            "front.change",
            json!({"action":"switch","entries":[
            {"subject_type":"member","subject_id":"rin","layer_id":"front","is_primary":false}]}),
        );
        assert_eq!(default_author(&conn, BODY, "c").unwrap(), "rin");
        // an explicit empty authorship selection selects nobody; two members leave no default
        front_op(&conn, 2, "front.define", json!({"authorship_layers":[]}));
        assert!(matches!(default_author(&conn, BODY, "c"), Err(DataError::Bad(_))));
    }

    #[test]
    fn damaged_message_rows_fail_closed_and_preserve_siblings() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for a in ["author", "reader"] {
            conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'person',0)", [a]).unwrap();
            conn.execute("INSERT INTO scope_access(account_id,scope) VALUES (?1,'space:sp')", [a]).unwrap();
        }
        conn.execute(
            "INSERT INTO space(id,kind,owner_account_id,name,created_at) VALUES ('sp','shared','author','S',0)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO space_member(space_id,account_id,role,joined_hlc,joined_at) VALUES ('sp','reader','member','1:0:1',0)", []).unwrap();
        conn.execute("INSERT INTO channel(id,space_id,kind,name,created_at) VALUES ('ch','sp','text','c',0)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO message(id,channel_id,account_id,device_id,occurred_at,received_at,kind,text,visibility)
             VALUES ('m_ok','ch','author','d',10,10,'text','ok',NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id,channel_id,account_id,device_id,occurred_at,received_at,kind,text,visibility)
             VALUES ('m_bad_vis','ch','author','d',11,11,'text','bad','{bad-json')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id,channel_id,account_id,device_id,occurred_at,received_at,kind,text,visibility)
             VALUES ('m_null_acct','ch',NULL,'d',12,12,'text','null',NULL)",
            [],
        )
        .unwrap();

        let reader = Principal::owner("reader");
        assert!(one(&conn, &reader, "m_bad_vis").unwrap().is_none(), "malformed visibility must fail closed");
        assert!(one(&conn, &reader, "m_null_acct").unwrap().is_none(), "NULL account_id must fail closed");
        let page = list(&conn, &reader, "ch", &Page::default()).unwrap().expect("channel readable");
        let ids: Vec<&str> = page["items"].as_array().unwrap().iter().filter_map(|v| v["id"].as_str()).collect();
        assert_eq!(ids, vec!["m_ok"], "healthy sibling must stay readable");
    }
}
