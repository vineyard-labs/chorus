//! Blob & attachment reachability (`docs/ACCESS.md` §2.15 F2).
//!
//! A blob is readable through any of eleven paths (`blobs::can_read`), where chat message and
//! channel avatar paths check [`Action::Find`] and every other branch evaluates its object's rule.

use crate::access::reference::journal::{member_profile_open, member_profile_part, post_readable};
use crate::access::reference::{Action, Answer, Gate, Object, Subject, TraceStep, World, can};

/// F2: Eleven existential paths authorizing `subject` to read blob `hash` at `now`.
pub fn can_read_blob(w: &World, s: &Subject, hash: &str, now: i64) -> Answer {
    let mut trace = Vec::new();
    let Some(blob) = w.facts.blobs.get(hash) else {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: false,
            rule: "blob_exists".into(),
            detail: format!("unknown blob {hash}"),
        });
        return Answer::deny(Gate::BlobRule, "forbidden", "no such blob", true, trace);
    };
    let account = s.account.as_str();
    if blob.uploader == account || blob.holders.contains(account) {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "uploader_or_holder".into(),
            detail: format!("uploader={} holder={}", blob.uploader == account, blob.holders.contains(account)),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    if author_avatar_visible(w, s, hash, now) {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "author_avatar_visible".into(),
            detail: "avatar shared in a visible chat without member_names off".into(),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    if profile_blob_visible(w, account, hash) {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "profile_blob_visible".into(),
            detail: "avatar/banner on open profile".into(),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    // Path 4: message attachment via `find` (§2.15 F2)
    for (mid, atts) in &w.message_attachments {
        let links_blob = atts.iter().any(|aid| {
            w.attachments
                .get(aid)
                .is_some_and(|a| a.blob_hash.as_deref() == Some(hash) || a.thumb_blob_hash.as_deref() == Some(hash))
        });
        if links_blob && can(w, s, Action::Find, &Object::Message(mid.clone()), now).is_allowed() {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "message_attachment_find".into(),
                detail: format!("via visible message {mid}"),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    // Path 5: channel avatar via `find`
    for (cid, ch) in &w.channels {
        if ch.avatar_blob.as_deref() == Some(hash)
            && can(w, s, Action::Find, &Object::Channel(cid.clone()), now).is_allowed()
        {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "channel_avatar_find".into(),
                detail: format!("via visible channel {cid}"),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    // Path 6: custom emoji
    if w.emojis.values().any(|e| e.blob_hash.as_deref() == Some(hash)) {
        trace.push(TraceStep { gate: Gate::BlobRule, passed: true, rule: "custom_emoji".into(), detail: hash.into() });
        return Answer::allow(Gate::BlobRule, trace);
    }
    // Paths 7-9: account avatar (own, follow connection, shared space present co-member)
    for acc in w.accounts.values().filter(|a| a.exists && a.avatar_blob.as_deref() == Some(hash)) {
        if acc.id == account
            || follow_connected_for_avatar(w, account, &acc.id)
            || co_member_present(w, account, &acc.id)
        {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "account_avatar".into(),
                detail: format!("via account {}", acc.id),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    // Path 10a: own undeleted member/group avatar or banner, own attachment
    let own_member_or_group = w.members.values().any(|m| {
        m.account_id == account
            && !m.deleted
            && (m.avatar_blob.as_deref() == Some(hash) || m.banner_blob.as_deref() == Some(hash))
    }) || w
        .member_groups
        .values()
        .any(|g| g.account_id == account && !g.deleted && g.avatar_blob.as_deref() == Some(hash));
    let own_att = w.attachments.values().any(|a| {
        a.account_id.as_deref() == Some(account)
            && (a.blob_hash.as_deref() == Some(hash) || a.thumb_blob_hash.as_deref() == Some(hash))
    });
    if own_member_or_group || own_att {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "own_entity_blob".into(),
            detail: hash.into(),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    // Path 10b: post attachment
    for (pid, atts) in &w.post_attachments {
        let links = atts.iter().any(|aid| {
            w.attachments
                .get(aid)
                .is_some_and(|a| a.blob_hash.as_deref() == Some(hash) || a.thumb_blob_hash.as_deref() == Some(hash))
        });
        if links && post_readable(w, account, pid) {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "post_attachment".into(),
                detail: format!("via post {pid}"),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    // Path 11: revealed follower front view avatars
    let revealed = w.facts.follower_front_views.iter().any(|fv| {
        fv.follower_account_id == account
            && active_follow(w, account, &fv.target_account_id)
            && fv.member_ids.iter().any(|mid| {
                w.members.get(mid).is_some_and(|m| {
                    m.account_id == fv.target_account_id && !m.deleted && m.avatar_blob.as_deref() == Some(hash)
                })
            })
    });
    if revealed {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "follower_front_view".into(),
            detail: hash.into(),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    trace.push(TraceStep {
        gate: Gate::BlobRule,
        passed: false,
        rule: "blob_denied".into(),
        detail: format!("{account} cannot reach blob {hash}"),
    });
    Answer::deny(Gate::BlobRule, "forbidden", "no such blob", true, trace)
}

pub(crate) fn can_read_attachment(w: &World, s: &Subject, att_id: &str, action: Action, now: i64) -> Answer {
    let mut trace = Vec::new();
    let Some(att) = w.attachments.get(att_id) else {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: false,
            rule: "attachment_exists".into(),
            detail: format!("unknown attachment {att_id}"),
        });
        return Answer::deny(Gate::BlobRule, "forbidden", "no such attachment", true, trace);
    };
    if att.account_id.as_deref() == Some(s.account.as_str()) {
        trace.push(TraceStep {
            gate: Gate::BlobRule,
            passed: true,
            rule: "own_attachment".into(),
            detail: att_id.into(),
        });
        return Answer::allow(Gate::BlobRule, trace);
    }
    let msg_action = if matches!(action, Action::Find | Action::Fetch | Action::Exist | Action::Receive) {
        action
    } else {
        Action::Find
    };
    for (mid, atts) in &w.message_attachments {
        if atts.iter().any(|id| id == att_id) && can(w, s, msg_action, &Object::Message(mid.clone()), now).is_allowed()
        {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "via_message".into(),
                detail: format!("via {mid}"),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    for (pid, atts) in &w.post_attachments {
        if atts.iter().any(|id| id == att_id) && post_readable(w, &s.account, pid) {
            trace.push(TraceStep {
                gate: Gate::BlobRule,
                passed: true,
                rule: "via_post".into(),
                detail: format!("via {pid}"),
            });
            return Answer::allow(Gate::BlobRule, trace);
        }
    }
    trace.push(TraceStep {
        gate: Gate::BlobRule,
        passed: false,
        rule: "attachment_denied".into(),
        detail: format!("{} cannot access attachment {att_id}", s.account),
    });
    Answer::deny(Gate::BlobRule, "forbidden", "no such attachment", true, trace)
}

/// Server `blobs::may_name` check (§2.4 G0): unproven if stored on server by someone else and not
/// uploaded/held/readable by author.
pub(crate) fn may_name_blob(w: &World, author: &str, hash: &str, now: i64) -> bool {
    let Some(_) = w.facts.blobs.get(hash) else { return true };
    let subj = Subject::owner(author, w.accounts.get(author).is_some_and(|a| a.is_admin));
    can_read_blob(w, &subj, hash, now).is_allowed()
}

fn active_follow(w: &World, follower: &str, target: &str) -> bool {
    w.follows
        .values()
        .any(|f| f.follower_account_id == follower && f.target_account_id == target && f.status == "active")
}

fn follow_connected_for_avatar(w: &World, viewer: &str, owner: &str) -> bool {
    w.follows.values().any(|f| {
        (f.target_account_id == owner && f.follower_account_id == viewer && f.status == "active")
            || (f.follower_account_id == owner
                && f.target_account_id == viewer
                && matches!(f.status.as_str(), "requested" | "active"))
    })
}

fn co_member_present(w: &World, viewer: &str, owner: &str) -> bool {
    w.spaces.values().any(|sp| {
        sp.members.get(viewer).is_some_and(|m| m.is_present) && sp.members.get(owner).is_some_and(|m| m.is_present)
    })
}

fn profile_blob_visible(w: &World, viewer: &str, hash: &str) -> bool {
    w.members.values().any(|m| {
        m.account_id != viewer
            && !m.deleted
            && !m.archived
            && member_profile_open(w, viewer, m)
            && (m.avatar_blob.as_deref() == Some(hash)
                || (m.banner_blob.as_deref() == Some(hash) && member_profile_part(w, viewer, m, "banner")))
    })
}

fn author_avatar_visible(w: &World, s: &Subject, hash: &str, now: i64) -> bool {
    let viewer = s.account.as_str();
    let matching_members: Vec<&crate::access::reference::MemberRecord> = w
        .members
        .values()
        .filter(|m| !m.deleted && m.account_id != viewer && m.avatar_blob.as_deref() == Some(hash))
        .collect();
    if matching_members.is_empty() {
        return false;
    }
    for m in matching_members {
        // Co-member of an undeleted shared/dm space who didn't hide names
        for (sid, sp) in &w.spaces {
            if sp.deleted || sp.kind.as_deref() == Some("internal") {
                continue;
            }
            if !can(w, s, Action::Exist, &Object::Space(sid.clone()), now).is_allowed() {
                continue;
            }
            let viewer_present = sp.members.get(viewer).is_some_and(|r| r.is_present);
            let owner_present = sp.members.get(&m.account_id).is_some_and(|r| r.is_present);
            let names_hidden = w.names_hidden(&m.account_id, sid);
            if owner_present && !names_hidden {
                if viewer_present {
                    return true;
                }
                // If guest, author must have authored a message visible to guest or been kept
                let authored_visible = w.messages.values().any(|msg| {
                    msg.account_id.as_deref() == Some(&m.account_id)
                        && msg.attribution.iter().flatten().any(|id| id == &m.id)
                        && msg
                            .channel_id
                            .as_deref()
                            .is_some_and(|cid| w.channels.get(cid).is_some_and(|c| c.space_id.as_deref() == Some(sid)))
                        && can(w, s, Action::Find, &Object::Message(msg.id.clone()), now).is_allowed()
                });
                if authored_visible {
                    return true;
                }
            }
        }
    }
    false
}
