//! Ephemeral current-front read view for scoped search (D-114), never a sync grant.
use crate::api_data::{DataError, Principal};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub struct CurrentView<'a> {
    conn: &'a Connection,
    p: &'a Principal,
    chat_reader: crate::access::identity::ChatReader,
    front: HashSet<String>,
    channels: HashMap<String, bool>,
    /// The D-098 verdict per channel, cached for this request (the front cannot change inside one).
    kept: HashMap<String, bool>,
    selection: Option<(String, String, String)>,
    neighbors: HashMap<(String, bool), Option<String>>,
    audiences: HashMap<String, (bool, bool)>,
    cutoffs: HashMap<String, Option<i64>>,
    cards: HashMap<String, Value>,
}
impl<'a> CurrentView<'a> {
    pub fn new(conn: &'a Connection, p: &'a Principal) -> Result<Self, DataError> {
        let front = crate::api_data::current_front(conn, &Principal::owner(&p.account_id))?;
        let front = front["front"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["subject_type"] == "member" && matches!(e["level"].as_str(), Some("front" | "cocon")))
            .filter_map(|e| e["subject_id"].as_str().map(str::to_string))
            .collect();
        Ok(Self {
            conn,
            p,
            chat_reader: crate::access::identity::ChatReader::new(&p.account_id, crate::now_ms()),
            front,
            channels: HashMap::new(),
            kept: HashMap::new(),
            selection: None,
            neighbors: HashMap::new(),
            audiences: HashMap::new(),
            cutoffs: HashMap::new(),
            cards: HashMap::new(),
        })
    }
    pub fn channel_visible(&mut self, id: &str) -> Result<bool, DataError> {
        if let Some(&ok) = self.channels.get(id) {
            return Ok(ok);
        }
        let crate::access::chain::WalkOutcome::Root { space_id, hops } = crate::access::chain::walk(self.conn, id)?
        else {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        };
        let Some(space_kind): Option<String> = self
            .conn
            .prepare_cached(
                // a NULL kind is an internal space, as core and `identity_load` read it (D-097)
                "SELECT coalesce(s.kind, 'internal') FROM space s
                 WHERE s.id = ?1 AND s.deleted_at IS NULL
                   AND EXISTS(SELECT 1 FROM scope_access sa WHERE sa.account_id = ?2 AND sa.scope = 'space:' || s.id)",
            )?
            .query_row(params![&space_id, self.p.account_id], |r| r.get(0))
            .optional()?
        else {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        };
        let root_id = &hops.last().expect("Root has at least one hop").channel.id;
        if !crate::access::rights::can(self.conn, &self.p.account_id, root_id, "view")? {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        }
        // stage 4 (`identity::access::chat`) judges every chat a shortcut cannot answer, as the
        // reference's G7 does for `find` (D-188, D-264; 1a review r3); it only ever narrows what
        // the rules below allow
        if self.chat_reader.visible(self.conn, id, &hops)? == Some(false) {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        }
        let hist_sql = format!("SELECT {}", crate::access::item::message_history_sql("?2", "?1"));
        // Evaluate top-down (root -> leaf) iteratively so every hop memoizes into `self.channels`
        // with zero call-stack recursion.
        let mut ok = true;
        for idx in (0..hops.len()).rev() {
            let step = &hops[idx];
            let ch_id = &step.channel.id;
            if let Some(&cached) = self.channels.get(ch_id) {
                if !cached {
                    ok = false;
                    break;
                }
                continue;
            }
            if step.channel.deleted || step.channel.archived {
                self.channels.insert(ch_id.clone(), false);
                ok = false;
                break;
            }
            // Missing membership is compatible with ordinary channels; malformed stored membership
            // is never an empty/unrestricted list, including on a thread and its ancestors.
            let listed: Vec<String> = match step.channel.member_ids.as_deref() {
                None => Vec::new(),
                Some(raw) => match serde_json::from_str(raw) {
                    Ok(ids) => ids,
                    Err(_) => {
                        self.channels.insert(ch_id.clone(), false);
                        ok = false;
                        break;
                    }
                },
            };
            let mut hop_ok = true;
            if step.channel.kind == "thread" {
                let Some(parent) = step.via_parent.as_ref() else {
                    hop_ok = false;
                    self.channels.insert(ch_id.clone(), hop_ok);
                    ok = false;
                    break;
                };
                // Per D-273, a soft-deleted parent message leaves its thread open in search;
                // still enforce token ownership, parent channel cutoff, audience, and join history.
                let parent_owner = parent.account_id.as_deref().unwrap_or_default();
                let parent_ch = parent.channel_id.as_deref().unwrap_or_default();
                let purged_bare = parent.purged && parent.visibility.is_none();
                if (!self.p.is_device() && parent_owner != self.p.account_id)
                    || purged_bare
                    || self.cutoff(parent_ch)?.is_some_and(|t| parent.occurred_at <= t)
                    || !self.audience(parent_owner, parent.visibility.as_deref())
                    || !self
                        .conn
                        .prepare_cached(&hist_sql)?
                        .query_row(params![&parent.id, self.p.account_id], |r| r.get::<_, bool>(0))?
                {
                    hop_ok = false;
                }
            } else {
                // Search always uses the recorded current front, regardless of the chat-list toggle
                // (the one kept-chat predicate, shared with `kept_chat_visible`).
                hop_ok = kept_chat_rule(
                    self.conn,
                    &self.p.account_id,
                    &step.channel.kind,
                    &space_kind,
                    &listed,
                    &self.front,
                )?;
            }
            self.channels.insert(ch_id.clone(), hop_ok);
            if !hop_ok {
                ok = false;
                break;
            }
        }
        if !ok {
            self.channels.insert(id.to_string(), false);
        }
        Ok(ok)
    }
    pub fn message(&mut self, id: &str) -> Result<bool, DataError> {
        let Some((Some(channel), Some(owner), visibility, at)) = self
            .conn
            .prepare_cached(
                "SELECT channel_id, account_id, visibility, occurred_at FROM message WHERE id=?1 AND deleted_at IS NULL",
            )?
            .query_row([id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .optional()?
        else {
            return Ok(false);
        };
        if !self.p.is_device() && owner != self.p.account_id {
            return Ok(false);
        }
        if !self.channel_visible(&channel)? {
            return Ok(false);
        }
        if self.cutoff(&channel)?.is_some_and(|t| at <= t) {
            return Ok(false);
        }
        if !self.audience(&owner, visibility.as_deref()) {
            return Ok(false);
        }
        // history from before the account joined (D-133)
        let sql = format!("SELECT {} FROM message m WHERE m.id = ?1", crate::access::item::history_sql("?2", "m"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![id, self.p.account_id], |r| r.get::<_, bool>(0))?)
    }
    fn cutoff(&mut self, channel: &str) -> Result<Option<i64>, DataError> {
        if let Some(cutoff) = self.cutoffs.get(channel) {
            return Ok(*cutoff);
        }
        let cutoff = self.conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM pref WHERE account_id=?1 AND device_id='' AND key='chat_hidden:'||?2 AND json_type(value) IN ('integer','real')",
            params![self.p.account_id,channel], |r| r.get(0)).optional()?;
        self.cutoffs.insert(channel.to_string(), cutoff);
        Ok(cutoff)
    }
    /// The view is immutable for one request. Parse each distinct stored audience once, keeping
    /// public and own-account answers separate so identical JSON cannot grant foreign asides.
    fn audience(&mut self, owner: &str, raw: Option<&str>) -> bool {
        let Some(raw) = raw else { return true };
        if let Some((public, own)) = self.audiences.get(raw) {
            return *public || (owner == self.p.account_id && *own);
        }
        let v = serde_json::from_str::<Value>(raw).ok();
        let public = v.as_ref().is_some_and(|v| v["mode"] == "all");
        let own = match v.as_ref().and_then(|v| v["mode"].as_str()) {
            Some("all" | "system_only") => true,
            Some("members") => v
                .as_ref()
                .and_then(|v| v["member_ids"].as_array())
                .is_some_and(|ids| ids.iter().filter_map(Value::as_str).any(|id| self.front.contains(id))),
            _ => false,
        };
        self.audiences.insert(raw.to_string(), (public, own));
        public || (owner == self.p.account_id && own)
    }
    /// The D-098 kept-chat rule alone, for a REST read that has already applied the channel's
    /// permissions: a chat kept to some members is visible only while one of them fronts. The same
    /// predicate [`CurrentView::channel_visible`] applies to the chain's root. A verdict is asked
    /// once per channel per request: a channel list or a page of thread replies would otherwise
    /// repeat the row and its parent's.
    pub fn kept_chat_visible(&mut self, channel: &str) -> Result<bool, DataError> {
        if let Some(ok) = self.kept.get(channel) {
            return Ok(*ok);
        }
        let ok = self.kept_chat_uncached(channel)?;
        self.kept.insert(channel.to_string(), ok);
        Ok(ok)
    }
    /// One ancestry walk (D-442, D-443; never a loop of its own): only a chain that reaches its
    /// root counts, and the kept-chat rule reads the root's `member_ids` alone, as core's `chat_at`
    /// does; a thread's own list counts only for being malformed. Whether a hop is archived (or a
    /// parent message soft-deleted, D-273) is the caller's own check, and the REST callers have
    /// already made it (`channel_space`, `readable()`, the channel list's SQL). Every hop's verdict
    /// is memoized, so a page of replies in sibling threads walks the shared part once.
    fn kept_chat_uncached(&mut self, channel: &str) -> Result<bool, DataError> {
        let crate::access::chain::WalkOutcome::Root { space_id, hops } =
            crate::access::chain::walk(self.conn, channel)?
        else {
            return Ok(false);
        };
        let Some(space_kind): Option<String> = self
            .conn
            .prepare_cached(
                // a NULL kind is an internal space: `''` fell through `kept_chat_rule`'s internal
                // and DM branches and read as open (D-097, D3 merge review 4)
                "SELECT coalesce(kind, 'internal') FROM space WHERE id=?1 AND deleted_at IS NULL",
            )?
            .query_row([&space_id], |r| r.get(0))
            .optional()?
        else {
            return Ok(false);
        };
        // root (last hop) down to the starting channel
        let mut ok = true;
        for (idx, step) in hops.iter().enumerate().rev() {
            if let Some(&cached) = self.kept.get(&step.channel.id) {
                ok = cached;
                continue;
            }
            if ok {
                // malformed stored membership is never unrestricted, on any hop
                let listed: Option<Vec<String>> = match step.channel.member_ids.as_deref() {
                    None => Some(Vec::new()),
                    Some(raw) => serde_json::from_str(raw).ok(),
                };
                ok = match listed {
                    None => false,
                    Some(_) if step.channel.deleted => false,
                    Some(listed) if idx + 1 == hops.len() => kept_chat_rule(
                        self.conn,
                        &self.p.account_id,
                        &step.channel.kind,
                        &space_kind,
                        &listed,
                        &self.front,
                    )?,
                    Some(_) => true,
                };
            }
            self.kept.insert(step.channel.id.clone(), ok);
        }
        Ok(ok)
    }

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
            crate::access::redact::message_author_cards(self.conn, &self.p.account_id, id)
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
    /// Validate channel/ancestor permissions once; SQLite filters message audiences before LIMIT.
    pub fn selection(&mut self) -> Result<(String, String, String), DataError> {
        if let Some(s) = &self.selection {
            return Ok(s.clone());
        }
        let mut st=self.conn.prepare_cached("SELECT c.id FROM channel c JOIN space s ON s.id=c.space_id WHERE c.deleted_at IS NULL AND c.archived_at IS NULL AND s.deleted_at IS NULL AND EXISTS(SELECT 1 FROM scope_access WHERE account_id=?1 AND scope='space:'||s.id)")?;
        let ids = st.query_map([&self.p.account_id], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        let mut allowed = Vec::new();
        for id in ids {
            if self.channel_visible(&id)? {
                allowed.push(id);
            }
        }
        let mut st=self.conn.prepare_cached("SELECT substr(key,13),CAST(value AS INTEGER) FROM pref WHERE account_id=?1 AND device_id='' AND substr(key,1,12)='chat_hidden:' AND json_type(value) IN ('integer','real')")?;
        let cutoffs = st
            .query_map([&self.p.account_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<HashMap<_, _>, _>>()?;
        let s = (json!(allowed).to_string(), json!(self.front).to_string(), json!(cutoffs).to_string());
        self.selection = Some(s.clone());
        Ok(s)
    }
    pub fn neighbor(&mut self, m: &Value, after: bool) -> Result<Option<Value>, DataError> {
        let anchor = m["id"].as_str().unwrap_or_default();
        let key = (anchor.to_string(), after);
        if let Some(id) = self.neighbors.get(&key).cloned() {
            return id.map(|id| self.card(&id)).transpose().map(Option::flatten);
        }
        let channel = m["channel_id"].as_str().unwrap_or_default();
        if !self.message(anchor)? {
            return Ok(None);
        }
        let cutoff = self.cutoff(channel)?;
        // Seek on message_channel_time rather than reading the entire channel for dense hits.
        // There is no candidate LIMIT: skip arbitrarily many hidden rows before taking one
        // visible neighbor. Channel/ancestor checks above and row guards match message_inner.
        let (op, direction) = if after { (">", "ASC") } else { ("<", "DESC") };
        let sql = format!(
            "SELECT m.id,m.account_id,m.visibility FROM message m
             WHERE m.channel_id=?1 AND (m.occurred_at,m.id){op}(?2,?3) AND m.deleted_at IS NULL
               AND (?4=0 OR m.account_id=?5) AND (?6 IS NULL OR m.occurred_at>?6) AND {history}
             ORDER BY m.occurred_at {direction},m.id {direction}",
            history = crate::access::item::history_sql("?5", "m"),
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let mut rows = st.query(params![
            channel,
            m["occurred_at"].as_i64().unwrap_or_default(),
            anchor,
            !self.p.is_device(),
            self.p.account_id,
            cutoff,
        ])?;
        let mut id = None;
        while let Some(row) = rows.next()? {
            let owner = row.get_ref(1)?.as_str().map_err(anyhow::Error::from)?;
            let visibility = row.get_ref(2)?.as_str_or_null().map_err(anyhow::Error::from)?;
            if self.audience(owner, visibility) {
                id = Some(row.get::<_, String>(0)?);
                break;
            }
        }
        // No visible row lies between these two anchors, so the reverse edge is also known.
        // This avoids scanning the same sparse interval twice for adjacent search hits.
        if let Some(id) = &id {
            self.neighbors.insert((id.clone(), !after), Some(anchor.to_string()));
        }
        self.neighbors.insert(key, id.clone());
        id.map(|id| self.card(&id)).transpose().map(Option::flatten)
    }
}

/// D-097/D-098: a channel whose `member_ids` name the reader's own members is a kept chat; only a
/// reader whose current front includes one of them may see it — in the system's own space or a DM
/// (in a shared space `member_ids` has no such effect, D-155). Search always uses the recorded
/// current front, regardless of the chat-list toggle.
fn kept_chat_rule(
    conn: &Connection,
    account: &str,
    kind: &str,
    space_kind: &str,
    listed: &[String],
    front: &HashSet<String>,
) -> rusqlite::Result<bool> {
    let internal_private = space_kind == "internal" && (kind == "member_dm" || !listed.is_empty());
    let own: Vec<String> = listed
        .iter()
        .filter(|id| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM member WHERE id=?1 AND account_id=?2)",
                params![id, account],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
        })
        .cloned()
        .collect();
    if !(internal_private || (space_kind == "dm" && !own.is_empty())) {
        return Ok(true);
    }
    let included = crate::access::identity::with_parts(conn, account, own)?;
    Ok(included.iter().any(|m| front.contains(m)))
}

/// Search's message filter, equivalent to [`CurrentView::message`] after its channel and ancestor
/// checks ([`CurrentView::selection`] supplies the channels). Whether a row is well formed (an
/// author, a known mode) is asked of `access::item::message_row_shape_sql`, as every reader does
/// (D-443; 1a review r4 high 2); the `CASE` below only answers who may see each known mode, keeping
/// malformed JSON fail-closed without evaluating `json_extract` on it, so a damaged row is never
/// found here while the rest of the server treats it as damaged. Context seeks use
/// [`CurrentView::neighbor`]; tests compare both paths, malformed stored audiences included.
pub fn message_sql(account: &str, channels: &str, front: &str, cutoffs: &str, token: &str) -> String {
    format!(
        r#"m.deleted_at IS NULL AND {shape} AND m.channel_id IN (SELECT value FROM json_each({channels}))
      AND ({token}=0 OR m.account_id={account})
      AND NOT EXISTS(SELECT 1 FROM json_each({cutoffs}) h WHERE h.key=m.channel_id AND m.occurred_at<=h.value)
      AND {history}
      AND CASE WHEN m.visibility IS NULL THEN 1 ELSE
        CASE json_extract(m.visibility,'$.mode') WHEN 'all' THEN 1
          WHEN 'system_only' THEN m.account_id={account}
          WHEN 'members' THEN CASE WHEN json_array_length({front})=0 THEN 0 ELSE
            m.account_id={account} AND json_type(m.visibility,'$.member_ids')='array'
            AND EXISTS(SELECT 1 FROM json_each(m.visibility,'$.member_ids') a WHERE a.type='text' AND a.value IN (SELECT value FROM json_each({front}))) END
          ELSE 0 END END"#,
        shape = crate::access::item::message_row_shape_sql("m"),
        history = crate::access::item::history_sql(account, "m"),
    )
}
