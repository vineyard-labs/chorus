//! `access::blob` (`docs/ACCESS.md` §2.15 F2, §4.1): whether `account` may read or name a
//! stored blob. Eleven existential branches: uploader, complete holder, author avatar, profile
//! blob, message attachment (`find` via `CurrentView`), channel avatar (`find` via `CurrentView`),
//! custom emoji, own account avatar, follow-connected account avatar, shared-space co-member avatar,
//! own member/group/attachment, post attachment (`posts::readable_sql`), and revealed
//! `follower_front_view` member avatars.
//!
//! Formerly `blobs::{can_read, holds}`. Slice 1b moves `can_read` here as is; Slice 4 moves the
//! journal/profile branches into `access::journal`.

use rusqlite::{Connection, params};

use crate::api_data::{DataError, Principal};

/// Whether `account` sent all of a stored file's bytes after someone else uploaded it.
pub(crate) fn holds(conn: &Connection, hash: &str, account: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND is_complete")?
        .exists(params![hash, account])
}

/// Whether `account` may read (or name in an op) the blob `hash` uploaded by `uploader`.
pub fn can_read(conn: &Connection, account: &str, hash: &str, uploader: &str) -> Result<bool, DataError> {
    if account == uploader || holds(conn, hash, account)? {
        return Ok(true);
    }
    if crate::access::redact::author_avatar_visible(conn, account, hash)? {
        return Ok(true);
    }
    if crate::profiles::blob_visible(conn, account, hash)? {
        return Ok(true);
    }
    // A retained hash is not a grant after a private-chat/front/permission change.
    let principal = Principal::owner(account);
    let mut view = crate::access::read::CurrentView::new(conn, &principal)?;
    let mut st = conn.prepare_cached(
        "SELECT m.id FROM attachment a JOIN item_attachment ia ON ia.attachment_id=a.id
        AND ia.owner_type='message' JOIN message m ON m.id=ia.owner_id WHERE a.blob_hash=?1 OR a.thumb_blob_hash=?1",
    )?;
    let ids = st.query_map([hash], |r| r.get::<_, String>(0))?;
    for id in ids {
        if view.message(&id?)? {
            return Ok(true);
        }
    }
    let mut st = conn.prepare_cached("SELECT id FROM channel WHERE avatar_blob=?1")?;
    let ids = st.query_map([hash], |r| r.get::<_, String>(0))?;
    for id in ids {
        if view.channel_visible(&id?)? {
            return Ok(true);
        }
    }
    Ok(conn.query_row(
        &format!(
            "SELECT EXISTS (
           SELECT 1 FROM custom_emoji e WHERE e.blob_hash = ?1
           UNION ALL SELECT 1 FROM account a WHERE a.avatar_blob = ?1 AND a.id = ?2
           UNION ALL SELECT 1 FROM account a JOIN follow f ON
             ((f.target_account_id = a.id AND f.follower_account_id = ?2 AND f.status = 'active')
              OR (f.follower_account_id = a.id AND f.target_account_id = ?2 AND f.status IN ('requested','active')))
             WHERE a.avatar_blob = ?1
           UNION ALL SELECT 1 FROM account a
             JOIN space_member sm1 ON sm1.account_id = a.id AND sm1.is_present
             JOIN space_member sm2 ON sm2.space_id = sm1.space_id AND sm2.account_id = ?2 AND sm2.is_present
             WHERE a.avatar_blob = ?1
           UNION ALL SELECT 1 FROM member m WHERE (m.avatar_blob = ?1 OR m.banner_blob = ?1)
              AND m.account_id = ?2 AND m.deleted_at IS NULL
           UNION ALL SELECT 1 FROM member_group g WHERE g.avatar_blob = ?1 AND g.account_id = ?2 AND g.deleted_at IS NULL
           UNION ALL SELECT 1 FROM attachment a WHERE (a.blob_hash = ?1 OR a.thumb_blob_hash = ?1)
              AND a.account_id = ?2
           UNION ALL SELECT 1 FROM attachment a
              JOIN item_attachment ia ON ia.attachment_id = a.id AND ia.owner_type = 'post'
              JOIN post p ON p.id = ia.owner_id AND p.deleted_at IS NULL
              WHERE (a.blob_hash = ?1 OR a.thumb_blob_hash = ?1)
                AND {}
           UNION ALL SELECT 1 FROM member m
              -- Body's view or a granted front's (D-084; a revoked grant's row is deleted)
              JOIN follower_front_view fv ON fv.target_account_id = m.account_id AND fv.follower_account_id = ?2
              JOIN follow f ON f.target_account_id = m.account_id AND f.follower_account_id = ?2 AND f.status = 'active'
              WHERE m.avatar_blob = ?1 AND m.deleted_at IS NULL
                AND EXISTS (SELECT 1 FROM json_each(fv.entries) je
                    WHERE json_extract(je.value, '$.subject_type') = 'member'
                      AND json_extract(je.value, '$.subject_id') = m.id)
         )",
            crate::posts::readable_sql("?2")
        ),
        params![hash, account],
        |r| r.get(0),
    )?)
}
