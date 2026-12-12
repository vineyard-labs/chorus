//! Account-scoped FTS search for message history beyond a local replica.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use chorus_core::search;

use crate::api_data::{DataError, Principal};

#[derive(Clone, Default, serde::Deserialize)]
pub struct MessageQuery {
    pub q: String,
    #[serde(default)]
    pub current: bool,
    pub channel_id: Option<String>,
    #[serde(rename = "in")]
    pub channel: Option<String>,
    #[serde(rename = "from")]
    pub author: Option<String>,
    pub before: Option<i64>,
    pub after: Option<i64>,
    pub has: Option<String>,
    /// Minutes east of UTC, for dates in `q` (default 0).
    pub tz: Option<i32>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Cursor {
    q: String,
    #[serde(default)]
    current: bool,
    #[serde(default)]
    channel_id: Option<String>,
    channel: Option<String>,
    author: Option<String>,
    before: Option<i64>,
    after: Option<i64>,
    has: Option<String>,
    score: f64,
    occurred_at: i64,
    id: String,
}

fn decode_cursor(query: &MessageQuery) -> Result<Option<Cursor>, DataError> {
    let Some(raw) = &query.cursor else { return Ok(None) };
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| DataError::Bad("invalid cursor".into()))?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| DataError::Bad("invalid cursor".into()))?;
    if cursor.current != query.current
        || cursor.channel_id != query.channel_id
        || cursor.q != query.q.trim()
        || cursor.channel != query.channel
        || cursor.author != query.author
        || cursor.before != query.before
        || cursor.after != query.after
        || cursor.has != query.has
        || !cursor.score.is_finite()
        || cursor.id.is_empty()
    {
        return Err(DataError::Bad("cursor does not match search".into()));
    }
    Ok(Some(cursor))
}

/// Ids of the rows of `table` (`member`, `channel`) a `from:`/`in:` value names: its id, or its
/// name as core folds it (`chorus_core::search::names`). Channels only in spaces `account` reads
/// (the hits are limited to those anyway). Members stay server-wide: an account that left a
/// space still wrote its old messages, and a hit only ever shows a message the reader can see.
fn named(conn: &Connection, account: &str, table: &str, filters: &[String]) -> Result<Vec<String>, DataError> {
    if filters.is_empty() {
        return Ok(Vec::new());
    }
    let row = |r: &rusqlite::Row<'_>| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?));
    let mut st;
    let rows = if table == "channel" {
        st = conn.prepare_cached(
            "SELECT id, COALESCE(name, '') FROM channel c WHERE EXISTS
             (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?1 AND sa.scope = 'space:' || c.space_id)",
        )?;
        st.query_map([account], row)?
    } else {
        st = conn.prepare_cached(&format!("SELECT id, COALESCE(name, '') FROM {table}"))?;
        st.query_map([], row)?
    };
    let mut ids = Vec::new();
    for row in rows {
        let (id, name) = row?;
        if filters.iter().any(|f| search::names(f, &id, &name)) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// `GET /search/messages`: `q` is a search box (`chorus_core::search`: words, `from:` `in:`
/// `has:` `before:` `after:` `is:pinned`), parsed by core so it finds what the apps' local
/// search finds; `tz` (minutes east of UTC) places dates. The older `in`/`from`/`has`/`before`/
/// `after` parameters still narrow it (`before`/`after` in epoch ms, exclusive).
pub fn messages(conn: &Connection, principal: &Principal, query: &MessageQuery) -> Result<Value, DataError> {
    messages_with(conn, principal, query, false)
}

/// The shape this route used before D9: every match fetched, visibility-filtered and sorted before
/// the `LIMIT`. Kept as the reference `tests/search_scale.rs` compares the route's page against; no
/// route calls it.
pub fn messages_reference(conn: &Connection, principal: &Principal, query: &MessageQuery) -> Result<Value, DataError> {
    messages_with(conn, principal, query, true)
}

fn messages_with(
    conn: &Connection,
    principal: &Principal,
    query: &MessageQuery,
    reference: bool,
) -> Result<Value, DataError> {
    // All callers get the current view. `current` remains accepted for older/newer clients,
    // but false must never be a way around the front/permission guard.
    let current_query = MessageQuery { current: true, ..query.clone() };
    let query = &current_query;
    if !principal.allows("read:messages") {
        return Err(DataError::Scope("read:messages"));
    }
    let q = query.q.trim();
    if q.len() > 200 {
        return Err(DataError::Bad("q must be at most 200 characters".into()));
    }
    let mut parsed = search::parse(q).map_err(|e| DataError::Bad(format!("search: {e}")))?;
    parsed.channels.extend(query.channel.as_deref().map(search::fold));
    parsed.from.extend(query.author.as_deref().map(search::fold));
    if let Some(has) = query.has.as_deref() {
        if !search::HAS.contains(&has) {
            return Err(DataError::Bad(format!("has must be one of {}", search::HAS.join(", "))));
        }
        parsed.has.push(has.to_string());
    }
    if parsed.is_empty() && query.before.is_none() && query.after.is_none() {
        return Err(DataError::Bad("search for some words or a filter".into()));
    }
    let ctx = search::Context::at(crate::now_ms(), query.tz.unwrap_or(0), &parsed);
    let before = [parsed.before.as_ref().and_then(|t| ctx.before(t)), query.before].into_iter().flatten().min();
    // `after:` is inclusive, the older `after` parameter exclusive
    let after =
        [parsed.after.as_ref().and_then(|t| ctx.after(t)), query.after.map(|a| a + 1)].into_iter().flatten().max();
    let unresolved = |t: &Option<search::TimeRef>| matches!(t, Some(search::TimeRef::Date { date }) if !ctx.dates.contains_key(date));
    if unresolved(&parsed.before) || unresolved(&parsed.after) {
        return Err(DataError::Bad("search: not a date".into()));
    }
    let authors = named(conn, &principal.account_id, "member", &parsed.from)?;
    let channels = named(conn, &principal.account_id, "channel", &parsed.channels)?;
    let cursor = decode_cursor(query)?;
    let limit = query.limit.unwrap_or(100).clamp(1, 100);
    let mut view = crate::access::read::CurrentView::new(conn, principal)?;
    if let Some(c) = &cursor
        && (c.score != 0.0 || !view.message(&c.id)?)
    {
        return Err(DataError::Bad("search view changed; restart search".into()));
    }
    let (allowed_channels, front, cutoffs) = view.selection()?;
    let visible = crate::access::read::find_message_sql("?2", "?14", "?15", "?16", "?8");
    let fts = parsed.fts();
    // words go through the FTS index; filters alone scan the readable messages, newest first
    let (source, matching) = if fts.is_some() {
        ("message_fts JOIN message m ON m.rowid=message_fts.rowid", "message_fts MATCH ?1")
    } else {
        ("message m", "?1 IS NULL")
    };
    let has_sql = |h: &str| match h {
        "image" => {
            "EXISTS (SELECT 1 FROM item_attachment ia JOIN attachment a ON a.id=ia.attachment_id
                     WHERE ia.owner_type='message' AND ia.owner_id=m.id AND a.mime LIKE 'image/%')"
        }
        "file" => {
            "EXISTS (SELECT 1 FROM item_attachment ia JOIN attachment a ON a.id=ia.attachment_id
                     WHERE ia.owner_type='message' AND ia.owner_id=m.id AND COALESCE(a.mime, '') NOT LIKE 'image/%')"
        }
        "attachment" => "EXISTS (SELECT 1 FROM item_attachment ia WHERE ia.owner_type='message' AND ia.owner_id=m.id)",
        _ => {
            "EXISTS (SELECT 1 FROM json_each(m.entities) e
                     WHERE json_extract(e.value, '$.type') IN ('url', 'text_link'))"
        }
    };
    let has: String = parsed.has.iter().map(|h| format!(" AND {}", has_sql(h))).collect();
    let sql = format!(
        "WITH hits AS (SELECT m.id, m.occurred_at, 0.0 AS score
         FROM {source}
         JOIN channel c ON c.id=m.channel_id
         WHERE {matching} AND m.deleted_at IS NULL AND c.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id=?2 AND sa.scope='space:'||c.space_id)
           AND ({visible})
           AND (?13 IS NULL OR c.id=?13)
           AND (?3 IS NULL OR c.id IN (SELECT value FROM json_each(?3)))
           AND (?4 IS NULL OR EXISTS (SELECT 1 FROM
                     (SELECT member_id FROM message_author WHERE message_id=m.id
                      UNION SELECT member_id FROM message_segment_author WHERE message_id=m.id) ma
                     WHERE ma.member_id IN (SELECT value FROM json_each(?4))))
           AND (?5 IS NULL OR m.occurred_at<?5)
           AND (?6 IS NULL OR m.occurred_at>=?6)
           AND (?7 = 0 OR m.pinned_at IS NOT NULL){has})
         SELECT * FROM hits WHERE (?9 IS NULL OR score>?9 OR
           (score=?9 AND (occurred_at<?10 OR (occurred_at=?10 AND id<?11))))
         ORDER BY score,occurred_at DESC,id DESC LIMIT ?12"
    );
    let list = |ids: &[String], asked: bool| asked.then(|| serde_json::to_string(ids).unwrap_or_default());
    let (channels_json, authors_json) =
        (list(&channels, !parsed.channels.is_empty()), list(&authors, !parsed.from.is_empty()));
    let (cursor_score, cursor_at, cursor_id) = match &cursor {
        Some(c) => (Some(c.score), Some(c.occurred_at), Some(c.id.clone())),
        None => (None, None, None),
    };
    let page = (limit + 1) as i64;
    let is_token = !principal.is_device();
    let args: Vec<&dyn rusqlite::ToSql> = vec![
        &fts,
        &principal.account_id,
        &channels_json,
        &authors_json,
        &before,
        &after,
        &parsed.pinned,
        &is_token,
        &cursor_score,
        &cursor_at,
        &cursor_id,
        &page,
        &query.channel_id,
        &allowed_channels,
        &front,
        &cutoffs,
    ];
    // The walk: the newest messages of the server, through `message_time`, bounded to `SCANNED`
    // rows before the reader's channels are applied, each candidate tested against the full-text
    // index by rowid; the expensive visibility predicate then runs on the window. FTS5 cannot seek
    // by rowid for a prefix term (D9 measured 55 ms per candidate for `"people"*` against 0.06 ms
    // for `"people"`), so when the query is one prefix term its plain form is tried first: a plain
    // match implies the prefix match, so `plain OR exact` is exactly the exact query and the exact
    // test only runs for candidates the plain one does not admit.
    let plain = plain_term(&fts);
    let exact_src = "EXISTS (SELECT 1 FROM message_fts WHERE message_fts MATCH ?1 AND message_fts.rowid = src.rid)";
    let match_cond = match &plain {
        Some(_) => format!(
            "(EXISTS (SELECT 1 FROM message_fts WHERE message_fts MATCH ?17 AND message_fts.rowid = src.rid) OR {exact_src})"
        ),
        None => exact_src.to_string(),
    };
    let bound = page + 32;
    let walk_sql = format!(
        "WITH scanned AS (
           SELECT m.rowid AS rid, m.id AS mid, m.occurred_at AS at, m.channel_id AS ch
           FROM message m INDEXED BY message_time
           WHERE m.deleted_at IS NULL
             AND (?9 IS NULL OR 0.0 > ?9 OR (0.0 = ?9 AND
                   (m.occurred_at < ?10 OR (m.occurred_at = ?10 AND m.id < ?11))))
           ORDER BY m.occurred_at DESC, m.id DESC LIMIT {scanned}),
         src AS (
           SELECT rid, mid, at, ch FROM scanned
           WHERE ch IN (SELECT value FROM json_each(?14))
           ORDER BY at DESC, mid DESC LIMIT {candidates}),
         cheap AS (
           SELECT src.rid, src.mid, src.at FROM src JOIN channel c ON c.id = src.ch
           WHERE c.deleted_at IS NULL AND {match_cond}
           ORDER BY src.at DESC, src.mid DESC LIMIT {bound})
         SELECT ch.mid, ch.at, 0.0 AS score FROM cheap ch JOIN message m ON m.id = ch.mid
         WHERE ({visible})
           AND (?4 IS NULL OR EXISTS (SELECT 1 FROM
                     (SELECT member_id FROM message_author WHERE message_id=m.id
                      UNION SELECT member_id FROM message_segment_author WHERE message_id=m.id) ma
                     WHERE ma.member_id IN (SELECT value FROM json_each(?4)))){has}
         ORDER BY ch.at DESC, ch.mid DESC LIMIT ?12",
        candidates = CANDIDATES,
        scanned = SCANNED,
    );
    let mut walk_args = args.clone();
    if plain.is_some() {
        walk_args.push(&plain);
    }
    // The walk is used only when it can win: one prefix term whose plain form is cheap to test,
    // and none of the filters that either change the candidate order (channel, `in:`, time,
    // pinned) or that the walk would have to apply after its window (author, `has:`). Everything
    // else keeps the whole-match query, where SQLite picks the index from the filters.
    let filtered = !parsed.from.is_empty()
        || !parsed.has.is_empty()
        || query.channel_id.is_some()
        || !parsed.channels.is_empty()
        || before.is_some()
        || after.is_some()
        || parsed.pinned;
    let rows = if reference {
        run_page(conn, &sql, &args)?
    } else {
        fast_page(conn, &sql, &walk_sql, &fts, &plain, !filtered, &args, &walk_args, limit)?
    };
    // Visibility already ran inside SQL, before the bounded result set is materialized/sorted.
    let mut rows = rows;
    let next_cursor = if rows.len() > limit {
        rows.truncate(limit);
        let (last, score) = rows.last().expect("a paged search has a last row");
        let anchor = Cursor {
            current: query.current,
            channel_id: query.channel_id.clone(),
            q: q.to_string(),
            channel: query.channel.clone(),
            author: query.author.clone(),
            before: query.before,
            after: query.after,
            has: query.has.clone(),
            score: *score,
            occurred_at: last["occurred_at"].as_i64().unwrap_or_default(),
            id: last["id"].as_str().unwrap_or_default().to_string(),
        };
        Some(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&anchor).map_err(|e| DataError::Bad(e.to_string()))?))
    } else {
        None
    };
    let mut items = Vec::new();
    for (item, _) in rows {
        if query.current {
            if let Some(mut card) = view.card(item["id"].as_str().unwrap_or_default())? {
                card["context_before"] = view.neighbor(&card, false)?.unwrap_or(Value::Null);
                card["context_after"] = view.neighbor(&card, true)?.unwrap_or(Value::Null);
                items.push(card);
            }
        } else {
            items.push(item);
        }
    }
    Ok(json!({"items":items,"next_cursor":next_cursor}))
}

/// The plain form of a single-term prefix query (`"people"*` -> `"people"`), which FTS5 can test
/// by rowid cheaply; `None` for anything else, so the exact expression is used alone.
fn plain_term(fts: &Option<String>) -> Option<String> {
    let f = fts.as_deref()?;
    let inner = f.strip_prefix('"')?.strip_suffix("\"*")?;
    if inner.is_empty() || !inner.chars().all(char::is_alphanumeric) {
        return None;
    }
    Some(format!("\"{inner}\""))
}

/// One page of search rows: `(item, score)`; both shapes select the constant `0.0` as the score, so
/// the order is `occurred_at DESC, id DESC` whichever shape runs.
fn run_page(conn: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<(Value, f64)>, DataError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(args, |r| Ok((json!({"id": r.get::<_, String>(0)?, "occurred_at": r.get::<_, i64>(1)?}), 0.0)))
        .map_err(fts_error)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(fts_error)
}

/// A full-text expression FTS5 rejects is the caller's bad query (400): it arrives as a plain
/// `SQLITE_ERROR` ("unterminated string", "fts5: syntax error near ..."). Busy, locked, interrupted
/// and corrupt have their own error codes and stay the server's (500). `query_map` only binds, so
/// the probe used to call every `SqliteFailure` a bad query while `run_page` caught none of the
/// ones raised on the first step.
fn fts_error(error: rusqlite::Error) -> DataError {
    let syntax = matches!(
        &error,
        rusqlite::Error::SqliteFailure(err, _) if err.code == rusqlite::ErrorCode::Unknown
    );
    if syntax { DataError::Bad("invalid search query".into()) } else { DataError::Internal(error.into()) }
}

/// Do at least `n` messages match `fts`? A bounded probe (at most `n + 1` rowids). A malformed
/// full-text expression is the caller's bad query (400), the same answer [`run_page`] gives, not a
/// 500; any other SQLite failure stays a 500 (`fts_error`).
fn fts_matches_at_least(conn: &Connection, fts: &str, n: i64) -> Result<bool, DataError> {
    conn.prepare_cached("SELECT count(*) FROM (SELECT rowid FROM message_fts WHERE message_fts MATCH ?1 LIMIT ?2)")
        .and_then(|mut st| st.query_row(params![fts, n + 1], |r| r.get::<_, i64>(0)))
        .map(|count| count > n)
        .map_err(fts_error)
}

/// How many of the newest messages the walk looks at before it gives up and the whole-match query
/// answers (its candidate window).
const CANDIDATES: i64 = 500;

/// How many of the newest messages the walk scans from `message_time` before it applies the
/// reader's channels. The bound is what keeps a reader whose channels are quiet from making SQLite
/// walk the whole index looking for `CANDIDATES` channel rows (and then run the whole-match query
/// anyway); `CANDIDATES * 8` leaves the walk useful while one account's share of the newest traffic
/// is at least one in eight.
const SCANNED: i64 = CANDIDATES * 8;

// Pages answered by each shape, per thread (test observability only; the route never reads them).
thread_local! {
    static WALK_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WHOLE_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `(walked, whole)` pages answered on this thread so far: how the next search chose its shape.
#[doc(hidden)]
pub fn page_shapes() -> (usize, usize) {
    (WALK_PAGES.with(|c| c.get()), WHOLE_PAGES.with(|c| c.get()))
}

/// The page from the walk when it can win, else from the whole-match query. Both return the same
/// rows in the same order; a window that does not fill the page falls back to the whole-match
/// query, so the worst case is the shape this route had before D9.
#[allow(clippy::too_many_arguments)]
fn fast_page(
    conn: &Connection,
    whole: &str,
    walk: &str,
    fts: &Option<String>,
    plain: &Option<String>,
    walk_allowed: bool,
    args: &[&dyn rusqlite::ToSql],
    walk_args: &[&dyn rusqlite::ToSql],
    limit: usize,
) -> Result<Vec<(Value, f64)>, DataError> {
    if walk_allowed
        && let Some(plain) = plain.as_deref()
        // a prefix-only word (no message holds the plain term) would pay FTS5's term expansion on
        // every candidate: leave it to the whole-match query
        && fts_matches_at_least(conn, plain, 0)?
        && fts_matches_at_least(conn, fts.as_deref().unwrap_or_default(), 4_000)?
    {
        let rows = run_page(conn, walk, walk_args)?;
        if rows.len() > limit {
            WALK_PAGES.with(|c| c.set(c.get() + 1));
            return Ok(rows);
        }
    }
    WHOLE_PAGES.with(|c| c.set(c.get() + 1));
    run_page(conn, whole, args)
}

/// One history message for a jump target that is no longer in the device's local replica.
pub fn message_by_id(conn: &Connection, principal: &Principal, id: &str) -> Result<Option<Value>, DataError> {
    crate::access::read::CurrentView::new(conn, principal)?.card(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full-text expression the parser produced but FTS5 rejects is a bad request, not a 500.
    #[test]
    fn a_bad_full_text_probe_is_a_bad_request() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let error = fts_matches_at_least(&c, "\"", 1).unwrap_err();
        assert!(matches!(error, DataError::Bad(_)), "expected a bad request, got {error:?}");
    }

    /// The page shape raises the same syntax error on its first step (inside `collect`, not
    /// `query_map`), so it has to map it the same way.
    #[test]
    fn a_bad_full_text_page_is_a_bad_request() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let sql = "SELECT CAST(rowid AS TEXT), 0 FROM message_fts WHERE message_fts MATCH ?1";
        let error = run_page(&c, sql, &[&"\""]).unwrap_err();
        assert!(matches!(error, DataError::Bad(_)), "expected a bad request, got {error:?}");
    }

    /// A busy, locked or corrupt database is the server's failure, not the caller's query.
    #[test]
    fn only_a_full_text_syntax_error_is_a_bad_request() {
        let syntax = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error { code: rusqlite::ErrorCode::Unknown, extended_code: 1 },
            Some("unterminated string".into()),
        );
        assert!(matches!(fts_error(syntax), DataError::Bad(_)));
        for code in [
            rusqlite::ErrorCode::DatabaseBusy,
            rusqlite::ErrorCode::DatabaseLocked,
            rusqlite::ErrorCode::DatabaseCorrupt,
        ] {
            let error = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error { code, extended_code: 1 }, None);
            assert!(matches!(fts_error(error), DataError::Internal(_)), "{code:?} must stay a 500");
        }
    }
}
