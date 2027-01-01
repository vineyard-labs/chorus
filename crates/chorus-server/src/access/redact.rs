//! `access::redact` (`docs/ACCESS.md` §2.12, §4.1 "Field scrubbing"): what a reader may see of
//! a row it may already read. Author cards name only members of accounts that share their names
//! (D-133) and that wrote something the reader can see or keep a private chat the reader can see
//! (D-098); an avatar is readable only through such a card; a reply links its original only for a
//! reader who can read it (SPEC §5.3); a search card names a reply's original only when the
//! reader finds it. Formerly `spaces::{names_hidden, message_author_cards, authors,
//! author_avatar_visible}`, `messages::link_replies` and `CurrentView::card`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::api_data::{DataError, Principal};
use crate::spaces::SpaceError;

/// The one place the space's account roster is released (D-443; review r3 medium 2): to its owner
/// or a present member ([`crate::access::read::space_members_visible`]), never to a guest of one of
/// its channels (`None`).
pub(crate) fn roster_for(conn: &Connection, me: &str, space: &str) -> rusqlite::Result<Option<Vec<Value>>> {
    if !crate::access::read::space_members_visible(conn, me, space)? {
        return Ok(None);
    }
    crate::spaces::accounts_in(conn, space).map(Some)
}

fn accounts_in_for(conn: &Connection, me: &str, space: &str) -> rusqlite::Result<Vec<Value>> {
    Ok(roster_for(conn, me, space)?.unwrap_or_default())
}

/// D-133: does `account` withhold its members' names from the other accounts in `space` (its own
/// `space.set_sharing {member_names: false}`)? Then they see only the system on its messages there.
pub fn names_hidden(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM space_sharing WHERE space_id = ?1 AND account_id = ?2 AND member_names = 0)",
    )?
    .query_row([space, account], |r| r.get(0))
}

/// D-133 for the sender of one op's notifications: whether a recipient is shown the author's member
/// names (and avatar), or only the account. Withheld from every account but the author's own when
/// the op is in a **shared** space where the author withholds its member names ([`names_hidden`]).
/// `activity::ShownSender` asks it once per recipient, at enqueue and again at delivery, and renders
/// the sender it answers for; the sharing row is read at most once per op, so a message to many
/// recipients costs what one costs (1a review r4 low 1; SPEC §9).
pub(crate) struct SenderNames<'o> {
    author: Option<&'o str>,
    /// The op's space, when it is a shared one.
    shared: Option<&'o str>,
    hidden: Option<bool>,
}

impl<'o> SenderNames<'o> {
    /// `space` and its `kind` as they are now (`kind` `None`: no such space).
    pub(crate) fn new(author: Option<&'o str>, space: Option<&'o str>, kind: Option<&str>) -> Self {
        Self { author, shared: space.filter(|_| kind == Some("shared")), hidden: None }
    }

    /// Whether `recipient` is shown only the account, not the author's members.
    pub(crate) fn withheld_from(&mut self, conn: &Connection, recipient: &str) -> rusqlite::Result<bool> {
        let (Some(space), Some(author)) = (self.shared, self.author) else { return Ok(false) };
        if author == recipient {
            return Ok(false);
        }
        match self.hidden {
            Some(hidden) => Ok(hidden),
            None => Ok(*self.hidden.insert(names_hidden(conn, author, space)?)),
        }
    }
}

/// Author cards for a space the reader (`?2`) is in: its accounts, and the members of *other*
/// accounts who wrote a message the reader can see (public, in a channel it may view), or whom a
/// private chat the reader may view is kept to (D-098: the chat is titled before anyone writes;
/// DM spaces only, D-155).
/// Rows are `(member_id, space_id)`; a listed member counts only while their account is in the space.
/// An account that withholds its member names there (D-133, [`names_hidden`]) gives no cards from
/// its messages: no name, avatar or profile link reaches the others, only its opaque member ids.
/// `space` (an SQL expression) keeps both halves to one space, so neither scans every channel.
///
/// The shape kept from before D9: the author side is one `UNION` subquery, which SQLite cannot drive
/// from the space's channels, so it reads every author row and every message. It stays as the
/// reference the equivalence test compares the rewritten queries against ([`authors_reference`]).
fn public_author_source(space: Option<&str>) -> String {
    let only = space.map(|s| format!(" AND c.space_id = {s}")).unwrap_or_default();
    format!(
        "SELECT au.member_id AS member_id, c.space_id AS space_id FROM channel c
 JOIN message m ON m.channel_id = c.id AND m.deleted_at IS NULL AND {}
 JOIN (SELECT message_id, member_id FROM message_author
       UNION SELECT message_id, member_id FROM message_segment_author) au ON au.message_id = m.id
 WHERE c.deleted_at IS NULL{only}
   AND NOT EXISTS (SELECT 1 FROM space_sharing ss
                   WHERE ss.space_id = c.space_id AND ss.account_id = m.account_id AND ss.member_names = 0)
 UNION
 SELECT x.value, c.space_id FROM channel c JOIN space s ON s.id = c.space_id AND s.kind = 'dm'
 CROSS JOIN json_each(CASE WHEN json_valid(c.member_ids) THEN c.member_ids ELSE '[]' END) x
 JOIN member lm ON lm.id = x.value
 JOIN space_member sm ON sm.space_id = c.space_id AND sm.account_id = lm.account_id AND sm.is_present
 WHERE c.deleted_at IS NULL{only} AND {}",
        crate::access::read::shared_message_sql("?2"),
        crate::access::read::visible_channel_sql("?2")
    )
}

/// The same rows as [`public_author_source`], but each author branch drives from `channel`, so the
/// two message branches visit only this space's channels and messages (migration 0033's
/// `channel_space`; the plan is `SEARCH c USING INDEX channel_space` then `message_channel_time`).
/// The DM branch is unchanged: it reads `channel.member_ids`, not messages, and admits a kept chat
/// only when its whole thread ancestry is visible ([`crate::access::read::visible_channel_sql`]) — a
/// chat hanging under a private aside names no one to the other side (D-443).
fn space_author_source() -> String {
    let branch = |authors: &str| {
        format!(
            "SELECT au.member_id AS member_id, c.space_id AS space_id FROM channel c
 JOIN message m ON m.channel_id = c.id AND m.deleted_at IS NULL AND {}
 JOIN {authors} au ON au.message_id = m.id
 WHERE c.deleted_at IS NULL AND c.space_id = ?1
   AND NOT EXISTS (SELECT 1 FROM space_sharing ss
                   WHERE ss.space_id = c.space_id AND ss.account_id = m.account_id AND ss.member_names = 0)",
            crate::access::read::shared_message_sql("?2")
        )
    };
    format!(
        "{} UNION {} UNION
 SELECT x.value, c.space_id FROM channel c JOIN space s ON s.id = c.space_id AND s.kind = 'dm'
 CROSS JOIN json_each(CASE WHEN json_valid(c.member_ids) THEN c.member_ids ELSE '[]' END) x
 JOIN member lm ON lm.id = x.value
 JOIN space_member sm ON sm.space_id = c.space_id AND sm.account_id = lm.account_id AND sm.is_present
 WHERE c.deleted_at IS NULL AND c.space_id = ?1 AND {}",
        branch("message_author"),
        branch("message_segment_author"),
        crate::access::read::visible_channel_sql("?2")
    )
}

/// The cards of one message's authors, and only those: the message is addressed by id, so the cost
/// is that message's author rows (`message_author`/`message_segment_author` by primary key), its
/// channel and the reader's own rows. Every clause of [`public_author_source`] that decides whether
/// a card may be shown is kept, evaluated on this one message: the message and its channel are not
/// deleted, `shared_message_sql` (`?2` = the reader), the account withholding its member names
/// (D-133), `member.deleted_at`, and the reader's own account. `ORDER BY mb.id` is the order
/// [`authors_reference`] returns (its `DISTINCT` sorts by the first column, the member id).
pub fn message_author_cards(conn: &Connection, me: &str, message: &str) -> anyhow::Result<Vec<Value>> {
    CardNames::default().message_author_cards(conn, me, message)
}

#[derive(Default)]
pub(super) struct CardNames {
    owners: std::collections::BTreeMap<String, std::collections::BTreeMap<String, crate::remap::share::SharedName>>,
}

impl CardNames {
    fn message_author_cards(&mut self, conn: &Connection, me: &str, message: &str) -> anyhow::Result<Vec<Value>> {
        let sql = format!(
            "SELECT DISTINCT mb.id, mb.account_id, mb.name, mb.display_name, mb.color, mb.sigils, mb.avatar_blob
         FROM message m JOIN channel c ON c.id = m.channel_id
         JOIN member mb ON mb.id IN (
             SELECT member_id FROM message_author WHERE message_id = m.id
             UNION SELECT member_id FROM message_segment_author WHERE message_id = m.id)
         WHERE m.id = ?3 AND m.deleted_at IS NULL AND c.deleted_at IS NULL AND {}
           AND NOT EXISTS (SELECT 1 FROM space_sharing ss
                           WHERE ss.space_id = c.space_id AND ss.account_id = m.account_id AND ss.member_names = 0)
           AND mb.deleted_at IS NULL AND mb.account_id != ?2
         ORDER BY mb.id",
            crate::access::read::shared_message_sql("?2")
        );
        let mut st = conn.prepare_cached(&sql)?;
        let mut members: Vec<Value> =
            st.query_map(params![message, me, message], card_of)?.collect::<Result<_, _>>()?;
        finish_cards(conn, me, &mut members, self)?;
        Ok(members)
    }
}

/// One author card row: the columns every author query selects, in order.
fn card_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "account_id": r.get::<_, String>(1)?,
        "name": r.get::<_, Option<String>>(2)?,
        "display_name": r.get::<_, Option<String>>(3)?,
        // filled in below, only where the profile rule allows
        "pronouns": Value::Null,
        "color": r.get::<_, Option<String>>(4)?,
        "sigils": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(json!([])),
        "avatar_blob": r.get::<_, Option<String>>(6)?,
    }))
}

/// The complete name where its own audience allows, pronouns under their audience (D-101, D-147),
/// and the handle a card carries (D-126).
fn finish_cards(conn: &Connection, me: &str, members: &mut [Value], names: &mut CardNames) -> anyhow::Result<()> {
    let owners = &mut names.owners;
    let mut book = crate::handles::Book::default();
    for card in members.iter_mut() {
        let (Some(id), Some(owner)) =
            (card["id"].as_str().map(str::to_string), card["account_id"].as_str().map(str::to_string))
        else {
            continue;
        };
        if let Some((name, _)) = crate::profiles::names_for(conn, me, &id)? {
            card["name"] = json!(name);
        }
        // pronouns are a profile part with their own audience (D-101, D-147)
        card["pronouns"] = json!(crate::profiles::pronouns_for(conn, me, &id)?);
        crate::handles::stamp(conn, &mut book, me, &owner, card)?;
        if !owners.contains_key(&owner) {
            owners.insert(owner.clone(), crate::remap::share::names(conn, me, &owner)?);
        }
        if let Some(shared) = owners[&owner].get(&id) {
            shared.apply_card(card);
        }
    }
    Ok(())
}

/// The old author query, exactly as it was before D9, kept as the reference for
/// `tests/authors_scale.rs` (which asserts the rewritten queries return its rows, in its order, for
/// every viewer). Not used by any route.
pub fn authors_reference(conn: &Connection, me: &str, space: &str) -> Result<Value, SpaceError> {
    if !crate::access::scope::can_access(conn, me, &format!("space:{space}"))? {
        return Err(SpaceError::NotFound);
    }
    let mut st = conn.prepare_cached(&format!(
        "SELECT DISTINCT mb.id, mb.account_id, mb.name, mb.display_name, mb.color, mb.sigils, mb.avatar_blob
         FROM ({}) src JOIN member mb ON mb.id = src.member_id AND mb.deleted_at IS NULL
         WHERE src.space_id = ?1 AND mb.account_id != ?2",
        public_author_source(Some("?1"))
    ))?;
    let mut members: Vec<Value> = st.query_map([space, me], card_of)?.collect::<Result<_, _>>()?;
    finish_cards(conn, me, &mut members, &mut CardNames::default())?;
    Ok(json!({"accounts": accounts_in_for(conn, me, space)?, "members": members}))
}

/// Match the author-card rule when deciding whether a reader may fetch another account's avatar.
///
/// The old shape ran [`public_author_source`] over every space and filtered by the avatar (D9's
/// audit). This one starts from the members whose avatar is that blob (`member_avatar_blob`) and
/// asks whether the reader could see one of their cards anywhere: a message of theirs the reader
/// can see in a space the reader is in, or a kept DM chat naming them while their account is
/// present. The clauses are the same fragments the cards use (`shared_message_sql`,
/// `visible_channel_sql`, the D-133 member-names rule, the D-098 DM participant set).
pub fn author_avatar_visible(conn: &Connection, viewer: &str, hash: &str) -> rusqlite::Result<bool> {
    let message_branch = |authors: &str| {
        format!(
            "EXISTS (SELECT 1 FROM {authors} au JOIN message m ON m.id = au.message_id
                      JOIN channel c ON c.id = m.channel_id
                      WHERE au.member_id = mb.id AND m.deleted_at IS NULL AND c.deleted_at IS NULL
                        AND ({visible})
                        AND NOT EXISTS (SELECT 1 FROM space_sharing ss
                                        WHERE ss.space_id = c.space_id AND ss.account_id = m.account_id
                                          AND ss.member_names = 0)
                        AND EXISTS (SELECT 1 FROM scope_access sa
                                    WHERE sa.account_id = ?2 AND sa.scope = 'space:' || c.space_id))",
            visible = crate::access::read::shared_message_sql("?2")
        )
    };
    let sql = format!(
        "SELECT EXISTS(
           SELECT 1 FROM member mb
           WHERE mb.avatar_blob = ?1 AND mb.deleted_at IS NULL AND mb.account_id <> ?2
             AND (
               {own}
               OR {segment}
               OR EXISTS (SELECT 1 FROM channel c JOIN space s ON s.id = c.space_id AND s.kind = 'dm'
                          CROSS JOIN json_each(CASE WHEN json_valid(c.member_ids) THEN c.member_ids ELSE '[]' END) x
                          JOIN space_member sm ON sm.space_id = c.space_id AND sm.account_id = mb.account_id
                            AND sm.is_present
                          WHERE x.value = mb.id AND c.deleted_at IS NULL AND {can_view}
                            AND EXISTS (SELECT 1 FROM scope_access sa
                                        WHERE sa.account_id = ?2 AND sa.scope = 'space:' || c.space_id))
             ))",
        own = message_branch("message_author"),
        segment = message_branch("message_segment_author"),
        can_view = crate::access::read::visible_channel_sql("?2"),
    );
    conn.prepare_cached(&sql)?.query_row(params![hash, viewer], |r| r.get(0))
}

/// [`author_avatar_visible`] in the shape it had before D9, kept for `tests/authors_scale.rs`. No
/// route calls it.
pub fn author_avatar_visible_reference(conn: &Connection, viewer: &str, hash: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM ({}) src JOIN member mb ON mb.id = src.member_id AND mb.deleted_at IS NULL
          WHERE mb.avatar_blob = ?1 AND mb.account_id != ?2
          AND EXISTS (SELECT 1 FROM scope_access sa
                      WHERE sa.scope = 'space:' || src.space_id AND sa.account_id = ?2))",
            public_author_source(None)
        ),
        params![hash, viewer],
        |r| r.get(0),
    )
}

pub fn authors(conn: &Connection, me: &str, space: &str) -> Result<Value, SpaceError> {
    if !crate::access::scope::can_access(conn, me, &format!("space:{space}"))? {
        return Err(SpaceError::NotFound);
    }
    let mut st = conn.prepare_cached(&format!(
        "SELECT DISTINCT mb.id, mb.account_id, mb.name, mb.display_name, mb.color, mb.sigils, mb.avatar_blob
         FROM ({}) src JOIN member mb ON mb.id = src.member_id AND mb.deleted_at IS NULL
         WHERE src.space_id = ?1 AND mb.account_id != ?2
         ORDER BY mb.id",
        space_author_source()
    ))?;
    let mut members: Vec<Value> = st.query_map([space, me], card_of)?.collect::<Result<_, _>>()?;
    finish_cards(conn, me, &mut members, &mut CardNames::default())?;
    Ok(json!({"accounts": accounts_in_for(conn, me, space)?, "members": members}))
}

/// Replies elsewhere (SPEC §5.3): a reply names its original (`reply_to`) and, for the reference
/// card linking back, the original's channel (`reply_to_channel_id`) — only for a reader who can
/// read the original. Anyone else sees a plain message: not even that the original exists.
pub(crate) fn link_replies(conn: &Connection, p: &Principal, items: &mut [Value]) -> Result<(), DataError> {
    // Search builds one card at a time. Only a reply needs the original channel's reader.
    if !items.iter().any(|item| item["reply_to"].is_string()) {
        return Ok(());
    }
    let sql = format!(
        "SELECT m.channel_id FROM message m JOIN channel c ON c.id=m.channel_id WHERE m.id=?1 AND {}",
        crate::access::read::message_sql()
    );
    let mut st = conn.prepare_cached(&sql)?;
    // One view for the page: the reader's front is computed once and a distinct original channel is
    // asked once. A visible original must also pass the D-098 kept-chat rule, as `one` has since
    // 9c1366a4 and `CurrentView::card` always did.
    let mut view = crate::access::read::CurrentView::new(conn, p)?;
    for item in items {
        let Some(original) = item["reply_to"].as_str().map(str::to_string) else { continue };
        let channel: Option<String> =
            st.query_row(params![original, p.account_id, !p.is_device()], |r| r.get(0)).optional()?;
        let channel = match channel {
            Some(c) if view.kept_chat_visible(&c)? => Some(c),
            _ => None,
        };
        match channel {
            Some(c) => item["reply_to_channel_id"] = json!(c),
            None => {
                item["reply_to"] = Value::Null;
                if let Some(o) = item.as_object_mut() {
                    o.remove("reply_to_channel_id");
                }
            }
        }
    }
    Ok(())
}

// ─── `find`'s message card (formerly `CurrentView::card` in `search_view.rs`) ───────────────────

impl crate::access::read::CurrentView<'_> {
    pub fn card(&mut self, id: &str) -> Result<Option<Value>, DataError> {
        self.card_with(id, false)
    }

    /// The card built the way it was before D9 (`spaces::authors` for the whole space, filtered to
    /// this message's authors). Kept as the reference `tests/authors_scale.rs` compares the route's
    /// card against; no route calls it.
    pub fn card_reference(&mut self, id: &str) -> Result<Option<Value>, DataError> {
        self.card_with(id, true)
    }

    fn card_with(&mut self, id: &str, reference: bool) -> Result<Option<Value>, DataError> {
        if let Some(card) = self.cards.get(id) {
            return Ok(Some(card.clone()));
        }
        if !self.message(id)? {
            return Ok(None);
        }
        let Some(mut m) = crate::messages::one_in_view(self.conn, self.p, id)? else { return Ok(None) };
        let cards: Vec<Value> = if reference {
            let space = m["space_id"].as_str().unwrap_or_default();
            let whole = crate::access::redact::authors_reference(self.conn, &self.p.account_id, space)
                .map_err(|_| DataError::Bad("author cards unavailable".into()))?;
            whole["members"].as_array().cloned().unwrap_or_default()
        } else {
            // one message's authors, and only that message's rows (D9; spaces::message_author_cards)
            self.shared_names
                .message_author_cards(self.conn, &self.p.account_id, id)
                .map_err(|_| DataError::Bad("author cards unavailable".into()))?
        };
        m["author_cards"] = json!(
            cards
                .iter()
                .filter(|a| m["authors"].as_array().is_some_and(|ids| ids.contains(&a["id"])))
                .cloned()
                .collect::<Vec<_>>()
        );
        let extras: (Option<String>, Option<String>, Option<String>) =
            self.conn.query_row("SELECT quote,forward_snapshot,poll FROM message WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        for (key, value) in [("quote", extras.0), ("forward_snapshot", extras.1), ("poll", extras.2)] {
            m[key] = value.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(Value::Null);
        }
        m["poll_tally"] = self
            .conn
            .query_row(
                "SELECT json_object('counts',json(counts),'voters',voters) FROM poll_tally WHERE poll_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|v| serde_json::from_str::<Value>(&v).ok())
            .unwrap_or(Value::Null);
        // an early close (D-136), as on post rows
        m["poll_closed_at"] = self
            .conn
            .query_row("SELECT closed_at FROM poll_close WHERE poll_id=?1", [id], |r| r.get::<_, i64>(0))
            .optional()?
            .map_or(Value::Null, Value::from);
        if let Some(reply) = m["reply_to"].as_str().map(str::to_string)
            && !self.message(&reply)?
        {
            m["reply_to"] = Value::Null;
            m.as_object_mut().unwrap().remove("reply_to_channel_id");
        }
        let mut st = self.conn.prepare_cached("SELECT a.id,a.blob_hash,a.thumb_blob_hash,COALESCE(a.filename,'file'),COALESCE(a.mime,'application/octet-stream'),COALESCE(a.size,0),COALESCE(a.alt_text,''),a.is_spoiler
            FROM item_attachment ia JOIN attachment a ON a.id=ia.attachment_id WHERE ia.owner_type='message' AND ia.owner_id=?1 AND a.blob_hash IS NOT NULL ORDER BY ia.position,a.id")?;
        m["attachments"] = Value::Array(st.query_map([id], |r| Ok(json!({"id":r.get::<_,String>(0)?,"blob_hash":r.get::<_,Option<String>>(1)?,
            "thumb_blob_hash":r.get::<_,Option<String>>(2)?,"filename":r.get::<_,Option<String>>(3)?,"mime":r.get::<_,Option<String>>(4)?,
            "size":r.get::<_,Option<i64>>(5)?,"alt_text":r.get::<_,Option<String>>(6)?,"is_spoiler":r.get::<_,bool>(7)?})))?.collect::<Result<Vec<_>,_>>()?);
        let mut st = self.conn.prepare_cached("SELECT ms.offset_u16,ms.length_u16,COALESCE((SELECT json_group_array(member_id) FROM
            (SELECT member_id FROM message_segment_author WHERE message_id=ms.message_id AND idx=ms.idx ORDER BY position)),'[]') FROM message_segment ms WHERE message_id=?1 ORDER BY idx")?;
        m["segments"] = Value::Array(st.query_map([id], |r| { let authors:String=r.get(2)?; Ok(json!({"offset":r.get::<_,i64>(0)?,"length":r.get::<_,i64>(1)?,"authors":serde_json::from_str::<Value>(&authors).unwrap_or(json!([]))})) })?.collect::<Result<Vec<_>,_>>()?);
        self.cards.insert(id.to_string(), m.clone());
        Ok(Some(m))
    }
}
