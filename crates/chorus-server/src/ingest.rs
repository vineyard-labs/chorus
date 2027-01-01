//! Accepting ops (docs/SYNC.md §6.3). Same semantics as `chorus_core::sync::MemServer::accept`,
//! which the convergence simulator verifies; keep the two in step.

use chorus_core::hlc::{Hlc, HlcClock};
use chorus_core::op::{self, Op};
use chorus_core::sync::AckResult;
use chorus_core::time::{self, ClockSample, TimeSource};
use rusqlite::{Connection, OptionalExtension};

use crate::access::scope::can_access;
use crate::access::write::{self, Mode};
use crate::space_fronts::Cause;
use crate::{db, oplog, project};

mod erase;
#[cfg(test)]
pub(crate) use erase::tests::admitted as admitted_for_test;
pub(crate) use erase::{Admitted, Erase, admit_erase_group, admit_on_record, replaces_erased, standing_refusal};
pub use erase::{EraseGroup, InPush, MAX_ERASES, PushErases};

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
    pub(crate) fn by_server(&self) -> bool {
        self.device_id == SERVER_DEVICE || self.device_id.starts_with("token:")
    }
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
/// was already decided by `WriteDenial::hold` (live only), so this only carries the wait.
fn denial_ack(o: &Op, denial: write::WriteDenial) -> AckResult {
    match denial.retry_after_ms {
        Some(wait) => AckResult::later(o.id.clone(), denial.code, denial.message, wait),
        None => AckResult::err(o.id.clone(), denial.code, denial.message, false),
    }
}

/// A refusal: the ack [`denial_ack`] builds, with nothing stored. Every refusal `accept` returns is
/// built here from a [`write::WriteDenial`] whose construction named its gate class, so the
/// §6.5 scan can fail on a bare `AckResult::err` on the write path (`ACCESS.md` §2.2).
fn refused(o: &Op, denial: write::WriteDenial) -> (AckResult, Option<Accepted>) {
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
    // A change that was deleted for good after the backup this server was restored from (I2a2c step 9, IDENTITY
    // §8.7): whatever copy of it a device sends, and whenever, its tombstone is stored. That is judged as a restore
    // copy is, with the device's own stamp where it carries none.
    let mut o = o;
    let mut mode = Mode::of(conn, &o, now, restore)?;
    if !id_taken && crate::purge::as_recorded(conn, &s.account_id, &mut o)? {
        if !mode.preserved {
            stamp(&mut o, s, now);
        }
        mode = Mode::RECORDED;
    }
    if let Some(denial) = write::judge(conn, s, &o, mode, now)? {
        return Ok(refused(&o, denial));
    }
    admit(conn, s, o, now, mode, id_taken, push)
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

/// Store an op that [`write::judge`] lets in: first whether a "Delete forever" may be taken ([`admit_erase_group`];
/// `push`: what the op's push and unit delete).
fn admit(
    conn: &Connection,
    s: &Session,
    mut o: Op,
    now: i64,
    mode: Mode,
    id_taken: bool,
    push: InPush<'_>,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    if !s.by_server()
        && let Some(denial) = push.erases.pause_denial(conn, &o, mode.preserved)?
    {
        return Ok(refused(&o, denial));
    }
    let erase = match admit_erase_group(conn, &o, push, mode.flagged)? {
        Ok(erase) => erase,
        Err(denial) => return Ok(refused(&o, denial)),
    };
    let Mode { preserved, flagged, .. } = mode;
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
        return unstorable(conn, s, &o, mode, &anyhow::anyhow!(chorus_core::sync::ID_UNUSABLE));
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
            unstorable(conn, s, &o, mode, &e)
        }
        Err(e) => Err(e),
    }
}

/// Nothing is stored because the op can't be. A device below its account's identity level is told to update first, as
/// by every other final no ([`write::below_level`]).
fn unstorable(
    conn: &Connection,
    s: &Session,
    o: &Op,
    mode: Mode,
    e: &anyhow::Error,
) -> anyhow::Result<(AckResult, Option<Accepted>)> {
    Ok(match write::below_level(conn, s, mode)? {
        Some(denial) => refused(o, denial),
        None => (unprocessable(o, e), None),
    })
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
    project::after_insert_fronts_later(conn, o)?;
    crate::remap::share::on_op(conn, o, now)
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
    // D-567 (I3x, A6): archive, delete (either member) and reverse end live shares in the
    // changing transaction, whatever the op's clock, preserved, unproven or held standing.
    crate::remap::share::on_op(conn, o, now)?;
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

/// Payload keys that name a stored file (an export packs the files its ops name by these too).
pub const BLOB_KEYS: &[&str] = &["blob_hash", "thumb_blob_hash", "avatar_blob", "banner_blob"];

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
                        | ReadOnly | DatabaseCorrupt | NotADatabase | CannotOpen | FileLockingProtocolFailed
                        | PermissionDenied | SchemaChanged)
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
    use crate::access::write::for_tests::foreign_reference;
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
