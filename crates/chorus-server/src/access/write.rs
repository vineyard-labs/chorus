//! `access::write` (`docs/ACCESS.md` §2, §4.1): may this write be accepted? [`judge`] is the one answer, asked by
//! `ingest` once an op's id is known to be new, and by the server for each entry it unpacks from a remap's plan
//! (`remap::plan`). It reads and never writes, and its clock is a parameter.
//!
//! | Part | Question |
//! | --- | --- |
//! | [`judge`] | The gates, in their order (§2.1), in both modes (§2.2) |
//! | [`owner`] | Whose are the entity, the scope and the ids the op names (G0, G5)? |
//! | [`rules`] | What may the author do in the chat it can see (G4 to G8)? |
//! | [`poll`] | May the author vote, nudge or close here (G4 to G8)? |
//! | [`denial`] | A refusal or a hold, and its class |
//! | [`target`] | May the author see, and so act on or refer to, what the op names (G2 to G4)? |

use chorus_core::op::{self, Op, Scope};
use chorus_core::restore;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::access::scope::{can_access, can_write};
use crate::accounts;
use crate::ingest::{SERVER_DEVICE, Session};
use crate::oplog;

// The parts are private: nothing outside this module can put a second judgement together from them.
mod denial;
mod owner;
mod poll;
mod rules;
mod target;

pub use denial::{Gate, LiveSite, RefusalClass, RefusalSite, StandingSite, WriteDenial};
pub(crate) use owner::stored_target;

/// A part asked on its own, by tests: what validation or an earlier gate refuses now is still in old history, and the
/// later rules must judge it. `access_choke_point` fails when anything else names this module.
pub mod for_tests {
    #[cfg(test)]
    pub(crate) use super::owner::foreign_reference;
    pub use super::poll::denied as poll_denied;
    pub use super::rules::write_decision;
    pub use super::target::related_write_refusal;
}

/// How a push is taken (`ACCESS.md` §2.2): live, or put back by a restore.
#[derive(Clone, Copy, Debug)]
pub struct Mode {
    /// Marked `restore: true`, and the restore window is open.
    pub(crate) restoring: bool,
    /// Restoring, and the op carries its original stamp, which is kept (SYNC §7.3): the replay mode.
    pub(crate) preserved: bool,
    /// Marked at all, also after the window closed: stored as `op.unproven` (D-544).
    pub(crate) flagged: bool,
    /// The op is the tombstone of a change that the server's own record says was deleted for good
    /// (`purge::on_record`), whatever was pushed.
    pub(crate) on_record: bool,
}

impl Mode {
    /// How `o` is taken when pushed now with `restore` set or not.
    pub fn of(conn: &Connection, o: &Op, now: i64, restore: bool) -> anyhow::Result<Mode> {
        let restoring = restore && crate::reconcile::open(conn, now)?;
        let preserved = restoring && o.account_id.is_some() && o.occurred_at.is_some();
        Ok(Mode { restoring, preserved, flagged: restore, on_record: false })
    }

    /// The tombstone of a change deleted for good is put back as a restore copy is, whoever sends it and when.
    pub(crate) const RECORDED: Mode = Mode { restoring: true, preserved: true, flagged: true, on_record: true };
}

/// Why `s` may not have `o` stored now, a refusal or a hold; `None`: it may. First what the device and its account
/// may do at all, then the op itself ([`gates`]).
///
/// D-167: a suspended account's devices read, export and sync down, but nothing they push is stored. The hold keeps
/// the op pending on an unmodified client, which sends it again, so an account suspended while a device was offline
/// finds every op still on the device when it is resumed (SYNC §6.3). Restore copies wait too.
///
/// Only a *device's* push is held. Server-made ops (`SERVER_DEVICE`, an API token's `token:<id>`) are the server
/// acting, often for another account or for the account a cross-account action lands in (a follow written into the
/// target's scope by `follows::ask`, an invite, a space membership change): refusing those made one account's action
/// on a suspended account answer 500, which told the caller the account was suspended (G1). Every REST handler that
/// writes for the caller already checks the caller's own suspension (`writing`/`writing_principal` in app/http.rs),
/// and an API token's pseudo-device comes only from those handlers; derived and background server ops must never be
/// refused.
///
/// ENCRYPTION §9.1 (D-487, D-503): a device below its sealed account's version gate writes nothing. Every push is
/// refused `upgrade_required` (never retried), plain spaces included, in a restore replay too: after a suspension's
/// hold, before any other rule (§4.9 "Algorithm checks" step 0) and before E3's `must_seal`. Server-made ops are
/// outside it. IDENTITY §11.2 (D-185): one below only its identity level may still push what
/// `accounts::below_level_may_push` says, and a restore replay passes (it puts back what was accepted once). The seal
/// gate is asked first: it wins when both are missing.
pub fn judge(conn: &Connection, s: &Session, o: &Op, mode: Mode, now: i64) -> anyhow::Result<Option<WriteDenial>> {
    if !s.by_server() && accounts::suspended(conn, &s.account_id)? {
        let text = "this account is suspended: it can read and export, not write";
        return Ok(WriteDenial::hold(false, "suspended", text, accounts::SUSPENDED_RETRY_MS));
    }
    let gate = gate_of(conn, s)?;
    match gate {
        accounts::Gate::Seal => {
            let site = StandingSite::SealGate;
            Ok(Some(WriteDenial::standing_with_code(site, "upgrade_required", gate.upgrade_text())))
        }
        // Below the level, "update first" is the only final no, whichever rule says it. A read mark can
        // name a message of this device that was refused just before: any other code would keep the mark
        // in Sync issues for good, where this one is sent again after the update, behind the message.
        accounts::Gate::Level if !mode.preserved => {
            if accounts::below_level_may_push(o, &s.device_id) {
                let answer = gates(conn, s, o, mode, now)?;
                if answer.as_ref().is_none_or(|d| d.retry_after_ms.is_some()) {
                    return Ok(answer);
                }
            }
            Ok(Some(update_first(gate)))
        }
        // Nothing that only held review understands is stored while it is off, a restore copy neither (Opus M4,
        // D-556), and no remap whose plan nothing would unpack (D-548). The device keeps the op, its place among
        // the restore copies too, and sends it again when a later Welcome lets it write (`relist_upgraded`).
        accounts::Gate::Level | accounts::Gate::Met => {
            if let Some(text) = crate::held::waits_for_held_review(conn, &s.account_id, o, mode.preserved)? {
                return Ok(Some(WriteDenial::not_on_this_server_yet(text)));
            }
            gates(conn, s, o, mode, now)
        }
    }
}

/// What a device below its account's identity level is told instead of any final no, also one that only storing the op
/// finds ([`judge`]); `None`: the device is not below it.
pub(crate) fn below_level(conn: &Connection, s: &Session, mode: Mode) -> anyhow::Result<Option<WriteDenial>> {
    let gate = gate_of(conn, s)?;
    Ok((gate == accounts::Gate::Level && !mode.preserved).then(|| update_first(gate)))
}

/// Whether an op that an import brings into `account` is about what another account has here: its entity, a payload id or
/// its speaker. An import is not judged: its ops were accepted on the server they come from.
pub(crate) fn imports_anothers(conn: &Connection, account: &str, o: &Op) -> anyhow::Result<bool> {
    Ok(owner::foreign_scope(conn, account, o, false)?.is_some()
        || owner::foreign_item(conn, account, o)?.is_some()
        || owner::foreign_reference(conn, account, o, true)?.is_some()
        || owner::foreign_speaker(conn, account, o)?.is_some())
}

fn gate_of(conn: &Connection, s: &Session) -> anyhow::Result<accounts::Gate> {
    if s.by_server() { Ok(accounts::Gate::Met) } else { accounts::gate_of(conn, &s.account_id, &s.caps) }
}

fn update_first(gate: accounts::Gate) -> WriteDenial {
    WriteDenial::live(LiveSite::LevelGate, "upgrade_required", gate.upgrade_text())
}

/// The op's shape, its gates and the rules that read stored state, in their order. A standing refusal is asked in both
/// modes; every other rule reads the mode, here or in [`WriteDenial::hold`] and [`WriteDenial::live_if`].
fn gates(conn: &Connection, s: &Session, o: &Op, mode: Mode, now: i64) -> anyhow::Result<Option<WriteDenial>> {
    let Mode { restoring, preserved, .. } = mode;
    let standing = |site: StandingSite, why: String| Ok(Some(WriteDenial::standing(site, why)));
    // History may retain an old shape only inside the bounded restore window (SYNC §7.3).
    // The wire flag alone must not let a fresh write bypass today's value rules.
    let checked = if restoring && (preserved || o.kind != "reltype.delete") {
        op::validate_restored(o)
    } else {
        op::validate_new(o)
    };
    if let Err(e) = checked {
        return Ok(Some(WriteDenial::standing_with_code(StandingSite::Validate, e.code(), e.to_string())));
    }
    // ENCRYPTION §4.8 (E2a): a key record's own shape, D-504's algorithm checks first (§4.9
    // "Algorithm checks", steps 1 to 3), before anything reads stored state. Both modes (G0).
    let key_record = match crate::keys::shape(o) {
        Ok(record) => record,
        Err(denial) => return Ok(Some(denial)),
    };
    if !preserved && let Some(why) = op::subject_mismatch(o) {
        let text = format!("invalid payload: {why}");
        return Ok(Some(WriteDenial::live(LiveSite::SubjectMismatch, "bad_request", text)));
    }
    let author = if preserved { o.account_id.clone().unwrap_or_default() } else { s.account_id.clone() };
    // speaking as someone else's member (impersonation): G0 reads it from the payload alone, so it
    // comes before G1's scope check (ACCESS.md §2.1, as the reference orders it)
    if let Some(why) = owner::foreign_speaker(conn, &author, o)? {
        return standing(StandingSite::ForeignSpeaker, why);
    }
    let allowed = Scope::parse(&o.scope).is_some()
        && can_write(conn, &author, &o.scope)?
        && can_access(conn, &s.account_id, &o.scope)?;
    if !allowed {
        return standing(StandingSite::ScopeWritable, format!("{} not writable", o.scope));
    }
    // A key record is a device of the owning account's, in its own scope: never the server's or a
    // token's (§4.8). The op's own device counts in a restore replay too (G1, both modes).
    let writer =
        if preserved { o.device_id.clone().unwrap_or_else(|| s.device_id.clone()) } else { s.device_id.clone() };
    if let Some(denial) = crate::keys::author(o, &author, &[s.device_id.as_str(), writer.as_str()]) {
        return Ok(Some(denial));
    }
    // D-003: a person's only member is their writing identity, never an archivable/deletable
    // system member. Check account kind even if this op arrives before the member projection.
    if !preserved
        && matches!(o.kind.as_str(), "member.archive" | "member.delete")
        && conn.query_row("SELECT kind = 'person' FROM account WHERE id = ?1", [&author], |r| r.get::<_, bool>(0))?
    {
        let text = "a person's self profile must stay active";
        return Ok(Some(WriteDenial::live(LiveSite::SelfMember, "forbidden", text)));
    }
    if let Some(why) = owner::foreign_front(conn, &author, o)? {
        return standing(StandingSite::FrontOwnership, why);
    }
    if let Some(denial) = server_only(s, o, mode) {
        return Ok(Some(denial));
    }
    // ACCESS.md §2.3: a hold-eligible write naming a message its author may not see, another
    // account's erased message or an id never seen gets one answer, before anything else reads the
    // target (`view`, asides, same space, authorship, state), so no text tells them apart. The
    // hold is live-only and `target_hold` reads the mode itself (§2.2), so a restore replay passes
    // through here.
    if let Some(denial) = target::target_hold(conn, &author, o, preserved)? {
        return Ok(Some(denial));
    }
    // Early channel reach (`view`, plus `send` on a referenced send) checked BEFORE the
    // related-write rule, so a caller without permission in the target chat cannot probe
    // `reply_to`/`forward_of_id` or aside existence/ownership inside a hidden channel.
    if !preserved && let Some(why) = target::pre_related_channel_denial(conn, &author, o)? {
        return Ok(Some(WriteDenial::live(LiveSite::PreRelatedChannel, "forbidden", why)));
    }
    if let Some(refusal) = target::related_write_refusal(conn, &author, o, preserved)? {
        // the typed answer reads §2.2's mode itself: a post hold passes a restore replay
        if let Some(denial) = target::related_refusal_denial(conn, &author, o, refusal, preserved)? {
            return Ok(Some(denial));
        }
    }
    // another scope's entity, or a payload naming another account's member, field or file
    if let Some(why) = owner::foreign_scope(conn, &author, o, preserved)? {
        return standing(StandingSite::ForeignScope, why);
    }
    if let Some(why) = owner::foreign_reference(conn, &author, o, preserved)? {
        return standing(StandingSite::ForeignReference, why);
    }
    // "Delete forever" of what the account doesn't have, and a restore copy of one; the rest of what it asks
    // is `ingest::admit_erase_group`'s, which knows the unit
    if let Some(denial) = crate::ingest::standing_refusal(conn, o, mode.flagged)? {
        return Ok(Some(denial));
    }
    if !preserved && crate::ingest::replaces_erased(conn, o)? {
        use chorus_core::identity::held::{ALREADY_ERASED, REPLACES_ERASED};
        return Ok(Some(WriteDenial::live(LiveSite::ReplacesErased, ALREADY_ERASED, REPLACES_ERASED)));
    }
    // A key record against what the server applied and registered (§4.8: references, `stale_key`,
    // `conflict`; G5, both modes). Plain fields only.
    if let Some(record) = &key_record {
        let push = chorus_core::keys::records::Push { account: &author, device: &writer, replay: preserved };
        if let Some(denial) = crate::keys::against(conn, record, push)? {
            return Ok(Some(denial));
        }
    }
    // a file someone else stored: the device holds the op until it has uploaded the bytes itself
    if !preserved && let Some(why) = owner::unproven_blob(conn, &author, o)? {
        return Ok(WriteDenial::hold(preserved, "blob_pending", why, 30_000));
    }
    // speaking as someone else's member (impersonation in a shared space); for space-scoped
    // `message.send`/`message.forward` on an existing projected space, `rules::write_decision`
    // enforces message ownership AFTER checking channel `view` so hidden channels never leak
    // message existence (D3 r8 / Opus 5).
    let defer_message_owner = o.scope.starts_with("space:")
        && matches!(o.kind.as_str(), "message.send" | "message.forward")
        && conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?
            .query_row([o.scope.strip_prefix("space:").unwrap_or_default()], |r| r.get::<_, bool>(0))?;
    if !preserved
        && !defer_message_owner
        && let Some(why) = owner::foreign_item(conn, &author, o)?
    {
        return Ok(Some(WriteDenial::live(LiveSite::ForeignItem, "forbidden", why)));
    }
    if !crate::profiles::relationship_write_allowed(conn, &author, o)? {
        return standing(StandingSite::RelationshipTarget, "relationship target unavailable".into());
    }
    // a handle another account or member already has (D-126)
    if let Some(why) = crate::handles::refused(conn, &author, o)? {
        return Ok(Some(WriteDenial::standing_with_code(StandingSite::HandleConflict, "conflict", why)));
    }
    // channel permissions, read-only, speaker policy, and early-edit holds (D-047, D-271)
    if !preserved && let Some(denial) = rules::write_decision(conn, &author, o, now)? {
        return Ok(Some(denial));
    }
    // ACCESS.md §2.2: a restore replay asks only G5's same-space and reference checks (the
    // reference's `eval_write_replay`); every reach rule, hold and G6-G8 above/below is skipped,
    // because the op was judged when first written and re-deciding it would lose it.
    if let Some(denial) = owner::replay_refusal(conn, &author, o, preserved)? {
        return Ok(Some(denial));
    }
    // slow mode (R22.7 default): on when the server receives it, not when it was written
    // slow mode (D-076): not refused, held: the device sends it again when the wait is over
    if !preserved && let Some((why, wait_ms)) = rules::slow_mode(conn, &author, o, now)? {
        return Ok(WriteDenial::hold(preserved, "slow_mode", why, wait_ms));
    }
    if preserved {
        return Ok(None);
    }
    if let Some(denial) = poll::denied(conn, &author, o, now)? {
        return Ok(Some(denial));
    }
    if o.kind.ends_with(".restore") {
        let id = o.entity().unwrap_or_default();
        if !restore::allowed(&o.kind, &o.scope, id, &author, oplog::for_entity(conn, id)?.iter()) {
            let text = "only the creator or deleting account may restore this item";
            return Ok(Some(WriteDenial::live(LiveSite::RestoreAllowed, "forbidden", text)));
        }
    }
    emoji_name_taken(conn, o)
}

/// The kinds and payloads that only the server writes. Refused before any target check, so a device can never probe
/// with one what a message or a follow id is; a restore may carry the server's own original back with it.
fn server_only(s: &Session, o: &Op, mode: Mode) -> Option<WriteDenial> {
    let standing = |site: StandingSite, why: String| Some(WriteDenial::standing(site, why));
    let server_authored =
        s.device_id == SERVER_DEVICE || (mode.preserved && o.device_id.as_deref() == Some(SERVER_DEVICE));
    // Poll totals are derived by the server from account-private votes (D-086); a device that
    // pushed one could publish made-up totals.
    if matches!(o.kind.as_str(), "message.poll_tally" | "post.poll_tally") && !server_authored {
        return standing(StandingSite::ServerOnlyTally, "poll totals are computed by the server".into());
    }
    // D-548: only the server unpacks a remap's plan and records what it did not make
    if o.kind == "remap.unpacked" && !server_authored {
        return standing(StandingSite::ServerOnlyMarker, "a remap's plan is unpacked by the server".into());
    }
    // IDENTITY §8.7: every device drops its copy of a change on this marker's word, so only an admitted
    // erase writes it, and the server's own record of one: any other restore copy is refused, and another
    // device's full copy gets in
    if op::is_held_erased(&o.payload) && !mode.on_record {
        return standing(StandingSite::ServerOnlyMarker, chorus_core::identity::held::MARKER_IS_THE_SERVERS.into());
    }
    // Follow requests and a follower's prefs are written by the server on the follower's behalf
    // (follows.rs); a client forging one could make someone else receive its switches.
    if matches!(o.kind.as_str(), "follow.request" | "follow.set_prefs") && !server_authored {
        return standing(StandingSite::ServerOnlyFollow, format!("{} goes through /api/v1/follows", o.kind));
    }
    None
}

/// Whether the custom emoji `o` names has a name that another live one holds (G8, live only). The SQL partial unique
/// index is the last line of defense: this answers before the op is inserted, so concurrent admin edits cannot abort
/// the ingest transaction. A restored emoji whose name a live one took meanwhile is stored under the first free
/// `name_2`, `name_3`, … and the server records the rename (D-485, `project::emoji_name_in_force`, `emoji_renamed`).
fn emoji_name_taken(conn: &Connection, o: &Op) -> anyhow::Result<Option<WriteDenial>> {
    if !matches!(o.kind.as_str(), "emoji.create" | "emoji.set" | "emoji.restore") {
        return Ok(None);
    }
    let id = o.entity().unwrap_or_default();
    let candidate = if let Some(name) = o.payload.get("name").and_then(Value::as_str) {
        Some(name.to_string())
    } else if o.kind == "emoji.restore" {
        conn.query_row("SELECT name FROM custom_emoji WHERE id = ?1", [id], |r| r.get(0)).optional()?
    } else {
        None
    };
    let Some(name) = candidate else { return Ok(None) };
    let mut stmt =
        conn.prepare_cached("SELECT id, name, deleted_at IS NOT NULL FROM custom_emoji WHERE name IS NOT NULL")?;
    let rows: Vec<(String, String, bool)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let free = chorus_core::emoji::name_available(&name, id, rows.iter().map(|r| (r.0.as_str(), r.1.as_str(), r.2)));
    Ok((!free)
        .then(|| WriteDenial::live(LiveSite::EmojiName, "conflict", format!("emoji name :{name}: is already in use"))))
}

/// The non-empty text under `key`.
fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}
