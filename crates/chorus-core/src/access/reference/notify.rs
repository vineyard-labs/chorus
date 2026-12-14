//! Notification payloads, export sets, and Q51 gone/back diffs (`docs/ACCESS.md` §3.1, §4.5).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::reference::{Action, Object, Subject, World, can};
use crate::identity::access::{self as id_access, Kept};
use crate::op::Op;

/// Access-derived parts of a notification payload (§3.1, §6.1 A.5).
///
/// Models access (`can(notify)`) only, never notification wants (F6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyPayload {
    pub kind: String,
    pub title: String,
    pub text: String,
    pub sender_name: String,
    /// The sender's avatar as this recipient may see it: the author account's own when the author
    /// withholds its member names in a shared space (D-133), else the first author member's. A
    /// member's avatar must never ride out under the system's name (1a review r4 high 5).
    #[serde(default)]
    pub sender_avatar: Option<String>,
    pub named_members: Vec<String>,
    pub reply_as: Option<String>,
}

/// Export contents owned by `account` regardless of channel access (§1.2, §4.5, D-453).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportSet {
    pub ops: BTreeSet<String>,
    pub messages: BTreeSet<String>,
    pub posts: BTreeSet<String>,
    pub blobs: BTreeSet<String>,
}

/// Build the access-derived notification payload if `recipient` passes `can(notify)` on `source`
/// at `now` (§3.1).
pub fn notify_payload(w: &World, recipient: &str, source: &Op, now: i64) -> Option<NotifyPayload> {
    let is_admin = w.accounts.get(recipient).is_some_and(|a| a.is_admin);
    let subj = Subject::owner(recipient, is_admin);
    let k = source.kind.as_str();

    if k == "poll.nudge" {
        return poll_nudge_payload(w, &subj, recipient, source, now);
    }
    if !matches!(k, "message.send" | "message.forward") {
        return None;
    }
    let mid = source.entity()?;
    if !can(w, &subj, Action::Notify, &Object::Message(mid.to_string()), now).is_allowed() {
        return None;
    }
    let msg = w.messages.get(mid)?;
    let cid = msg.channel_id.as_deref()?;
    let ch = w.channels.get(cid)?;
    let sid = ch.space_id.as_deref()?;
    let sp = w.spaces.get(sid)?;

    let author_ids: Vec<&str> = source
        .payload
        .get("authors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let hidden_names = sp.kind.as_deref() == Some("shared")
        && source.account_id.as_deref() != Some(recipient)
        && source.account_id.as_deref().is_some_and(|a| w.names_hidden(a, sid));
    let who = if hidden_names {
        source.account_id.as_deref().map(|a| w.account_shown_name(a)).unwrap_or_else(|| "Someone".into())
    } else {
        let names: Vec<String> =
            author_ids.iter().map(|id| w.member_shown_name(id).unwrap_or_else(|| "Someone".into())).collect();
        if names.is_empty() { "Someone".into() } else { names.join(" & ") }
    };
    let sender_avatar = if hidden_names {
        source.account_id.as_deref().and_then(|a| w.accounts.get(a)).and_then(|a| a.avatar_blob.clone())
    } else {
        author_ids.first().and_then(|id| w.members.get(*id)).and_then(|m| m.avatar_blob.clone())
    };

    let raw_text = source.payload.get("text").and_then(Value::as_str).unwrap_or("");
    let text_src = if k == "message.forward" && raw_text.trim().is_empty() { "Forwarded a message" } else { raw_text };
    let text: String = text_src.chars().take(280).collect();

    let base_title = match sp.kind.as_deref() {
        Some("dm") => {
            let peer = sp
                .members
                .iter()
                .find(|(a, r)| a.as_str() != recipient && r.is_present)
                .map(|(a, _)| w.account_shown_name(a))
                .or_else(|| source.account_id.as_deref().filter(|a| *a != recipient).map(|a| w.account_shown_name(a)))
                .unwrap_or_else(|| "Someone".into());
            if peer == who { who.clone() } else { format!("{who} · {peer}") }
        }
        Some("internal") if ch.kind.as_deref() == Some("member_dm") => who.clone(),
        Some("shared") => {
            let chan_count = w
                .channels
                .values()
                .filter(|c| c.space_id.as_deref() == Some(sid) && c.kind.as_deref() != Some("thread") && !c.deleted)
                .count();
            let c_name = ch.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let s_name = sp.name.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let is_general = c_name.is_none_or(|c| c.eq_ignore_ascii_case("general"));
            match (s_name, c_name) {
                (Some(s), _) if chan_count <= 1 && is_general => format!("{who} · {s}"),
                (Some(s), Some(c)) => format!("{who} · {s} #{c}"),
                (_, Some(c)) => format!("{who} · #{c}"),
                _ => who.clone(),
            }
        }
        _ => match ch.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => format!("{who} · #{c}"),
            None => who.clone(),
        },
    };

    let policy = chat_policy(w, recipient, cid, now);
    let (title, reply_as) = match policy.kept {
        Kept::Closed => return None,
        Kept::Open => (base_title, mentioned_reply_as(w, recipient, source, &author_ids, &policy, now)),
        Kept::Members(kept) => {
            let first_name = w.member_shown_name(kept.first()).unwrap_or_else(|| "Someone".into());
            let title = format!("{base_title} · for {first_name}");
            let reply_as = kept.as_slice().iter().find(|id| policy.speakers.allows(Some(id))).cloned();
            (title, reply_as)
        }
    };

    Some(NotifyPayload {
        kind: "message".into(),
        title,
        text,
        sender_name: who,
        sender_avatar,
        named_members: author_ids.into_iter().map(str::to_string).collect(),
        reply_as,
    })
}

fn poll_nudge_payload(w: &World, subj: &Subject, recipient: &str, source: &Op, now: i64) -> Option<NotifyPayload> {
    if source.account_id.as_deref() != Some(recipient) {
        return None;
    }
    let pid = source.entity()?;
    if !can(w, subj, Action::Notify, &Object::Poll(pid.to_string()), now).is_allowed() {
        return None;
    }
    let raw_ids: Vec<String> = source
        .payload
        .get("member_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let resolved_ids: Vec<String> = match w.identity_configs.get(recipient).map(|c| &c.lineage) {
        Some(l) if !l.remaps.is_empty() => crate::identity::lineage::resolve_current(l, &raw_ids, now),
        _ => raw_ids,
    };
    let kept = w.messages.get(pid).and_then(|m| m.channel_id.as_deref()).and_then(|cid| {
        match chat_policy(w, recipient, cid, now).kept {
            Kept::Closed => Some(None),
            Kept::Open => None,
            Kept::Members(ms) => Some(Some(ms)),
        }
    });
    let kept_list = match kept {
        Some(None) => return None,
        Some(Some(ms)) => Some(ms),
        None => None,
    };
    let named_ids: Vec<String> = resolved_ids
        .into_iter()
        .filter(|id| kept_list.as_ref().is_none_or(|ms| ms.as_slice().iter().any(|k| k == id)))
        .filter(|id| w.members.get(id).is_some_and(|m| m.account_id == recipient && !m.deleted))
        .collect();
    if named_ids.is_empty() {
        return None;
    }
    let names: Vec<String> =
        named_ids.iter().map(|id| w.member_shown_name(id).unwrap_or_else(|| "Someone".into())).collect();
    let whom = match names.as_slice() {
        [] => return None,
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, rest @ ..] => format!("{a} and {} others", rest.len()),
    };
    let by = source.payload.get("by_member_id").and_then(Value::as_str);
    let who = by.and_then(|m| w.member_shown_name(m)).unwrap_or_else(|| "Someone".into());
    // the nudger is the recipient's own account (`source.account_id == recipient` above), so no
    // member's card is hidden from them; the card is the nudging member's
    let sender_avatar = by.and_then(|m| w.members.get(m)).and_then(|m| m.avatar_blob.clone());
    let text = w.messages.get(pid).map(|m| m.text.clone()).unwrap_or_default().chars().take(120).collect();
    Some(NotifyPayload {
        kind: "poll_nudge".into(),
        title: format!("{who} nudged {whom}"),
        text,
        sender_name: who,
        sender_avatar,
        named_members: named_ids,
        reply_as: None,
    })
}

fn mentioned_reply_as(
    w: &World,
    recipient: &str,
    source: &Op,
    author_ids: &[&str],
    policy: &id_access::ChatPolicy,
    now: i64,
) -> Option<String> {
    let pref = w.prefs.get(&(recipient.to_string(), String::new(), "notify_chat".into()))?;
    if pref.value.get("reply_as_mentioned").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let lineage = w.identity_configs.get(recipient).map(|c| &c.lineage);
    let authors_resolved: Vec<String> = match lineage {
        Some(l) if !l.remaps.is_empty() => {
            let raw: Vec<String> = author_ids.iter().map(|s| (*s).to_string()).collect();
            crate::identity::lineage::resolve_current(l, &raw, now)
        }
        _ => author_ids.iter().map(|s| (*s).to_string()).collect(),
    };
    for m in source
        .payload
        .get("entities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| {
            e.get("type").and_then(Value::as_str) == Some("mention")
                && e.get("target_type").and_then(Value::as_str) == Some("member")
        })
        .filter_map(|e| e.get("target_id").and_then(Value::as_str))
    {
        if !w.members.get(m).is_some_and(|rec| rec.account_id == recipient) {
            continue;
        }
        let heirs: Vec<String> = match lineage {
            Some(l) if !l.remaps.is_empty() => crate::identity::lineage::resolve_current(l, &[m.to_string()], now),
            _ => vec![m.to_string()],
        };
        if let Some(heir) = heirs.into_iter().find(|h| !authors_resolved.contains(h) && policy.speakers.allows(Some(h)))
        {
            return Some(heir);
        }
    }
    None
}

fn chat_policy(w: &World, account: &str, channel: &str, now: i64) -> id_access::ChatPolicy {
    let Some(cfg) = w.identity_configs.get(account) else {
        return id_access::ChatPolicy { kept: Kept::Closed, speakers: id_access::Speakers::Closed };
    };
    let Some(res) = w.resolve_identity(account, now) else {
        return id_access::ChatPolicy { kept: Kept::Closed, speakers: id_access::Speakers::Closed };
    };
    let chats = w.chats_for(account);
    id_access::server_chat_policy(cfg, res.counted.value(), &chats, channel)
}

/// Account's own export bundle (§1.2, §4.5, D-453): own authored ops, messages, and posts
/// (regardless of current channel access) plus blobs uploaded or completely held by `account`.
pub fn export_set(w: &World, account: &str) -> ExportSet {
    let mut set = ExportSet::default();
    if !w.accounts.get(account).is_some_and(|a| a.exists) {
        return set;
    }
    for o in &w.ops {
        // Server-derived poll totals (D-086) never enter account exports. A purged op stays in its
        // author's log as a D-463 structural tombstone (structure, nothing said), so its author's
        // export keeps it like any other own op (1a review r3).
        if matches!(o.kind.as_str(), "message.poll_tally" | "post.poll_tally") {
            continue;
        }
        if o.account_id.as_deref() == Some(account) {
            set.ops.insert(o.id.clone());
        }
    }
    for (id, m) in &w.messages {
        if m.account_id.as_deref() == Some(account) {
            set.messages.insert(id.clone());
        }
    }
    for (id, p) in &w.posts {
        if p.account_id == account {
            set.posts.insert(id.clone());
        }
    }
    for (hash, blob) in &w.facts.blobs {
        if blob.complete && (blob.uploader == account || blob.holders.contains(account)) {
            set.blobs.insert(hash.clone());
        }
    }
    set
}

/// Q51 notices (`docs/ACCESS.md` §3.1, §4.5): channels (with subtrees) where `account` went from
/// `Receive` before (`w_before`) to not `Receive` after (`w_after`).
///
/// Only ever emits for channels `account` could receive just before (no oracle for never-seen chats).
pub fn gone(w_before: &World, w_after: &World, account: &str) -> Vec<(String, i64)> {
    let now_before = last_op_time(w_before);
    let now_after = last_op_time(w_after);
    let is_admin = w_before.accounts.get(account).is_some_and(|a| a.is_admin);
    let subj_before = Subject::owner(account, is_admin);
    let subj_after = Subject::owner(account, w_after.accounts.get(account).is_some_and(|a| a.is_admin));
    let since = w_after.ops.last().map(|o| w_after.received_at(o)).unwrap_or(now_after);

    let mut out = BTreeMap::new();
    for cid in w_before.channels.keys() {
        let could_before =
            can(w_before, &subj_before, Action::Receive, &Object::Channel(cid.clone()), now_before).is_allowed();
        if !could_before {
            continue;
        }
        let still_after =
            can(w_after, &subj_after, Action::Receive, &Object::Channel(cid.clone()), now_after).is_allowed();
        if !still_after {
            out.insert(cid.clone(), since);
        }
    }
    out.into_iter().collect()
}

fn last_op_time(w: &World) -> i64 {
    w.ops.last().map(|o| w.received_at(o)).unwrap_or(0)
}
