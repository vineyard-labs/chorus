//! Who may delete a held change for good (D-262, IDENTITY §8.7): [`admit_erase_group`] is the one place
//! that says so, from the account's whole ledger. `purge::erase_never_applied_held_op` then does it, in the
//! same savepoint, and takes only what this module admitted.

use chorus_core::identity::held::{self as core_held, parse_item};
use chorus_core::op::{self, Op};
use rusqlite::Connection;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use crate::oplog;
use crate::perms::{StandingSite, WriteDenial};

/// What the ops of one unit (D-547) erase: read once, before any of them is stored. The unit has arrived
/// whole when this is asked (`accept_unit`), so an op that is neither here nor stored is never coming.
pub struct EraseGroup {
    /// Every op of the unit: its id, and the held item it erases (`None`: it is something else).
    ops: Vec<(String, Option<String>)>,
    /// The unit names no op but these: one it names may be stored already and left out.
    whole: bool,
}

impl EraseGroup {
    pub fn of(unit: &[Op]) -> EraseGroup {
        let ids: BTreeSet<&str> = unit.iter().map(|o| o.id.as_str()).collect();
        EraseGroup {
            whole: unit.iter().flat_map(|o| &o.unit).all(|id| ids.contains(id.as_str())),
            ops: unit.iter().map(|o| (o.id.clone(), erased_item(o).map(String::from))).collect(),
        }
    }

    /// The items this unit erases, when it is nothing but one erase for each of them and names no other op.
    fn items(&self) -> Option<BTreeSet<&str>> {
        let mut items = BTreeSet::new();
        for (_, item) in &self.ops {
            let item = item.as_deref()?;
            if !items.insert(item) {
                return None;
            }
        }
        self.whole.then_some(items)
    }
}

/// How many changes one push may ask to delete for good. Each is folded and signed under the write lock, about
/// 50 ms, and nobody else can write meanwhile: together they stay well under a second. The rest is answered
/// `later` and comes in the pushes after it, with others' writes in between.
pub const MAX_ERASES: usize = 8;

/// How long a device keeps what one push had too much of: time for other writers, and the person waits for none.
const NEXT_PUSH_MS: i64 = 1_000;

/// What one push keeps about the changes it deletes for good. It belongs to that push alone.
///
/// Whether another op names a change is asked of every op of the account's log ([`Ledger::never_applied`]). That
/// is read once, for all of the push's changes ([`Answer`]), and before the push takes the write lock if it
/// can be ([`PushErases::read_ahead`]). Under the lock it is read again at most once, if the log moved meanwhile.
///
/// [`Ledger::never_applied`]: chorus_core::identity::held::Ledger::never_applied
#[derive(Default)]
pub struct PushErases {
    paused: Cell<Option<bool>>,
    asked: Cell<usize>,
    answer: RefCell<Option<Answer>>,
    read_under_lock: Cell<bool>,
}

/// An op's push, and its unit if it has one (`None`: an op sent alone, which is a group of one).
#[derive(Clone, Copy)]
pub struct InPush<'a> {
    pub erases: &'a PushErases,
    pub unit: Option<&'a EraseGroup>,
}

/// What the whole log of an account said, and what tells whether it still does.
struct Answer {
    account: String,
    never_applied: BTreeSet<String>,
    /// The log was read up to here. An op that the ledger reads and that came later may name any change.
    through: i64,
    /// But not these: the decisions this push took by this answer. Each names its own change alone, and that is
    /// a tombstone since, which names nothing. So the answer can only be too strict for the others.
    taken: BTreeSet<String>,
    /// `purge_generation`, with this push's own deletions.
    purges: i64,
    fence: i64,
    /// The ledger's signature, until this push deletes something.
    signature: Option<String>,
}

impl Answer {
    /// Read the whole log. `group`: the decision that is judged, of which some ops are stored already and may be
    /// taken back. Their seqs are then given to others, so the answer does not reach that far.
    fn read(conn: &Connection, account: &str, group: Option<&EraseGroup>) -> anyhow::Result<Answer> {
        let mut through = oplog::max_seq(conn, &format!("account:{account}"))?;
        let mut taken_back = false;
        for (id, _) in group.iter().flat_map(|g| &g.ops) {
            if let Some(seq) = oplog::by_id(conn, id)?.and_then(|o| o.seq) {
                through = through.min(seq - 1);
                taken_back = true;
            }
        }
        let ledger = crate::held::load_ledger_to_erase(conn, account)?;
        Ok(Answer {
            account: account.into(),
            never_applied: if ledger.quarantined { BTreeSet::new() } else { ledger.never_applied },
            through,
            taken: BTreeSet::new(),
            purges: crate::backup::generation(conn)?,
            fence: crate::held::erase_fence_seq(conn)?,
            signature: if taken_back { None } else { crate::held::signature(conn, account)? },
        })
    }

    /// Whether the log, as far as the ledger reads it, is still what was read.
    fn stands(&self, conn: &Connection, account: &str) -> anyhow::Result<bool> {
        Ok(self.account == account
            && self.purges == crate::backup::generation(conn)?
            && self.fence == crate::held::erase_fence_seq(conn)?
            && (self.signature.is_none() || self.signature == crate::held::signature(conn, account)?)
            && !crate::held::ledger_moved(conn, account, self.through, &self.taken)?)
    }
}

impl PushErases {
    /// Only judge asks, after standing refusals, under the writer. Never cache this in read_ahead.
    pub(super) fn pause_denial(
        &self,
        conn: &Connection,
        o: &Op,
        preserved: bool,
    ) -> anyhow::Result<Option<WriteDenial>> {
        if o.v != 2 || !(o.kind == "front.review_resolve" || core_held::replaced_ops(o).next().is_some()) {
            return Ok(None);
        }
        let paused = match self.paused.get() {
            Some(value) => value,
            None => {
                let value = crate::db::meta(conn, crate::held::PAUSE_KEY)?.as_deref() == Some("1");
                self.paused.set(Some(value));
                value
            }
        };
        Ok(if paused {
            WriteDenial::hold(preserved, crate::held::PAUSE_KEY, "Held changes are paused on your server.", 60_000)
        } else {
            None
        })
    }

    /// What the push `ops` of `account` will ask the whole log, read on `conn` before the push takes the write
    /// lock. Nothing is read if it won't ask: it deletes nothing, or only what its ledger refuses anyhow.
    pub fn read_ahead(conn: &Connection, account: &str, ops: &[Op]) -> anyhow::Result<PushErases> {
        let push = PushErases::default();
        if !crate::held::is_enabled() {
            return Ok(push);
        }
        let scope = format!("account:{account}");
        let (mut ledger, mut looked) = (None, 0);
        for unit in ops.chunk_by(|a, b| !a.unit.is_empty() && a.unit == b.unit) {
            let group = EraseGroup::of(unit);
            let Some(items) = group.items().filter(|_| unit[0].scope == scope) else { continue };
            let Ok(Some(change)) = standing_target(conn, &unit[0], false)? else { continue };
            looked += 1;
            if looked > MAX_ERASES {
                break;
            }
            if ledger.is_none() {
                ledger = Some(crate::held::load_frontier_to_erase(conn, account)?);
            }
            let Some(ledger) = &ledger else { break };
            let erases: Vec<&Op> = unit.iter().collect();
            if refused_by_frontier(conn, account, ledger, &change, &items, &erases)?.is_none() {
                push.answer.replace(Some(Answer::read(conn, account, None)?));
                break;
            }
        }
        Ok(push)
    }

    /// Whether this push may ask for one more change.
    fn one_more(&self) -> bool {
        self.asked.replace(self.asked.get() + 1) < MAX_ERASES
    }

    /// Whether the whole log lets `change` be deleted by `group`; `None`: this push has read it under the
    /// lock before, and it moved since. Then the next push asks.
    fn admits(
        &self,
        conn: &Connection,
        account: &str,
        change: &Op,
        group: &EraseGroup,
    ) -> anyhow::Result<Option<bool>> {
        let mut answer = self.answer.borrow_mut();
        let stands = match answer.as_ref() {
            Some(answer) => answer.stands(conn, account)?,
            None => false,
        };
        if !stands {
            *answer = None;
            if self.read_under_lock.replace(true) {
                return Ok(None);
            }
            *answer = Some(Answer::read(conn, account, Some(group))?);
        }
        let Some(answer) = answer.as_mut() else { return Ok(None) };
        let admitted = answer.never_applied.contains(&change.id);
        if admitted {
            // what storing it does to the log. If it can't be stored, this is wrong, and the answer is dropped
            answer.taken.extend(group.ops.iter().map(|(id, _)| id.clone()));
            answer.purges += 1;
            answer.signature = None;
        }
        Ok(Some(admitted))
    }
}

/// Later, whole: a code and a wait that every device knows (SYNC §6.5).
fn next_push() -> anyhow::Result<Result<Erase, WriteDenial>> {
    let text = "too much is deleted for good at once: the rest follows by itself";
    let later = WriteDenial::hold(false, "rate_limited", text, NEXT_PUSH_MS);
    Ok(Err(later.ok_or_else(|| anyhow::anyhow!("a live push is held"))?))
}

/// The held item `o` erases.
fn erased_item(o: &Op) -> Option<&str> {
    core_held::is_erase(o).then(|| o.payload["review_id"].as_str()).flatten()
}

/// A held change that may be deleted for good now. Only [`admit_erase_group`] makes one, and for a restore
/// [`admit_on_record`].
pub(crate) struct Admitted {
    account: String,
    op_id: String,
    group: Vec<String>,
    on_record: bool,
}

impl Admitted {
    /// The account whose change it is.
    pub(crate) fn account(&self) -> &str {
        &self.account
    }
    /// The change.
    pub(crate) fn op_id(&self) -> &str {
        &self.op_id
    }
    /// The ops of the decision that deletes it, each stored by now.
    pub(crate) fn group(&self) -> &[String] {
        &self.group
    }
    /// It was deleted before, and this is a restored copy: the decision is on the server's record alone.
    pub(crate) fn on_record(&self) -> bool {
        self.on_record
    }
}

/// What storing an op deletes for good.
pub(crate) enum Erase {
    /// Nothing: it is no erase, or its change is deleted already, or other ops of its unit are to come and
    /// the last of them is judged for all.
    No,
    /// This change, with the op and in its savepoint.
    Admitted(Admitted),
}

/// The change `o` erases, unless `o` is no erase or the change is deleted already (`None`: then `o` is
/// stored as an ordinary op, and a second device's decision is acknowledged like the first's). Refused
/// for a change the account doesn't have, and for a restore copy whose change is still here: a copy is no
/// decision (D-544), and this branch of the log may have applied it. A change that is not here because the
/// backup never had it, and that the server's own record names (`purge::on_record`), is deleted already.
fn standing_target(conn: &Connection, o: &Op, restore: bool) -> anyhow::Result<Result<Option<Op>, WriteDenial>> {
    let no = |why: &str| Ok(Err(WriteDenial::standing(StandingSite::HeldErase, why)));
    let Some(item) = erased_item(o) else { return Ok(Ok(None)) };
    let Some(target) = parse_item(item) else { return no(core_held::NO_SUCH_CHANGE) };
    // another account's change and one that never was are answered alike
    let Some(change) = oplog::by_id(conn, target.op_id)?.filter(|c| c.scope == o.scope) else {
        if crate::purge::deleted_on_record(conn, &o.scope, target.op_id)? {
            return Ok(Ok(None));
        }
        return no(core_held::NO_SUCH_CHANGE);
    };
    if op::is_held_erased(&change.payload) {
        return Ok(Ok(None));
    }
    if restore {
        return no(core_held::NOT_DELETED_HERE);
    }
    Ok(Ok(Some(change)))
}

/// What [`super::refusal_of`] asks about an erase: the part of the answer that needs no ledger.
pub(super) fn standing_refusal(conn: &Connection, o: &Op, restore: bool) -> anyhow::Result<Option<WriteDenial>> {
    Ok(standing_target(conn, o, restore)?.err())
}

/// Why `change` can't be deleted by `erases`, which name `items`, as far as the frontier's `ledger` tells. `None`
/// is no leave to: whether another op names the change is asked of the whole log ([`PushErases`]).
fn refused_by_frontier(
    conn: &Connection,
    account: &str,
    ledger: &core_held::Ledger,
    change: &Op,
    items: &BTreeSet<&str>,
    erases: &[&Op],
) -> anyhow::Result<Option<WriteDenial>> {
    let no = |why: &str| Ok(Some(WriteDenial::standing(StandingSite::HeldErase, why)));
    if ledger.quarantined {
        return no("the held changes of this account are being checked; nothing can be deleted for good until then");
    }
    if ledger.was_applied(change) {
        let text = "this change is already part of your history";
        return Ok(Some(WriteDenial::standing_with_code(StandingSite::HeldErase, core_held::ALREADY_APPLIED, text)));
    }
    let held: BTreeSet<&str> =
        ledger.items.iter().filter(|i| i.op_id == change.id).map(|i| i.item_id.as_str()).collect();
    // its edits are made, or still to be: they are history without it (D-548)
    if held.is_empty() || crate::remap::plan::edits_are_history(conn, ledger, change)? {
        return no(NOT_ALONE);
    }
    if *items != held {
        return no("this change waits for more than one reason, or for another one: look at it again");
    }
    // an erase may wait on its device for long: what the person decided since stands
    if crate::held::answered_after(conn, account, &change.id, erases)? {
        return no("you decided about this change again after you deleted it: that decision stands");
    }
    Ok(None)
}

const NOT_ALONE: &str =
    "other changes depend on this one, or it came back from a backup: it can be set aside, not deleted for good";

/// Whether `o`, about to be stored, deletes a held change for good, and whether it may (§8.7).
///
/// An erase is a group: one `front.review_resolve` v2 for each item the change is held by, in one unit
/// (`push.unit`). They are stored one after the other, and the one that finds all the others stored is judged
/// for all of them; if it is refused, `accept_unit` stores none. It is admitted when, over the account's whole log and the erase fence, the change was never
/// applied and nothing else is built on it ([`Ledger::never_applied`]), and the group names exactly the items
/// it is held by. What is too much for one push is held for the next ([`PushErases`]).
///
/// `restore`: the op came as a restore copy, the window open or not.
///
/// [`Ledger::never_applied`]: chorus_core::identity::held::Ledger::never_applied
pub(crate) fn admit_erase_group(
    conn: &Connection,
    o: &Op,
    push: InPush<'_>,
    restore: bool,
) -> anyhow::Result<Result<Erase, WriteDenial>> {
    let no = |why: &str| Ok(Err(WriteDenial::standing(StandingSite::HeldErase, why)));
    let change = match standing_target(conn, o, restore)? {
        Ok(Some(change)) => change,
        Ok(None) => return Ok(Ok(Erase::No)),
        Err(denial) => return Ok(Err(denial)),
    };
    if !crate::held::is_enabled() {
        return Ok(Err(WriteDenial::not_on_this_server_yet("held review is not enabled on this server yet")));
    }
    let alone = EraseGroup::of(std::slice::from_ref(o));
    let group = push.unit.unwrap_or(&alone);
    let Some(items) = group.items() else {
        return no("a change is deleted for good in one unit, with every reason it waits and nothing else");
    };
    let mut erases = vec![o.clone()];
    for (id, item) in group.ops.iter().filter(|(id, _)| *id != o.id) {
        // an id of another account's is free here: its own op is refused where it would be stored
        let Some(stored) = oplog::by_id(conn, id)?.filter(|s| s.scope == o.scope) else {
            return Ok(Ok(Erase::No));
        };
        if erased_item(&stored) != item.as_deref() {
            return no("another change has the id of a part of this one");
        }
        erases.push(stored);
    }
    if op::is_purged(&change.payload) {
        return no("the server's operator already deleted what this change said");
    }
    if !push.erases.one_more() {
        return next_push();
    }
    let account = o.scope.strip_prefix("account:").unwrap_or_default();
    // First what the account's frontier says, which costs what a switch costs: nearly every refusal is in it.
    // It never says that a change may be deleted. That is asked of the whole log, only for a change that nothing
    // else refuses.
    let ledger = crate::held::load_frontier_to_erase(conn, account)?;
    let erases: Vec<&Op> = erases.iter().collect();
    if let Some(denial) = refused_by_frontier(conn, account, &ledger, &change, &items, &erases)? {
        return Ok(Err(denial));
    }
    match push.erases.admits(conn, account, &change, group)? {
        Some(true) => {}
        Some(false) => return no(NOT_ALONE),
        None => return next_push(),
    }
    let decision = group.ops.iter().map(|(id, _)| id.clone()).collect();
    Ok(Ok(Erase::Admitted(Admitted { account: account.into(), op_id: change.id, group: decision, on_record: false })))
}

/// [`admit_erase_group`] for a restore: whether `change`, which the server's own record says was deleted for good
/// after the backup was taken, may be deleted from the restored copy too. Asked of the same ledger, with the same
/// answers, on the backup's log; who decided it, and when, was judged when it was deleted. `Err`: why not.
pub(crate) fn admit_on_record(
    conn: &Connection,
    account: &str,
    change: &Op,
    push: &PushErases,
) -> anyhow::Result<Result<Admitted, String>> {
    if !crate::held::is_enabled() {
        return Ok(Err("held review is not enabled in this build, so it can't be judged".into()));
    }
    let ledger = crate::held::load_ledger(conn, account)?.unwrap_or_default();
    let items: BTreeSet<&str> =
        ledger.items.iter().filter(|i| i.op_id == change.id).map(|i| i.item_id.as_str()).collect();
    if let Some(denial) = refused_by_frontier(conn, account, &ledger, change, &items, &[])? {
        return Ok(Err(denial.message));
    }
    if push.admits(conn, account, change, &EraseGroup::of(&[]))? != Some(true) {
        return Ok(Err(NOT_ALONE.into()));
    }
    let (account, op_id) = (account.to_string(), change.id.clone());
    Ok(Ok(Admitted { account, op_id, group: Vec::new(), on_record: true }))
}

/// Whether `o` places a change that was deleted for good meanwhile: what it stood in for is gone.
pub(super) fn replaces_erased(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    for id in core_held::replaced_ops(o) {
        let gone = match oplog::by_id(conn, id)? {
            Some(c) => c.scope == o.scope && op::is_held_erased(&c.payload),
            None => crate::purge::deleted_on_record(conn, &o.scope, id)?,
        };
        if gone {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) mod tests {
    /// What [`super::admit_erase_group`] would make for a change it admits, for a test of what the purge asks itself.
    pub(crate) fn admitted(account: &str, op_id: &str, group: &[&str]) -> super::Admitted {
        let group = group.iter().map(|id| id.to_string()).collect();
        super::Admitted { account: account.into(), op_id: op_id.into(), group, on_record: false }
    }
}
