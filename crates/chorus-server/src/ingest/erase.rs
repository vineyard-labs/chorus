//! Who may delete a held change for good (D-262, IDENTITY §8.7): [`admit_erase_group`] is the one place
//! that says so, from the account's whole ledger. `purge::erase_never_applied_held_op` then does it, in the
//! same savepoint, and takes only what this module admitted.

use chorus_core::identity::held::{self as core_held, parse_item};
use chorus_core::op::{self, Op};
use rusqlite::Connection;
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

/// The held item `o` erases.
fn erased_item(o: &Op) -> Option<&str> {
    core_held::is_erase(o).then(|| o.payload["review_id"].as_str()).flatten()
}

/// A held change that may be deleted for good now. Only [`admit_erase_group`] makes one.
pub(crate) struct Admitted {
    account: String,
    op_id: String,
    group: Vec<String>,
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
/// decision (D-544), and this branch of the log may have applied it.
fn standing_target(conn: &Connection, o: &Op, restore: bool) -> anyhow::Result<Result<Option<Op>, WriteDenial>> {
    let no = |why: &str| Ok(Err(WriteDenial::standing(StandingSite::HeldErase, why)));
    let Some(item) = erased_item(o) else { return Ok(Ok(None)) };
    let Some(target) = parse_item(item) else { return no(core_held::NO_SUCH_CHANGE) };
    // another account's change and one that never was are answered alike
    let Some(change) = oplog::by_id(conn, target.op_id)?.filter(|c| c.scope == o.scope) else {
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

/// Whether `o`, about to be stored, deletes a held change for good, and whether it may (§8.7).
///
/// An erase is a group: one `front.review_resolve` v2 for each item the change is held by, in one unit
/// (`unit`; `None` for an op sent alone, which is a group of one). They are stored one after the other, and
/// the one that finds all the others stored is judged for all of them; if it is refused, `accept_unit`
/// stores none. It is admitted when, over the account's whole log and the erase fence, the change was never
/// applied and nothing else is built on it ([`Ledger::never_applied`]), and the group names exactly the items
/// it is held by.
///
/// `restore`: the op came as a restore copy, the window open or not.
///
/// [`Ledger::never_applied`]: chorus_core::identity::held::Ledger::never_applied
pub(crate) fn admit_erase_group(
    conn: &Connection,
    o: &Op,
    unit: Option<&EraseGroup>,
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
    let group = unit.unwrap_or(&alone);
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
    let account = o.scope.strip_prefix("account:").unwrap_or_default();
    let not_alone =
        "other changes depend on this one, or it came back from a backup: it can be set aside, not deleted for good";
    // First what the account's frontier says, which costs what a switch costs: nearly every refusal is in it.
    // It never says that a change may be deleted. That is asked of the whole log, which a push reads under
    // the write lock, so only for a change that nothing else refuses, and for that one change.
    let ledger = crate::held::load_ledger(conn, account)?.unwrap_or_default();
    if ledger.quarantined {
        return no("the held changes of this account are being checked; nothing can be deleted for good until then");
    }
    if ledger.was_applied(&change) {
        let text = "this change is already part of your history";
        return Ok(Err(WriteDenial::standing_with_code(StandingSite::HeldErase, core_held::ALREADY_APPLIED, text)));
    }
    let held: BTreeSet<&str> =
        ledger.items.iter().filter(|i| i.op_id == change.id).map(|i| i.item_id.as_str()).collect();
    // its edits are made, or still to be: they are history without it (D-548)
    if held.is_empty() || crate::remap::plan::edits_are_history(conn, &ledger, &change)? {
        return no(not_alone);
    }
    if items != held {
        return no("this change waits for more than one reason, or for another one: look at it again");
    }
    // an erase may wait on its device for long: what the person decided since stands
    let erases: Vec<&Op> = erases.iter().collect();
    if crate::held::answered_after(conn, account, &change.id, &erases)? {
        return no("you decided about this change again after you deleted it: that decision stands");
    }
    let ledger = crate::held::load_ledger_to_erase(conn, account, &change.id)?.unwrap_or_default();
    if ledger.quarantined || !ledger.never_applied.contains(&change.id) {
        return no(not_alone);
    }
    let decision = group.ops.iter().map(|(id, _)| id.clone()).collect();
    Ok(Ok(Erase::Admitted(Admitted { account: account.into(), op_id: change.id, group: decision })))
}

/// Whether `o` places a change that was deleted for good meanwhile: what it stood in for is gone.
pub(super) fn replaces_erased(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    for id in core_held::replaced_ops(o) {
        if oplog::by_id(conn, id)?.is_some_and(|c| c.scope == o.scope && op::is_held_erased(&c.payload)) {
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
        super::Admitted { account: account.into(), op_id: op_id.into(), group }
    }
}
