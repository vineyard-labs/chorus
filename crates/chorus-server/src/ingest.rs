//! Accepting ops (docs/SYNC.md §6.3). Same semantics as `chorus_core::sync::MemServer::accept`,
//! which the convergence simulator verifies; keep the two in step.

use chorus_core::hlc::{Hlc, HlcClock};
use chorus_core::op::{self, Op, Scope};
use chorus_core::restore;
use chorus_core::sync::AckResult;
use chorus_core::time::{self, ClockSample, TimeSource};
use rusqlite::{Connection, OptionalExtension, params};

use crate::space_fronts::Cause;
use crate::{db, oplog, project};

mod erase;
#[cfg(test)]
pub(crate) use erase::tests::admitted as admitted_for_test;
pub(crate) use erase::{Admitted, Erase, admit_erase_group, admit_on_record};
pub use erase::{EraseGroup, InPush, MAX_ERASES, PushErases};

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

/// One accepted input and all server-derived operations stored in the same transaction.
/// Fan out the whole bundle only after commit; the pushing device also needs derived ops.
#[derive(Clone, Debug)]
pub struct Accepted {
    pub op: Op,
    pub derived: Vec<Op>,
}

impl std::ops::Deref for Accepted {
    type Target = Op;
    fn deref(&self) -> &Op {
        &self.op
    }
}

/// Who is pushing, and their connection's clock sample.
#[derive(Clone, Debug)]
pub struct Session {
    pub account_id: String,
    pub device_id: String,
    pub sample: ClockSample,
    /// What the device's core stated in its hello (`hello.caps`, ENCRYPTION §9.1). A device whose
    /// account needs more is below the version gate (`accounts::gate`): every push is refused
    /// `upgrade_required`, or every push but a few when only its identity level is missing
    /// (`accounts::below_level_may_push`).
    /// Server-made sessions (`SERVER_DEVICE`, a token) are outside the gate, as they are outside a
    /// suspension.
    pub caps: Vec<String>,
}

impl Session {
    fn by_server(&self) -> bool {
        self.device_id == SERVER_DEVICE || self.device_id.starts_with("token:")
    }
}

pub fn can_access(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<bool> {
    if scope == "server" {
        return Ok(true); // everyone reads the server scope (custom emoji)
    }
    Ok(conn
        .prepare_cached("SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = ?2")?
        .query_row(params![account, scope], |_| Ok(()))
        .optional()?
        .is_some())
}

fn can_write(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<bool> {
    if scope == "server" {
        let admin: bool = conn
            .query_row("SELECT is_admin FROM account WHERE id = ?1", [account], |r| r.get(0))
            .optional()?
            .unwrap_or(false);
        return Ok(admin);
    }
    can_access(conn, account, scope)
}

pub fn scopes_of(conn: &Connection, account: &str) -> anyhow::Result<Vec<String>> {
    let mut st = conn.prepare_cached("SELECT scope FROM scope_access WHERE account_id = ?1 ORDER BY scope")?;
    let mut v: Vec<String> = st.query_map([account], |r| r.get(0))?.collect::<Result<_, _>>()?;
    v.push("server".into());
    Ok(v)
}

/// Whether restore pushes keep their original authorship (reconcile.rs).
pub fn restore_open(conn: &Connection, now: i64) -> anyhow::Result<bool> {
    crate::reconcile::open(conn, now)
}

/// Accept one op inside the caller's transaction. Idempotent by id. Counted in the metrics by its
/// answer ([`Outcome`]).
pub fn accept(
    conn: &Connection,
    s: &Session,
    o: Op,
    now: i64,
    restore: bool,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    let (result, new) =
        accept_uncounted(conn, s, o, now, restore, InPush { erases: &PushErases::default(), unit: None })?;
    Outcome::of(&result, new.is_some()).count();
    Ok((result, new))
}

/// [`accept`] for an op of a push, without counting it: the answer of an op of a unit (D-547) is not final
/// yet, and is counted once after the unit is decided (Astra d547 r2). `push`: what the push and the whole unit
/// delete for good ([`admit_erase_group`]). The caller stores all of the unit or none of it.
pub fn accept_uncounted(
    conn: &Connection,
    s: &Session,
    o: Op,
    now: i64,
    restore: bool,
    push: InPush<'_>,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    accept_op(conn, s, o, now, restore, push)
}

/// How an op's final answer counts in the metrics (`chorus_ops_total`): each op once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Stored now.
    Accepted,
    /// Already stored: a success for the device.
    Duplicate,
    /// Refused for good: nothing stored, and not a hold.
    Rejected,
    /// Held for a later retry, by why (D-076, D-167).
    Held(String),
}

impl Outcome {
    /// The outcome of `result`; `stored`: this answer stored the op now.
    pub fn of(result: &AckResult, stored: bool) -> Outcome {
        match &result.error {
            _ if stored => Outcome::Accepted,
            // a `later` ack is a hold, not a refusal: counted separately and by why
            Some(e) if e.retry && e.retry_after_ms.is_some() => Outcome::Held(e.code.clone()),
            // Counting a refusal as a duplicate made the rejection counter miss every refusal the
            // server actually made (D1 review, finding 1).
            Some(_) => Outcome::Rejected,
            None => Outcome::Duplicate,
        }
    }

    /// Count it, once. Counters only go up.
    pub fn count(&self) {
        let m = crate::metrics::get();
        let one = |c: &std::sync::atomic::AtomicU64| c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match self {
            Outcome::Accepted => one(&m.ops_accepted),
            Outcome::Duplicate => one(&m.ops_duplicate),
            Outcome::Rejected => one(&m.ops_rejected),
            Outcome::Held(code) => {
                m.hold(code);
                0
            }
        };
    }
}

/// `ACCESS.md` §2.2's one place: a typed refusal or hold becomes the ack ingest returns. The hold
/// was already decided by `perms::WriteDenial::hold` (live only), so this only carries the wait.
fn denial_ack(o: &Op, denial: crate::perms::WriteDenial) -> AckResult {
    match denial.retry_after_ms {
        Some(wait) => AckResult::later(o.id.clone(), denial.code, denial.message, wait),
        None => AckResult::err(o.id.clone(), denial.code, denial.message, false),
    }
}

/// A refusal: the ack [`denial_ack`] builds, with nothing stored. Every refusal `accept` returns is
/// built here from a [`crate::perms::WriteDenial`] whose construction named its gate class, so the
/// §6.5 scan can fail on a bare `AckResult::err` on the write path (`ACCESS.md` §2.2).
fn refused(o: &Op, denial: crate::perms::WriteDenial) -> (AckResult, Option<Accepted>) {
    (denial_ack(o, denial), None)
}

/// The op is well formed and allowed, but the projection cannot apply it (a damaged stored row, a
/// constraint a stored shape violates). Not an access decision, so no gate class: the restore
/// report names the op and the error. §6.5 allows this one ack constructor by name.
fn unprocessable(o: &Op, e: &anyhow::Error) -> AckResult {
    AckResult::err(o.id.clone(), "unprocessable", format!("{} can't be applied: {e:#}", o.kind), false)
}

/// Whether ordinary sync would hand this device `existing`, asked as a pull asks it: the account
/// holds the stored op's scope ([`can_access`], `sync::pull_start` and `paged::stage`), then the
/// version gate and the per-op access answer ([`crate::access::read::receives`], `paged::visible`).
/// `receives` presumes the scope: alone it admits any account's private ops and a space's creation
/// (Astra d547 r3).
fn restore_copy_readable(conn: &Connection, s: &Session, existing: &Op) -> anyhow::Result<bool> {
    if !can_access(conn, &s.account_id, &existing.scope)? {
        return Ok(false);
    }
    let gated = matches!(crate::accounts::gate_of(conn, &s.account_id, &s.caps)?, crate::accounts::Gate::Seal);
    crate::access::read::receives(conn, crate::access::read::Reader { account: &s.account_id, gated }, existing)
}

fn accept_op(
    conn: &Connection,
    s: &Session,
    o: Op,
    now: i64,
    restore: bool,
    push: InPush<'_>,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    use crate::accounts::Gate;
    // A duplicate is answered with its stored stamp only to its own account (a server-made op to
    // the server), or to a restore copy of an op ordinary sync would hand this device
    // (`restore_copy_readable`): the scope is the account's, and the per-op reader decision admits
    // the op, as an aside or its thread narrows the scope (Astra d547 r2 H1, r3). The restore window has no say here: sync hands over that
    // stamp anyway, and a device back after it closed must settle its copies. It governs only what
    // is new (`restoring` below). Any other account's op is never told of (Astra d547 H1): the op is
    // judged as one whose id is free, and refused where it would be stored (`id_taken`), with what
    // `MemServer` answers.
    let mut id_taken = false;
    if let Some(existing) = oplog::by_id(conn, &o.id)? {
        let own = existing.account_id.as_deref() == Some(s.account_id.as_str());
        let by_server = s.by_server();
        if own || by_server || (restore && restore_copy_readable(conn, s, &existing)?) {
            return Ok((AckResult::ok(&existing), None));
        }
        id_taken = true;
    }
    // D-167: a suspended account's devices read, export and sync down, but nothing they push is
    // stored. `later` keeps the op pending on an unmodified client — it is held for
    // `SUSPENDED_RETRY_MS` and sent again, never rejected — so an account suspended while a
    // device was offline finds every op still on the device when it is resumed (SYNC §6.3).
    // A duplicate above is acknowledged first: the op is already stored, nothing is lost.
    //
    // Only a *device's* push is refused. Server-made ops (`SERVER_DEVICE`, an API token's
    // `token:<id>`) are the server acting, often for another account or for the account a
    // cross-account action lands in (a follow written into the target's scope by follows::ask,
    // an invite, a space membership change): refusing those made one account's action on a
    // suspended account answer 500, which told the caller the account was suspended (G1). Every
    // REST handler that writes for the caller already checks the caller's own suspension
    // (`writing`/`writing_principal` in app/http.rs), and an API token's pseudo-device comes only
    // from those handlers; derived and background server ops must never be refused.
    let by_server = s.by_server();
    if !by_server && crate::accounts::suspended(conn, &s.account_id)? {
        return Ok((
            AckResult::later(
                o.id,
                "suspended",
                "this account is suspended: it can read and export, not write".into(),
                crate::accounts::SUSPENDED_RETRY_MS,
            ),
            None,
        ));
    }
    // A change that was deleted for good after the backup this server was restored from (I2a2c step 9, IDENTITY
    // §8.7): whatever copy of it a device sends, and whenever, its tombstone is stored. That is judged as a restore
    // copy is, with the device's own stamp where it carries none.
    let mut o = o;
    let mut mode = Replay::of(conn, &o, now, restore)?;
    if !id_taken && crate::purge::as_recorded(conn, &s.account_id, &mut o)? {
        if !mode.preserved {
            stamp(&mut o, s, now);
        }
        mode = Replay { restoring: true, preserved: true, flagged: true, on_record: true };
    }
    // ENCRYPTION §9.1 (D-487, D-503): a device below its sealed account's version gate writes
    // nothing. Every push is refused `upgrade_required` (never retried), plain spaces included, in a
    // restore replay too: after the duplicate check and a suspension's hold, before any other rule
    // (§4.9 "Algorithm checks" step 0) and before E3's `must_seal`. Server-made ops are outside it.
    //
    // IDENTITY §11.2 (D-185): one below only its identity level may still push what
    // `accounts::below_level_may_push` says, and a restore replay passes (it puts back what was
    // accepted once). The seal gate is asked first: it wins when both are missing.
    //
    // History may retain an old shape only inside the bounded restore window (SYNC §7.3).
    // The wire flag alone must not let a fresh write bypass today's value rules.
    let preserved = mode.preserved;
    let gate = if by_server { Gate::Met } else { crate::accounts::gate_of(conn, &s.account_id, &s.caps)? };
    let text = gate.upgrade_text();
    match gate {
        Gate::Seal => {
            let site = crate::perms::StandingSite::SealGate;
            Ok(refused(&o, crate::perms::WriteDenial::standing_with_code(site, "upgrade_required", text)))
        }
        // Below the level, "update first" is the only final no, whichever rule says it. A read mark can
        // name a message of this device that was refused just before: any other code would keep the mark
        // in Sync issues for good, where this one is sent again after the update, behind the message.
        Gate::Level if !preserved => {
            if crate::accounts::below_level_may_push(&o, &s.device_id) {
                let answer = judge(conn, s, o.clone(), now, mode, id_taken, push)?;
                if answer.0.error.as_ref().is_none_or(|e| e.retry) {
                    return Ok(answer);
                }
            }
            let site = crate::perms::LiveSite::LevelGate;
            Ok(refused(&o, crate::perms::WriteDenial::live(site, "upgrade_required", text)))
        }
        // Opus M4: no live turn-on of held review while `CAP_IDENT3` is off, so an account can never
        // record an activation without its checkpoint before I2a2c backfills them; and no remap whose
        // plan nothing would unpack (D-548). The device keeps the op and sends it again when a later
        // Welcome lets it write (`relist_upgraded`).
        Gate::Level | Gate::Met => {
            if !preserved && let Some(text) = crate::held::waits_for_held_review(conn, &s.account_id, &o)? {
                let site = crate::perms::LiveSite::LevelGate;
                return Ok(refused(&o, crate::perms::WriteDenial::live(site, "upgrade_required", text)));
            }
            judge(conn, s, o, now, mode, id_taken, push)
        }
    }
}

/// How a push marked `restore: true` is taken.
#[derive(Clone, Copy, Debug)]
pub struct Replay {
    /// Marked, and the restore window is open.
    restoring: bool,
    /// Restoring, and the op carries its original stamp, which is kept (SYNC §7.3).
    preserved: bool,
    /// Marked at all, also after the window closed: stored as `op.unproven` (D-544).
    flagged: bool,
    /// The op is the tombstone of a change that the server's own record says was deleted for good
    /// (`purge::on_record`), whatever was pushed.
    on_record: bool,
}

impl Replay {
    /// How `o` is taken when pushed now with `restore` set or not.
    pub fn of(conn: &Connection, o: &Op, now: i64, restore: bool) -> anyhow::Result<Replay> {
        let restoring = restore && restore_open(conn, now)?;
        let preserved = restoring && o.account_id.is_some() && o.occurred_at.is_some();
        Ok(Replay { restoring, preserved, flagged: restore, on_record: false })
    }
}

/// Stamp `o` as this device's, received now; whether its time is suspect.
fn stamp(o: &mut Op, s: &Session, now: i64) -> bool {
    let t =
        time::OpTime { device_at: o.device_at, mono: o.mono, boot_id: o.boot_id.clone(), time_source: o.time_source };
    let c = time::correct(&t, &s.sample, now);
    o.occurred_at = Some(c.occurred_at);
    o.account_id = Some(s.account_id.clone());
    o.device_id = Some(s.device_id.clone());
    o.received_at = Some(now);
    c.suspect
}

/// Everything [`accept_op`] asks once the device itself may push: [`refusal_of`] (the op's shape
/// and its gates), whether a "Delete forever" may be taken ([`admit_erase_group`]; `push`: what the
/// op's push and unit delete), then storing it.
fn judge(
    conn: &Connection,
    s: &Session,
    mut o: Op,
    now: i64,
    mode: Replay,
    id_taken: bool,
    push: InPush<'_>,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    if let Some(ack) = refusal_of(conn, s, &o, now, mode)? {
        return Ok((ack, None));
    }
    if !s.by_server()
        && let Some(denial) = push.erases.pause_denial(conn, &o, mode.preserved)?
    {
        return Ok(refused(&o, denial));
    }
    let erase = match admit_erase_group(conn, &o, push, mode.flagged)? {
        Ok(erase) => erase,
        Err(denial) => return Ok(refused(&o, denial)),
    };
    let Replay { preserved, flagged, .. } = mode;
    let mut suspect = false;
    if !preserved {
        suspect = stamp(&mut o, s, now);
    } else {
        if o.device_id.is_none() {
            o.device_id = Some(s.device_id.clone());
        }
        if o.received_at.is_none() {
            o.received_at = Some(now);
        }
    }
    if id_taken {
        // every check passed, and another account's op has this id: nothing is stored
        return Ok((unprocessable(&o, &anyhow::anyhow!(chorus_core::sync::ID_UNUSABLE)), None));
    }
    // Storing and projecting run in a savepoint: an op the projection can't apply (a payload of a
    // shape `op::validate` let through) is refused on its own. Failing here would roll back the
    // whole pushed batch, and the device would resend it forever, its outbox stuck behind one op.
    let unproven = preserved || flagged;
    let stored = db::savepoint(conn, "accept_op", || {
        let derived = store_and_project(conn, &mut o, suspect, preserved, unproven, now)?;
        if let Erase::Admitted(change) = &erase {
            crate::purge::erase_never_applied_held_op(conn, change)?;
        }
        Ok(derived)
    });
    match stored {
        Ok(derived) => Ok((AckResult::ok(&o), Some(Accepted { op: o, derived }))),
        Err(e) if !is_transient(&e) => {
            tracing::warn!(op = %o.id, kind = %o.kind, error = %format!("{e:#}"), "ingest: op refused, the projection can't apply it");
            Ok((unprocessable(&o, &e), None))
        }
        Err(e) => Err(e),
    }
}

/// Everything [`judge`] refuses or holds before it stores an op, in its order: the op's shape, its
/// gates, and the rules that read stored state (`None` when the op may be stored). D-548: the
/// server's unpack of a remap's plan asks each entry the same, through this one function (D-443).
pub fn refusal_of(conn: &Connection, s: &Session, o: &Op, now: i64, mode: Replay) -> anyhow::Result<Option<AckResult>> {
    let Replay { restoring, preserved, .. } = mode;
    // a refusal here is only its ack: nothing was stored
    let refused = |o: &Op, denial: crate::perms::WriteDenial| Some(denial_ack(o, denial));
    let checked = if restoring && (preserved || o.kind != "reltype.delete") {
        op::validate_restored(o)
    } else {
        op::validate_new(o)
    };
    if let Err(e) = checked {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing_with_code(
                crate::perms::StandingSite::Validate,
                e.code(),
                e.to_string(),
            ),
        ));
    }
    // ENCRYPTION §4.8 (E2a): a key record's own shape, D-504's algorithm checks first (§4.9
    // "Algorithm checks", steps 1 to 3), before anything reads stored state. Both modes (G0).
    let key_record = match crate::keys::shape(o) {
        Ok(record) => record,
        Err(denial) => return Ok(refused(o, denial)),
    };
    if !preserved && let Some(why) = op::subject_mismatch(o) {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::live(
                crate::perms::LiveSite::SubjectMismatch,
                "bad_request",
                format!("invalid payload: {why}"),
            ),
        ));
    }
    let author = if preserved { o.account_id.clone().unwrap_or_default() } else { s.account_id.clone() };
    // speaking as someone else's member (impersonation): G0 reads it from the payload alone, so it
    // comes before G1's scope check (ACCESS.md §2.1, as the reference orders it)
    if let Some(why) = foreign_speaker(conn, &author, o)? {
        return Ok(refused(o, crate::perms::WriteDenial::standing(crate::perms::StandingSite::ForeignSpeaker, why)));
    }
    let allowed = Scope::parse(&o.scope).is_some()
        && can_write(conn, &author, &o.scope)?
        && can_access(conn, &s.account_id, &o.scope)?;
    if !allowed {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::ScopeWritable,
                format!("{} not writable", o.scope),
            ),
        ));
    }
    // A key record is a device of the owning account's, in its own scope: never the server's or a
    // token's (§4.8). The op's own device counts in a restore replay too (G1, both modes).
    let writer =
        if preserved { o.device_id.clone().unwrap_or_else(|| s.device_id.clone()) } else { s.device_id.clone() };
    if let Some(denial) = crate::keys::author(o, &author, &[s.device_id.as_str(), writer.as_str()]) {
        return Ok(refused(o, denial));
    }
    // D-003: a person's only member is their writing identity, never an archivable/deletable
    // system member. Check account kind even if this op arrives before the member projection.
    if !preserved
        && matches!(o.kind.as_str(), "member.archive" | "member.delete")
        && conn.query_row("SELECT kind = 'person' FROM account WHERE id = ?1", [&author], |r| r.get::<_, bool>(0))?
    {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::live(
                crate::perms::LiveSite::SelfMember,
                "forbidden",
                "a person's self profile must stay active",
            ),
        ));
    }
    if let Some(why) = crate::fronts::write_denied(conn, &author, o)? {
        return Ok(refused(o, crate::perms::WriteDenial::standing(crate::perms::StandingSite::FrontOwnership, why)));
    }
    // Poll totals are derived by the server from account-private votes (D-086); a device that
    // pushed one could publish made-up totals. Refused before any target check so a tally can
    // never probe a message's existence, visibility or erasure (round 6 finding 2). A restore may
    // carry the server's own original tally op back with it.
    let server_authored = s.device_id == SERVER_DEVICE || (preserved && o.device_id.as_deref() == Some(SERVER_DEVICE));
    if matches!(o.kind.as_str(), "message.poll_tally" | "post.poll_tally") && !server_authored {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::ServerOnlyTally,
                "poll totals are computed by the server",
            ),
        ));
    }
    // D-548: only the server unpacks a remap's plan and records what it did not make; a restore may
    // carry the server's own record back with it, as a tally
    if o.kind == "remap.unpacked" && !server_authored {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::ServerOnlyMarker,
                "a remap's plan is unpacked by the server",
            ),
        ));
    }
    // IDENTITY §8.7: every device drops its copy of a change on this marker's word, so only an admitted
    // erase writes it, and the server's own record of one: any other restore copy is refused, and another
    // device's full copy gets in
    if op::is_held_erased(&o.payload) && !mode.on_record {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::ServerOnlyMarker,
                chorus_core::identity::held::MARKER_IS_THE_SERVERS,
            ),
        ));
    }
    // Follow requests and a follower's prefs are written by the server on the follower's behalf
    // (follows.rs); a client forging one could make someone else receive its switches. Refused
    // before any target check so a device can never probe another account's follow ids.
    if matches!(o.kind.as_str(), "follow.request" | "follow.set_prefs") && !server_authored {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::ServerOnlyFollow,
                format!("{} goes through /api/v1/follows", o.kind),
            ),
        ));
    }
    // ACCESS.md §2.3: a hold-eligible write naming a message its author may not see, another
    // account's erased message or an id never seen gets one answer, before anything else reads the
    // target (`view`, asides, same space, authorship, state), so no text tells them apart. The
    // hold is live-only and `target_hold` reads the mode itself (§2.2), so a restore replay passes
    // through here.
    if let Some(denial) = crate::perms::target_hold(conn, &author, o, preserved)? {
        return Ok(Some(denial_ack(o, denial)));
    }
    // Early channel reach (`view`, plus `send` on a referenced send) checked BEFORE the
    // related-write rule, so a caller without permission in the target chat cannot probe
    // `reply_to`/`forward_of_id` or aside existence/ownership inside a hidden channel.
    if !preserved && let Some(why) = crate::perms::pre_related_channel_denial(conn, &author, o)? {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::live(crate::perms::LiveSite::PreRelatedChannel, "forbidden", why),
        ));
    }
    if let Some(refusal) = crate::visibility::related_write_refusal(conn, &author, o, preserved)? {
        // the typed answer reads §2.2's mode itself: a post hold passes a restore replay
        if let Some(denial) = crate::perms::related_refusal_denial(conn, &author, o, refusal, preserved)? {
            return Ok(Some(denial_ack(o, denial)));
        }
    }
    // another scope's entity, or a payload naming another account's member, field or file
    if let Some(why) = foreign_scope(conn, &author, o, preserved)? {
        return Ok(refused(o, crate::perms::WriteDenial::standing(crate::perms::StandingSite::ForeignScope, why)));
    }
    if let Some(why) = foreign_reference(conn, &author, o, preserved)? {
        return Ok(refused(o, crate::perms::WriteDenial::standing(crate::perms::StandingSite::ForeignReference, why)));
    }
    // "Delete forever" of what the account doesn't have, and a restore copy of one; the rest of what it asks
    // is `judge`'s ([`admit_erase_group`]), which knows the unit
    if let Some(denial) = erase::standing_refusal(conn, o, mode.flagged)? {
        return Ok(refused(o, denial));
    }
    if !preserved && erase::replaces_erased(conn, o)? {
        let (site, held) = (crate::perms::LiveSite::ReplacesErased, chorus_core::identity::held::REPLACES_ERASED);
        let code = chorus_core::identity::held::ALREADY_ERASED;
        return Ok(refused(o, crate::perms::WriteDenial::live(site, code, held)));
    }
    // A key record against what the server applied and registered (§4.8: references, `stale_key`,
    // `conflict`; G5, both modes). Plain fields only.
    if let Some(record) = &key_record {
        let push = chorus_core::keys::records::Push { account: &author, device: &writer, replay: preserved };
        if let Some(denial) = crate::keys::against(conn, record, push)? {
            return Ok(refused(o, denial));
        }
    }
    // a file someone else stored: the device holds the op until it has uploaded the bytes itself
    if !preserved && let Some(why) = unproven_blob(conn, &author, o)? {
        return Ok(Some(AckResult::later(o.id.clone(), "blob_pending", why, 30_000)));
    }
    // speaking as someone else's member (impersonation in a shared space); for space-scoped
    // `message.send`/`message.forward` on an existing projected space, `perms::write_decision`
    // enforces message ownership AFTER checking channel `view` so hidden channels never leak
    // message existence (D3 r8 / Opus 5).
    let defer_message_owner = o.scope.starts_with("space:")
        && matches!(o.kind.as_str(), "message.send" | "message.forward")
        && conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?
            .query_row([o.scope.strip_prefix("space:").unwrap_or_default()], |r| r.get::<_, bool>(0))?;
    if !preserved
        && !defer_message_owner
        && let Some(why) = foreign_item(conn, &author, o)?
    {
        return Ok(refused(o, crate::perms::WriteDenial::live(crate::perms::LiveSite::ForeignItem, "forbidden", why)));
    }
    if !crate::profiles::relationship_write_allowed(conn, &author, o)? {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing(
                crate::perms::StandingSite::RelationshipTarget,
                "relationship target unavailable",
            ),
        ));
    }
    // a handle another account or member already has (D-126)
    if let Some(why) = crate::handles::refused(conn, &author, o)? {
        return Ok(refused(
            o,
            crate::perms::WriteDenial::standing_with_code(crate::perms::StandingSite::HandleConflict, "conflict", why),
        ));
    }
    // channel permissions, read-only, speaker policy, and early-edit holds (perms.rs, D-047, D-271)
    if !preserved && let Some(denial) = crate::perms::write_decision_at(conn, &author, o, now)? {
        return Ok(Some(denial_ack(o, denial)));
    }
    // ACCESS.md §2.2: a restore replay asks only G5's same-space and reference checks (the
    // reference's `eval_write_replay`); every reach rule, hold and G6-G8 above/below is skipped,
    // because the op was judged when first written and re-deciding it would lose it.
    if let Some(denial) = crate::perms::replay_refusal(conn, &author, o, preserved)? {
        return Ok(Some(denial_ack(o, denial)));
    }
    // slow mode (perms.rs, R22.7 default): on when the server receives it, not when it was written
    // slow mode (D-076): not refused, held: the device sends it again when the wait is over
    if !preserved && let Some((why, wait_ms)) = crate::perms::slow_mode(conn, &author, o, now)? {
        return Ok(Some(AckResult::later(o.id.clone(), "slow_mode", why, wait_ms)));
    }
    // a vote must be one of the author's members, on a poll its account can read (D-081)
    if let Some((why, early)) = match crate::polls::vote_denied(conn, &author, o, now)? {
        None => crate::polls::close_denied(conn, &author, o)?,
        other => other,
    } {
        // §2.3: a poll the server hasn't seen yet holds live and passes a restore replay (§2.2);
        // every other poll refusal is this rule's (G6–G8), so a replay does not answer it either.
        if early {
            if let Some(denial) = crate::perms::WriteDenial::hold(preserved, crate::perms::UNKNOWN_PARENT, why, 30_000)
            {
                return Ok(Some(denial_ack(o, denial)));
            }
        } else if let Some(denial) =
            crate::perms::WriteDenial::live_if(preserved, crate::perms::LiveSite::PollVote, "forbidden", why)
        {
            return Ok(Some(denial_ack(o, denial)));
        }
    }
    // a nudge names our own members on an open poll, and not too often (D-136)
    if let Some(denial) = crate::polls::nudge_denied(conn, &author, o, now, preserved)? {
        return Ok(Some(denial_ack(o, denial)));
    }
    // Poll totals are derived by the server from account-private votes (D-086); a device that
    // pushed one could publish made-up totals.
    if !preserved && o.kind.ends_with(".restore") {
        let related = oplog::for_entity(conn, o.entity().unwrap_or_default())?;
        if !restore::allowed(&o.kind, &o.scope, o.entity().unwrap_or_default(), &author, related.iter()) {
            return Ok(refused(
                o,
                crate::perms::WriteDenial::live(
                    crate::perms::LiveSite::RestoreAllowed,
                    "forbidden",
                    "only the creator or deleting account may restore this item",
                ),
            ));
        }
    }
    // The SQL partial unique index is the last line of defense. Return a normal rejected ack
    // before inserting the op so concurrent admin edits cannot abort the ingest transaction.
    // `ACCESS.md` §2.2: this is G8, so a restore replay does not ask it. A restored emoji whose name
    // a live one took meanwhile is stored under the first free `name_2`, `name_3`, … and the server
    // records the rename (D-485, `project::emoji_name_in_force`, `emoji_renamed`).
    if !preserved && matches!(o.kind.as_str(), "emoji.create" | "emoji.set" | "emoji.restore") {
        let candidate = if let Some(name) = o.payload.get("name").and_then(serde_json::Value::as_str) {
            Some(name.to_string())
        } else if o.kind == "emoji.restore" {
            conn.query_row("SELECT name FROM custom_emoji WHERE id = ?1", [o.entity().unwrap_or_default()], |r| {
                r.get(0)
            })
            .optional()?
        } else {
            None
        };
        if let Some(name) = candidate {
            let mut stmt = conn
                .prepare_cached("SELECT id, name, deleted_at IS NOT NULL FROM custom_emoji WHERE name IS NOT NULL")?;
            let rows: Vec<(String, String, bool)> =
                stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
            if !chorus_core::emoji::name_available(
                &name,
                o.entity().unwrap_or_default(),
                rows.iter().map(|r| (r.0.as_str(), r.1.as_str(), r.2)),
            ) {
                return Ok(refused(
                    o,
                    crate::perms::WriteDenial::live(
                        crate::perms::LiveSite::EmojiName,
                        "conflict",
                        format!("emoji name :{name}: is already in use"),
                    ),
                ));
            }
        }
    }
    Ok(None)
}

/// Store and project an op a device pushed or the server wrote, then what follows from it: the plans
/// of remaps it makes apply (D-548) and poll totals. Returns the ops the server derived.
fn store_and_project(
    conn: &Connection,
    o: &mut Op,
    suspect: bool,
    preserved: bool,
    unproven: bool,
    now: i64,
) -> anyhow::Result<Vec<Op>> {
    let (mut derived, ledger) = store(conn, o, suspect, preserved, unproven, now)?;
    // After the op's own hooks, with the ledger it made, whatever its kind. A restore push never
    // unpacks: what it restores waits for a proven decision (D-544), and a live write asks again.
    if !unproven
        && let Some(ledger) = &ledger
        && let Some(account) = o.scope.strip_prefix("account:")
    {
        derived.extend(crate::remap::plan::after_ledger(conn, account, ledger, now)?);
    }
    if !preserved {
        derived.extend(crate::polls::after_op(conn, o, now)?);
    }
    Ok(derived)
}

/// Store one op the server unpacked from a remap's plan (`remap::plan`, which judged and stamped it) and
/// project its own rows, so that the next entry is judged after it. What a part changes as a whole (the
/// held ledger, the account's fronts, what followers and spaces see) is worked out once, by
/// [`close_unpacked`], which must follow in the same savepoint.
pub(crate) fn store_unpacked(conn: &Connection, o: &mut Op, now: i64) -> anyhow::Result<()> {
    if N_PASSES.with(std::cell::Cell::get) {
        return store(conn, o, false, false, false, now).map(drop);
    }
    o.seq = Some(oplog::insert(conn, o, false, false)?);
    project::after_insert_fronts_later(conn, o)
}

/// Store the record that closes an unpacked part, and do once what its ops ([`store_unpacked`]) left:
/// the ledger, folded over all of them by the record's own write; the account's fronts and what is
/// derived from them; the releases of relations; and what followers and spaces see. The answer is the
/// one [`store`] gives op by op (`unpack_one_pass_equals_n_passes`), at the cost of one history fold
/// instead of one for each switch.
///
/// Nobody is pinged about them: `activity::on_op` has nothing to say about these kinds, and is not asked.
/// Only a handover that waited for the next switch rings if, without the switches that are gone, it has
/// been delivered.
pub(crate) fn close_unpacked(conn: &Connection, ops: &[Op], record: &mut Op, now: i64) -> anyhow::Result<()> {
    if N_PASSES.with(std::cell::Cell::get) {
        return store(conn, record, false, false, false, now).map(drop);
    }
    let undone = ops.iter().filter(|o| o.kind.starts_with("front."));
    let undone: Vec<String> = undone.filter_map(|o| o.payload["target_op_id"].as_str()).map(str::to_string).collect();
    let fronts = !undone.is_empty();
    record.seq = Some(oplog::insert(conn, record, false, false)?);
    let shifted = crate::held::after_op(conn, record, false, fronts)?.shifted || fronts;
    project::after_insert_shifted(conn, record, shifted)?;
    crate::identity_release::on_ops(conn, ops.iter().chain([&*record]), now)?;
    let Some(account) = record.scope.strip_prefix("account:") else { return Ok(()) };
    if fronts {
        // Not a narrowing: with the switch that is current gone, who was there before is in front again.
        crate::notifier::on_undone(conn, account, undone.clone(), now)?;
        crate::space_fronts::on_change(conn, account, &Cause::undone(undone), now)?;
        crate::activity::handovers_after_front(conn, account, record, now)?;
    } else if shifted {
        crate::notifier::narrow_pending_and_shown(conn, account, now)?;
        crate::space_fronts::narrow_pending_and_shown(conn, account, now)?;
    }
    Ok(())
}

thread_local! {
    static N_PASSES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests only: store what this thread unpacks op by op through [`store`], as a pushed op is, to compare
/// the one pass with.
#[cfg(any(test, feature = "test-hooks"))]
pub fn unpack_op_by_op_for_test(on: bool) {
    N_PASSES.with(|c| c.set(on));
}

/// The op into the log, the held ledger, the projections and every hook of its kind. Returns the ops
/// derived on the way and the account's ledger, if the op moved one.
fn store(
    conn: &Connection,
    o: &mut Op,
    suspect: bool,
    preserved: bool,
    unproven: bool,
    now: i64,
) -> anyhow::Result<(Vec<Op>, Option<chorus_core::identity::held::Ledger>)> {
    // Opus M2 / Astra M6: while `CAP_IDENT3` is off (or this account has no active held checkpoint),
    // post-window `restore: true` keeps exact pre-I2a2a hook behavior (`preserved` only), while still
    // recording `op.unproven = 1`. When held review IS active, unproven pushes suppress reveal/ping/
    // own-switch/handover hooks (never skipping policy, state, or audience hooks) and run the
    // withdraw-only narrowing pass so recovered retracts/discards withdraw from followers & spaces.
    let acct_opt = o.scope.strip_prefix("account:");
    let held_active = match acct_opt {
        Some(account) => crate::held::has_checkpoint(conn, account)?,
        None => false,
    };
    let skip_presence_hooks = preserved || (unproven && held_active);
    // D-531: who this op itself puts in front, against who was there already
    let before = if !skip_presence_hooks
        && o.kind.starts_with("front.")
        && let Some(account) = acct_opt
    {
        Some(crate::notifier::Before::load(conn, account)?)
    } else {
        None
    };
    let before_ledger = if !skip_presence_hooks
        && ((o.kind == "front.review_resolve" && o.v == 2) || (o.kind == "front.change" && o.v == 2))
        && let Some(account) = acct_opt
    {
        crate::held::load_ledger(conn, account)?
    } else {
        None
    };
    let seq = oplog::insert_with_unproven(conn, o, suspect, preserved, unproven)?;
    o.seq = Some(seq);
    let crate::held::AfterOp { ledger: after_ledger, shifted } = crate::held::after_op(conn, o, unproven, false)?;
    project::take_emoji_renames();
    if !preserved {
        crate::identity_release::before_membership_change(conn, o)?;
    }
    project::after_insert_shifted(conn, o, shifted)?;
    // what an accepted root does beyond its projection: the account's pending Links (E2a)
    crate::keys::applied(conn, o)?;
    // D-485: a restored emoji whose name a live one holds was stored under the first free `name_2`;
    // the rename goes into the log as the server's own op, so every replica folds the same name
    let mut derived = Vec::new();
    for (id, name) in project::take_emoji_renames() {
        derived.push(emoji_renamed(conn, o, &id, &name, now)?);
    }
    let is_held_resolution = o.kind == "front.review_resolve" && o.v == 2;
    let is_replacement = o.kind == "front.change" && o.v == 2;
    let held_or_unselected = crate::held::is_op_held_or_unselected(after_ledger.as_ref(), o);
    // IDENTITY §8.5: released-cause list for `front.review_resolve` v2 and completing v2
    // replacements (never calling `Event::from_op` on `front.review_resolve`, and never firing
    // hooks for unselected replacements or ops held at ingest).
    if !skip_presence_hooks
        && (is_held_resolution || (is_replacement && !held_or_unselected))
        && let Some(account) = acct_opt
        && let Some(before) = &before
    {
        let causes = crate::held::released_causes(conn, account, &o.id, before_ledger.as_ref(), after_ledger.as_ref())?;
        if !causes.is_empty() {
            crate::notifier::on_released_causes(conn, account, &causes, before, now)?;
            crate::space_fronts::on_change(conn, account, &Cause::released(&causes), now)?;
            for cause in &causes {
                if (cause.front_id == account || cause.front_id.is_empty())
                    && let Some(target_op) = oplog::by_id(conn, &cause.target_op_id)?
                {
                    crate::activity::handovers_after_front(conn, account, &target_op, now)?;
                    crate::activity::on_op(conn, &target_op, now)?;
                }
            }
        } else {
            // Setting aside what had been let in takes it back as an undo does: who was there before is in
            // front again.
            let gone = crate::held::taken_back(conn, account, before_ledger.as_ref(), after_ledger.as_ref())?;
            if !gone.is_empty() {
                crate::notifier::on_undone(conn, account, gone.clone(), now)?;
            }
            // Opus H4: any other live resolution that removes an already-shown change releases
            // nothing, so withdraw what is gone without pinging (true no-ops stay silent).
            crate::notifier::on_narrowed_front(conn, account, before, now)?;
            crate::space_fronts::on_change(conn, account, &Cause::undone(gone), now)?;
        }
    } else if !skip_presence_hooks
        && !is_replacement
        && !held_or_unselected
        && o.kind.starts_with("front.")
        && let Some(account) = acct_opt
        && let Some(before) = &before
    {
        // follower notifications are queued from live ingest only (never from a rebuild or a restore)
        crate::notifier::on_front_op(conn, account, o, before, now)?;
        // handovers waiting for the next switch that this one delivers ring now (D-132)
        crate::activity::handovers_after_front(conn, account, o, now)?;
    } else if unproven
        && held_active
        && o.kind.starts_with("front.")
        && let Some(account) = acct_opt
    {
        // Astra H1 / Opus M1/M2: an unproven front/resolution op while held review is active never
        // reveals or pings, but MUST withdraw/narrow pending and shown follower/space views when it
        // restricts or retracts an existing switch.
        crate::notifier::narrow_pending_and_shown(conn, account, now)?;
        crate::space_fronts::narrow_pending_and_shown(conn, account, now)?;
    }
    // The op holds back or lets in earlier front ops and no hook above speaks for them (a remap
    // brought back, a restored turn-on): what no longer stands is withdrawn, and nothing new is told.
    if shifted
        && (!o.kind.starts_with("front.") || held_or_unselected)
        && let Some(account) = acct_opt
    {
        crate::notifier::narrow_pending_and_shown(conn, account, now)?;
        crate::space_fronts::narrow_pending_and_shown(conn, account, now)?;
    }
    // Policy, state, and follow-audience hooks ALWAYS run on non-preserved writes (Opus M2: even
    // on unproven post-window restores so a recovered longer delay still moves waiting reveals).
    if !preserved
        && crate::notifier::changes_policy(o)
        && let Some(account) = acct_opt
    {
        crate::notifier::on_policy_change(conn, account, now)?;
    }
    // the fronting status shared with spaces (D-133): its own reveals, like the follower view's
    if !skip_presence_hooks
        && !is_held_resolution
        && !is_replacement
        && !held_or_unselected
        && o.kind.starts_with("front.")
        && let Some(account) = acct_opt
    {
        crate::space_fronts::on_change(conn, account, &Cause::of(conn, account, o)?, now)?;
    } else if !preserved && let Some(account) = crate::space_fronts::affected(o) {
        crate::space_fronts::on_change(conn, &account, &Cause::default(), now)?;
    }
    // a member's state reaches followers only through a reveal of the front (D-138)
    if !preserved
        && crate::notifier::changes_state(o)
        && let Some(account) = acct_opt
    {
        crate::notifier::on_state_change(conn, account, now)?;
    }
    // a follow that starts or ends changes who the following account's `following` and `friends`
    // audiences reach, so the states its followers may see are worked out again (D-138)
    if !preserved
        && matches!(o.kind.as_str(), "follow.request" | "follow.accept" | "follow.end")
        && let Some(id) = o.entity()
    {
        let follower: Option<String> = conn
            .prepare_cached("SELECT follower_account_id FROM follow WHERE id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        if let Some(account) = follower {
            crate::notifier::on_audience_change(conn, &account, now)?;
        }
    }
    // Offline parents may arrive after the front operation. Retain the reference throughout,
    // but only schedule its reveal once the subject is known to belong to this account.
    if !skip_presence_hooks
        && matches!(o.kind.as_str(), "member.create" | "group.create" | "state.create")
        && let Some(account) = acct_opt
        && let Some(id) = o.entity()
    {
        let subject_type = o.kind.split_once('.').map(|(kind, _)| kind).unwrap_or_default();
        if crate::fronts::has_current_reference(conn, account, subject_type, id)? {
            crate::notifier::on_late_parent(conn, account, id, now)?;
            crate::space_fronts::on_change(conn, account, &Cause::default(), now)?;
        }
    }
    // what other accounts are shown of the relations waits for its own release (D-197, R2f2b)
    if !preserved {
        crate::identity_release::on_op(conn, o, now)?;
    }
    if !preserved
        && !(unproven && held_active && o.kind.starts_with("front."))
        && !is_held_resolution
        && !is_replacement
        && !held_or_unselected
    {
        crate::activity::on_op(conn, o, now)?;
    }
    Ok((derived, after_ledger))
}

/// A message or attachment belongs to the account that created it: another account can't
/// change an attachment's fields (alt text, spoiler) or send a second create for an existing id,
/// which would overwrite its text or file. (Moderation of messages goes through the channel
/// rules in `perms.rs`: delete, restore and pin.)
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
        // Reach before the scope mismatch, as `perms::foreign_space` does for `read.*` and
        // `channel.*` (round 7): a channel in another space the author may not see answers as an id
        // the log never saw, through the later `view` rule. Only a channel it can see is named as
        // being elsewhere; otherwise "in another space" tells it that channel exists
        // (`ACCESS.md` §2.3). A restore replay asks it raw (review r9 high 1).
        let Some(home) = crate::access::chain::channel_space(conn, id)? else { return Ok(None) };
        if home != o.scope.strip_prefix("space:").unwrap_or("")
            && !replay
            && crate::perms::channel_lacks_view(conn, author, &home, id)?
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

/// Payload keys that name a stored file (an export packs the files its ops name by these too).
pub const BLOB_KEYS: &[&str] = &["blob_hash", "thumb_blob_hash", "avatar_blob", "banner_blob"];

/// A file is named by its hash, and naming one is what lets an account read it back
/// (`blobs::can_read`: one's own attachments, avatars and banners). So an op may name a stored file
/// only if its author uploaded it, sent its bytes since (`blob_holder`), or can read it now (a
/// forward copies a readable file). A file the server doesn't have yet passes: its bytes are
/// still coming, and whoever sends them is its uploader.
fn unproven_blob(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    for key in BLOB_KEYS {
        let Some(hash) = o.payload.get(*key).and_then(serde_json::Value::as_str) else { continue };
        if !crate::blobs::may_name(conn, author, hash)? {
            return Ok(Some(format!("{key} names a file this account hasn't uploaded")));
        }
    }
    Ok(None)
}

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

/// A database failure that says nothing about the op (a full disk, I/O, a lock), or one that ended the
/// whole transaction, whatever it was: the batch fails and the device retries it later, rather than the
/// op being refused for good and what follows it committed piece by piece.
pub(crate) fn is_transient(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::*;
    db::transaction_is_over(e)
        || e.chain().any(|c| {
            matches!(
                c.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(f, _))
                    if matches!(f.code, DiskFull | SystemIoFailure | DatabaseBusy | DatabaseLocked | OutOfMemory
                        | ReadOnly | DatabaseCorrupt | NotADatabase | CannotOpen | FileLockingProtocolFailed)
            )
        })
}

/// The server's own HLC, persisted in `server_meta`.
fn server_hlc(conn: &Connection, now: i64) -> anyhow::Result<Hlc> {
    let last: Option<Hlc> = db::meta(conn, "hlc_last")?.and_then(|s| s.parse().ok());
    let mut clock = match last {
        Some(h) => HlcClock::resume(SERVER_NODE, h),
        None => HlcClock::new(SERVER_NODE),
    };
    let h = clock.tick(now as u64);
    db::set_meta(conn, "hlc_last", &h.to_string())?;
    Ok(h)
}

/// HLC node id used by server-authored ops.
pub const SERVER_NODE: u32 = 0xffff_fffe;
pub const SERVER_DEVICE: &str = "server";

/// Create and accept an op authored by the server on behalf of `account` (e.g. a new account's
/// internal space).
pub fn server_op(
    conn: &Connection,
    account: &str,
    kind: &str,
    scope: &str,
    entity: Option<&str>,
    payload: serde_json::Value,
    now: i64,
) -> anyhow::Result<Accepted> {
    match op_as(conn, account, SERVER_DEVICE, kind, scope, entity, payload, now, None)? {
        (_, Some(o)) => Ok(o),
        (r, None) => anyhow::bail!("server op {kind} rejected: {:?}", r.error),
    }
}

/// Create and accept an op made on the server for `account` as `device` — the server itself, or
/// an API token's pseudo-device (`token:<id>`, API.md §2.3). `user_time` is a typed time
/// (`TimeSource::User`), taken as-is. Rejections come back as the ack, like a pushed op.
#[allow(clippy::too_many_arguments)]
pub fn op_as(
    conn: &Connection,
    account: &str,
    device: &str,
    kind: &str,
    scope: &str,
    entity: Option<&str>,
    payload: serde_json::Value,
    now: i64,
    user_time: Option<i64>,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    let o = make_op(conn, kind, scope, entity, payload, now, user_time)?;
    let s = Session {
        caps: Vec::new(),
        account_id: account.into(),
        device_id: device.into(),
        sample: ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
    };
    accept(conn, &s, o, now, false)
}

#[allow(clippy::too_many_arguments)]
fn make_op(
    conn: &Connection,
    kind: &str,
    scope: &str,
    entity: Option<&str>,
    payload: serde_json::Value,
    now: i64,
    user_time: Option<i64>,
) -> anyhow::Result<Op> {
    let hlc = server_hlc(conn, now)?;
    Ok(Op {
        id: chorus_core::id::new_id(now as u64, rand::random()),
        kind: kind.into(),
        v: op::patch_version(kind, &payload),
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc,
        device_at: user_time.unwrap_or(now),
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: if user_time.is_some() { TimeSource::User } else { TimeSource::Auto },
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    })
}

/// D-485: the server's `emoji.set` recording the name the projection gave emoji `id` when `cause`
/// (a restore replay) brought it back under a name a live emoji holds. Attributed like the cause,
/// from the server's device; its clock is after every op on the emoji, so it wins the name field
/// on every replica (a restored op's clock is older than the live emoji's, or even ahead of now).
/// Derived, not judged: the name is free by construction and the cause was accepted.
fn emoji_renamed(conn: &Connection, cause: &Op, id: &str, name: &str, now: i64) -> anyhow::Result<Op> {
    let mut o = make_op(conn, "emoji.set", "server", Some(id), serde_json::json!({"name": name}), now, None)?;
    let latest = oplog::for_entity(conn, id)?.iter().map(|e| e.hlc).max();
    if let Some(latest) = latest.filter(|h| *h >= o.hlc) {
        let h = HlcClock::resume(SERVER_NODE, latest).tick(now as u64);
        db::set_meta(conn, "hlc_last", &h.to_string())?;
        o.hlc = h;
    }
    op::validate_new(&o)?;
    o.account_id = cause.account_id.clone();
    o.device_id = Some(SERVER_DEVICE.into());
    o.occurred_at = Some(now);
    o.received_at = Some(now);
    o.seq = Some(oplog::insert(conn, &o, false, false)?);
    project::after_insert(conn, &o)?;
    anyhow::ensure!(project::take_emoji_renames().is_empty(), "emoji {id}: the recorded name {name} is not free");
    Ok(o)
}

/// Counts computed from authoritative parent/vote rows only. No client path calls this.
/// Scope and attribution come from that parent, even if its author has since lost access.
#[allow(clippy::too_many_arguments)]
pub(crate) fn poll_tally(
    conn: &Connection,
    account: &str,
    kind: &str,
    scope: &str,
    entity: &str,
    payload: serde_json::Value,
    now: i64,
) -> anyhow::Result<Op> {
    anyhow::ensure!(matches!(kind, "message.poll_tally" | "post.poll_tally"));
    let mut o = make_op(conn, kind, scope, Some(entity), payload, now, None)?;
    op::validate_new(&o)?;
    o.account_id = Some(account.into());
    o.device_id = Some(SERVER_DEVICE.into());
    o.occurred_at = Some(now);
    o.received_at = Some(now);
    o.seq = Some(oplog::insert(conn, &o, false, false)?);
    project::after_insert(conn, &o)?;
    Ok(o)
}

#[cfg(test)]
mod relation_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn malformed_historical_groups_do_not_block_rebuild() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let now = 1_790_000_000_000;
        let acct = chorus_core::id::new_id(now as u64, [1; 10]);
        let scope = format!("account:{acct}");
        for (n, payload) in [
            json!({"ends":[{}]}),
            json!({"ends":[{"role":1,"kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}]}),
            json!({"certain":null}),
        ]
        .into_iter()
        .enumerate()
        {
            let row = chorus_core::id::new_id(now as u64, [n as u8 + 3; 10]);
            let mut o = make_op(&c, "relationship.set", &scope, Some(&row), payload, now + n as i64, None).unwrap();
            o.v = 2;
            o.account_id = Some(acct.clone());
            o.device_id = Some(SERVER_DEVICE.into());
            o.occurred_at = Some(now);
            o.received_at = Some(now);
            o.seq = Some(oplog::insert(&c, &o, false, false).unwrap());
            project::after_insert(&c, &o).unwrap();
        }
        project::rebuild(&mut c).unwrap();
        for table in ["relationship", "relation_end"] {
            assert_eq!(c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    #[test]
    fn groups_project_and_enforce_ownership_after_upgrade() {
        for upgrade in [false, true] {
            let mut c = crate::db::open_memory().unwrap();
            if upgrade {
                let previous = crate::db::MIGRATIONS[crate::db::MIGRATIONS.len() - 2].0;
                crate::db::migrate_to(&mut c, previous).unwrap();
                crate::db::set_meta(&c, "last_migration", previous).unwrap();
                c.execute("INSERT INTO relationship(id,account_id,note,created_at) VALUES ('old','a','keep',0)", [])
                    .unwrap();
            }
            crate::db::migrate(&mut c).unwrap();
            if upgrade {
                assert_eq!(
                    c.query_row("SELECT note,is_certain FROM relationship WHERE id='old'", [], |r| Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, bool>(1)?
                    )))
                    .unwrap(),
                    ("keep".into(), true)
                );
            }
            let now = 1_790_000_000_000;
            let id = |n| chorus_core::id::new_id(now as u64, [n; 10]);
            let acct = id(1);
            let scope = format!("account:{acct}");
            c.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [&acct]).unwrap();
            crate::access::scope::grant(&c, &acct, &scope).unwrap();
            let ty = id(2);
            let row = id(3);
            let put = |k: &str, r: &str, p, t| server_op(&c, &acct, k, &scope, Some(r), p, now + t).unwrap();
            put(
                "reltype.set",
                &ty,
                json!({"arity":"group","directional":false,"exclusive":false,"ends":{"peer":["member"]},"see":"both"}),
                1,
            );
            let ends =
                |n: u8| (4..4 + n).map(|i| json!({"kind":"member","role":"peer","id":id(i)})).collect::<Vec<_>>();
            put("relationship.set", &row, json!({"form":"v2","type_id":ty,"ends":ends(3),"certain":false}), 2);
            put("relationship.set", &row, json!({"ends":ends(2)}), 3);
            let read = || {
                c.query_row("SELECT count(*),max(idx) FROM relation_end", [], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })
                .unwrap()
            };
            assert_eq!(read(), (2, 1));
            assert!(
                !c.query_row("SELECT is_certain FROM relationship WHERE id=?1", [&row], |r| r.get::<_, bool>(0))
                    .unwrap()
            );
            let bad = |payload| {
                let op = make_op(&c, "relationship.set", &scope, Some(&row), payload, now + 4, None).unwrap();
                assert!(foreign_reference(&c, &acct, &op, false).unwrap().is_some());
            };
            bad(json!({"note":"v1"}));
            c.execute("INSERT INTO relationship_type(id,account_id) VALUES ('theirs','other')", []).unwrap();
            bad(json!({"form":"v2","type_id":"theirs"}));
            c.execute("INSERT INTO member(id,account_id,created_at) VALUES (?1,'other',0)", [id(6)]).unwrap();
            bad(json!({"ends":ends(3)}));
            for template in ["reltype:dual", "reltype:contains"] {
                let stable = chorus_core::identity::stable_id(&acct, template);
                assert!(server_op(&c, &acct, "reltype.delete", &scope, Some(&stable), json!({}), now + 5).is_err());
            }
            let check = |p, preserved| {
                let op = make_op(&c, "relationship.set", &scope, Some(&row), p, now + 6, None).unwrap();
                foreign_reference(&c, &acct, &op, preserved).unwrap()
            };
            assert!(check(json!({"note":"old"}), true).is_none());
            assert!(check(json!({"ends":ends(3)}), true).is_some(), "replay still checks ownership");
            put("relationship.set", &row, json!({"since_at":5,"until_at":10}), 7);
            assert!(check(json!({"until_at":4}), false).is_some());
            assert!(check(json!({"until_at":4}), true).is_none());
            for (n, directional) in [(10, false), (20, true)] {
                let ty = id(n);
                let row = id(n + 1);
                let (a, b) = if directional { ("from", "to") } else { ("peer", "peer") };
                let kinds =
                    if directional { json!({"from":["group"],"to":["group"]}) } else { json!({"peer":["group"]}) };
                put("reltype.set", &ty, json!({"name":"Neighbors","is_symmetric":!directional}), 10);
                put("reltype.set", &ty, json!({"arity":"pair","directional":directional,"ends":kinds}), 11);
                let payload = json!({"form":"v2","type_id":ty,"ends":[
                    {"role":a,"kind":"group","id":id(30)},{"role":b,"kind":"group","id":id(31)}]});
                let op = make_op(&c, "relationship.set", &scope, Some(&row), payload.clone(), now + 12, None).unwrap();
                assert!(foreign_reference(&c, &acct, &op, false).unwrap().is_none());
                put("relationship.set", &row, payload, 12);
                put("relationship.set", &row, json!({"form":"v2","note":"Nearby"}), 13);
                assert_eq!(
                    c.query_row("SELECT note FROM relationship WHERE id=?1 AND from_member_id IS NULL", [&row], |r| {
                        r.get::<_, String>(0)
                    })
                    .unwrap(),
                    "Nearby"
                );
            }
            assert!(check(json!({"since_at":null,"until_at":4}), false).is_none());
            put("reltype.set", &ty, json!({"ends":{"peer":["group"]}}), 8);
            assert!(check(json!({"until_at":9}), false).is_none());
            assert!(check(json!({"ends":ends(2)}), false).is_some());
            assert!(check(json!({"ends":ends(2)}), true).is_none());
            // a row of a custom type acts once the release enables ident4 (R2a2): devices below it
            // may no longer write here
            assert_eq!(
                c.query_row("SELECT needs FROM account WHERE id=?1", [&acct], |r| r.get::<_, String>(0)).unwrap(),
                "[\"ident4\"]"
            );
        }
    }
}

#[cfg(test)]
mod member_scope_tests {
    use super::*;
    use chorus_core::hlc::Hlc;
    use serde_json::json;

    const NOW: i64 = 1_790_000_000_000;
    const MEMBER_KINDS: [&str; 6] =
        ["member.create", "member.set", "member.archive", "member.unarchive", "member.delete", "member.restore"];

    type Row = (String, String, Option<String>, String);

    fn insert_op_row(c: &Connection, n: i64, scope: &str, kind: &str, entity: Option<&str>, status: &str) {
        c.execute(
            "INSERT INTO op(id, scope, kind, entity_id, payload, hlc, account_id, device_id,
                            occurred_at, device_at, tz_offset_min, received_at, status)
             VALUES (?1, ?2, ?3, ?4, '{}', ?5, 'acct', 'dev', ?6, ?6, 0, ?6, ?7)",
            params![format!("op-{n:08}"), scope, kind, entity, format!("hlc-{n:08}"), n, status],
        )
        .unwrap();
    }

    fn probe_op(entity: &str, scope: &str) -> Op {
        Op {
            id: chorus_core::id::new_id(NOW as u64, [9; 10]),
            kind: "member.set".into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(NOW as u64, 0, 1),
            device_at: NOW,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    fn add_row(rows: &mut Vec<Row>, scope: &str, kind: &str, entity: Option<&str>, status: &str) {
        rows.push((scope.to_string(), kind.to_string(), entity.map(str::to_string), status.to_string()));
    }

    fn prior_case(
        rows: &mut Vec<Row>,
        probes: &mut Vec<(String, String)>,
        entity: &str,
        sequence: &[(&str, &str, &str)],
        current_scopes: &[&str],
    ) {
        for (scope, kind, status) in sequence {
            add_row(rows, scope, kind, Some(entity), status);
        }
        for scope in current_scopes {
            probes.push((entity.to_string(), scope.to_string()));
        }
    }

    fn semantic_fixture() -> (Vec<Row>, Vec<(String, String)>) {
        let mut rows = Vec::new();
        let mut probes = Vec::new();
        for kind in MEMBER_KINDS {
            for status in ["applied", "rejected", "superseded"] {
                let entity = format!("kind:{kind}:{status}");
                add_row(&mut rows, "account:alice", kind, Some(&entity), status);
                for scope in ["account:alice", "account:bob", "space:s"] {
                    probes.push((entity.clone(), scope.to_string()));
                }
            }
        }
        for (scope, kind, status) in [
            ("account:z", "member.create", "applied"),
            ("account:a", "member.set", "applied"),
            ("space:s", "member.archive", "applied"),
            ("account:z", "member.unarchive", "rejected"),
            ("account:a", "member.delete", "superseded"),
            ("account:a", "member.restore", "applied"),
            ("account:m", "message.send", "applied"),
            ("account:z", "member.update", "applied"),
        ] {
            add_row(&mut rows, scope, kind, Some("mixed:all"), status);
        }
        for scope in ["account:a", "account:m", "account:z", "space:s", "space:t", "server", "account:unknown"] {
            probes.push(("mixed:all".to_string(), scope.to_string()));
        }
        for kind in [
            "message.send",
            "message.edit",
            "channel.set",
            "space.set",
            "account.set",
            "system.set",
            "group.set",
            "state.set",
            "bucket.set",
            "relationship.set",
            "reltype.set",
            "front.switch",
            "reaction.add",
            "read.mark",
            "member.update",
        ] {
            add_row(&mut rows, "account:bob", kind, Some("only:nonmember"), "applied");
        }
        for scope in ["account:alice", "account:bob", "space:s"] {
            probes.push(("only:nonmember".to_string(), scope.to_string()));
        }
        add_row(&mut rows, "account:bob", "member.set", None, "applied");
        for scope in ["account:alice", "account:bob"] {
            probes.push(("never:seen".to_string(), scope.to_string()));
        }
        prior_case(
            &mut rows,
            &mut probes,
            "order:set_before_create_same_scope",
            &[("account:alice", "member.set", "applied"), ("account:alice", "member.create", "applied")],
            &["account:alice", "account:bob"],
        );
        prior_case(
            &mut rows,
            &mut probes,
            "order:foreign_set_before_local_create",
            &[("account:bob", "member.set", "applied"), ("account:alice", "member.create", "applied")],
            &["account:alice", "account:bob"],
        );
        prior_case(
            &mut rows,
            &mut probes,
            "order:foreign_rejected_set_before_local_create",
            &[("account:bob", "member.set", "rejected"), ("account:alice", "member.create", "applied")],
            &["account:alice", "account:bob"],
        );
        prior_case(
            &mut rows,
            &mut probes,
            "order:foreign_applied_set_before_unwritten_create",
            &[("account:bob", "member.set", "applied")],
            &["account:alice", "account:bob"],
        );
        prior_case(
            &mut rows,
            &mut probes,
            "order:local_set_before_create_plus_foreign_nonmember",
            &[
                ("account:alice", "member.set", "applied"),
                ("account:alice", "member.create", "applied"),
                ("account:bob", "message.edit", "applied"),
            ],
            &["account:alice", "account:bob"],
        );
        prior_case(
            &mut rows,
            &mut probes,
            "order:other_scope_below_and_above_current",
            &[
                ("space:s", "member.set", "applied"),
                ("account:z", "member.set", "applied"),
                ("account:m", "member.create", "applied"),
            ],
            &["account:m", "account:z"],
        );
        (rows, probes)
    }

    fn expected_foreign(rows: &[Row], entity: &str, current_scope: &str) -> bool {
        rows.iter().any(|(scope, kind, row_entity, status)| {
            row_entity.as_deref() == Some(entity)
                && scope != current_scope
                && status == "applied"
                && MEMBER_KINDS.contains(&kind.as_str())
        })
    }

    #[test]
    fn member_foreign_scope_semantics_match_the_log_predicate() {
        let (rows, probes) = semantic_fixture();
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        for (n, (scope, kind, entity, status)) in rows.iter().enumerate() {
            insert_op_row(&c, n as i64 + 1, scope, kind, entity.as_deref(), status);
        }
        for (entity, scope) in &probes {
            let want = expected_foreign(&rows, entity, scope);
            let expected = want.then(|| {
                let whose =
                    if scope.starts_with("space:") { "is in another space" } else { "belongs to another account" };
                format!("that member {whose}")
            });
            for replay in [false, true] {
                let got = foreign_scope(&c, "acct", &probe_op(entity, scope), replay).unwrap();
                assert_eq!(got, expected, "entity={entity} scope={scope} replay={replay}");
            }
        }
    }

    #[test]
    fn member_foreign_scope_sees_either_side_of_long_same_scope_history() {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let mut n = 0i64;
        for i in 0..300 {
            n += 1;
            let kind = if i == 0 { "member.create" } else { "member.set" };
            insert_op_row(&c, n, "account:m", kind, Some("history:local"), "applied");
            insert_op_row(&c, n + 1000, "account:m", kind, Some("history:below"), "applied");
            insert_op_row(&c, n + 2000, "account:m", kind, Some("history:above"), "applied");
        }
        insert_op_row(&c, 5000, "account:a", "member.set", Some("history:below"), "applied");
        insert_op_row(&c, 5001, "space:z", "member.set", Some("history:above"), "applied");
        assert_eq!(foreign_scope(&c, "acct", &probe_op("history:local", "account:m"), false).unwrap(), None);
        assert_eq!(
            foreign_scope(&c, "acct", &probe_op("history:below", "account:m"), false).unwrap().as_deref(),
            Some("that member belongs to another account")
        );
        assert_eq!(
            foreign_scope(&c, "acct", &probe_op("history:above", "account:m"), false).unwrap().as_deref(),
            Some("that member belongs to another account")
        );
    }

    #[test]
    fn member_foreign_scope_plan_uses_partial_covering_index_with_and_without_analyze() {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let mut n = 0i64;
        for i in 0..1000 {
            n += 1;
            let kind = if i == 0 { "member.create" } else { "member.set" };
            insert_op_row(&c, n, "account:alice", kind, Some("member:history"), "applied");
            for j in 0..4 {
                n += 1;
                insert_op_row(&c, n, "space:s", "message.send", Some(&format!("message:{i}:{j}")), "applied");
            }
        }
        let sql = foreign_scope_sql("member");
        let plan = |c: &Connection| -> Vec<String> {
            let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            st.query_map(params!["member:history", "account:alice"], |r| r.get::<_, String>(3))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        eprintln!("bundled SQLite {}", rusqlite::version());
        let assert_plan = |plan: Vec<String>, phase: &str| {
            let joined = plan.join(" | ");
            let covering =
                plan.iter().filter(|step| step.contains("SEARCH op USING COVERING INDEX op_member_scope")).count();
            assert_eq!(
                covering, 2,
                "{phase}: both ordered range branches must use the partial covering index: {joined}"
            );
            assert!(joined.contains("(entity_id=? AND scope<?)"), "{phase}: lower range missing: {joined}");
            assert!(joined.contains("(entity_id=? AND scope>?)"), "{phase}: upper range missing: {joined}");
            assert!(
                !joined.contains("op_entity") && !joined.contains("op_kind"),
                "{phase}: fallback index used: {joined}"
            );
        };
        assert_plan(plan(&c), "before ANALYZE");
        c.execute_batch("ANALYZE").unwrap();
        let stats: Option<String> = c
            .query_row("SELECT stat FROM sqlite_stat1 WHERE tbl = 'op' AND idx = 'op_member_scope'", [], |r| r.get(0))
            .optional()
            .unwrap();
        assert!(stats.is_some(), "ANALYZE must collect statistics for the member index");
        assert_plan(plan(&c), "after ANALYZE");
    }

    #[test]
    fn member_scope_index_matches_catalogue_and_generated_query() {
        let catalogue: Vec<&str> =
            op::CATALOGUE.iter().filter(|spec| op::home_table(spec) == Some("member")).map(|spec| spec.kind).collect();
        assert_eq!(catalogue, MEMBER_KINDS, "the index must cover exactly the member-writing kinds");
        let list = kinds_writing("member");
        let expected_list = MEMBER_KINDS.iter().map(|kind| format!("'{kind}'")).collect::<Vec<_>>().join(", ");
        assert_eq!(list, expected_list, "member kinds must stay in catalogue order");
        let (_, migration_sql) = db::MIGRATIONS
            .iter()
            .find(|(name, _)| *name == "0046_member_scope")
            .expect("migration 0046_member_scope is registered");
        let normalized = migration_sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalized.contains(&format!(
                "ON op(entity_id, scope, status, kind) WHERE status = 'applied' AND kind IN ({list})"
            )),
            "migration 0046 index predicate or kind list drifted: {normalized}"
        );
        let member_sql = foreign_scope_sql("member");
        assert!(member_sql.contains("scope < ?2") && member_sql.contains("scope > ?2"), "{member_sql}");
        assert!(!member_sql.contains("scope <> ?2"), "{member_sql}");
        assert!(member_sql.contains(&format!("kind IN ({list})")), "{member_sql}");
        for table in ["channel", "message", "space", "account", "system"] {
            let sql = foreign_scope_sql(table);
            assert!(sql.contains("scope <> ?2"), "{table}: non-member query keeps its shape: {sql}");
            assert!(!sql.contains("UNION ALL"), "{table}: ordered ranges are member-only: {sql}");
            assert!(sql.contains(&format!("kind IN ({})", kinds_writing(table))), "{table}: {sql}");
        }
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let index_count: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND tbl_name = 'op' AND name = 'op_member_scope'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(index_count, 1, "migration 0046 creates the member scope index");
        let cols: Vec<String> = c
            .prepare("SELECT name FROM pragma_index_info('op_member_scope') ORDER BY seqno")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(cols, ["entity_id", "scope", "status", "kind"]);
    }
}
