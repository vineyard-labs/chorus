//! Journal object rules (`docs/ACCESS.md` §2.13, D-101, D-115, D-127, D-129).

use std::collections::BTreeSet;

use serde_json::Value;

use crate::access::reference::{MemberRecord, World};

/// Audience modes evaluated identically to `posts::audience_sql` / `profiles::Viewer::allows` (§2.13).
pub fn audience_allows(w: &World, viewer: &str, owner: &str, audience: &Value) -> bool {
    if viewer == owner {
        return true;
    }
    let Some(mode) = audience.get("mode").and_then(Value::as_str) else {
        return false;
    };
    let follows = || {
        w.follows
            .values()
            .any(|f| f.follower_account_id == viewer && f.target_account_id == owner && f.status == "active")
    };
    let followed = || {
        w.follows
            .values()
            .any(|f| f.follower_account_id == owner && f.target_account_id == viewer && f.status == "active")
    };
    match mode {
        "server" => true,
        "following" => followed(),
        "friends" => follows() && followed(),
        "followers" => follows(),
        "buckets" => {
            if !follows() {
                return false;
            }
            let ids = audience.get("bucket_ids").and_then(Value::as_array).into_iter().flatten();
            for bid in ids.filter_map(Value::as_str) {
                if let Some(b) = w.buckets.get(bid)
                    && b.account_id == owner
                    && !b.deleted
                    && b.members.contains(viewer)
                {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// Whether `viewer` may read post `id` (D-127 quote chain + undeleted post + audience).
pub fn post_readable(w: &World, viewer: &str, id: &str) -> bool {
    let Some(p) = w.posts.get(id) else { return false };
    if p.deleted {
        return false;
    }
    if !audience_allows(w, viewer, &p.account_id, &p.visibility) {
        return false;
    }
    if p.account_id == viewer {
        return true;
    }
    // Quote borrows quoted post's audience unless same author; cycle safe via set.
    let mut seen = BTreeSet::from([id.to_string()]);
    if let Some(qid) = p.quote_post_id.as_deref()
        && seen.insert(qid.to_string())
        && let Some(qp) = w.posts.get(qid)
        && qp.account_id != p.account_id
    {
        return audience_allows(w, viewer, &qp.account_id, &qp.visibility);
    }
    true
}

pub fn member_profile_open(w: &World, viewer: &str, member: &MemberRecord) -> bool {
    !member.deleted && !member.archived && audience_allows(w, viewer, &member.account_id, &member.visibility)
}

pub fn member_profile_part(w: &World, viewer: &str, member: &MemberRecord, part: &str) -> bool {
    if !member_profile_open(w, viewer, member) {
        return false;
    }
    if viewer == member.account_id {
        return true;
    }
    let part_vis = member.field_visibility.get(part).filter(|v| !v.is_null()).unwrap_or(&member.visibility);
    audience_allows(w, viewer, &member.account_id, part_vis)
}
