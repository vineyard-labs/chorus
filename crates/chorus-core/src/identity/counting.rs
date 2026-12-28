//! §4.9 (D-199): which votes for one thing count as one, once members have become one another. The
//! one place that decides it (D-443). Our own devices ask it for reactions (D-564); polls count
//! recorded votes and do not ask.
//!
//! Each vote reads as [`Reading::Record`] says at the time it was written. It links to those of
//! its heirs who count as one, and votes that share such an heir, directly or through others, are
//! one count. A vote that links to nobody counts by itself, as recorded: so does every vote when
//! there is no remap, and every vote of another account, whose members no remap of ours names.

use serde::Serialize;

use super::lineage::{self, Counts, Lineage, Reading, Remap, RemapEntry};
use crate::sort;

/// Votes that count once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    /// Places in the list asked about, ascending.
    pub votes: Vec<usize>,
    /// Who they count as, by id; empty for a vote that counts as recorded.
    pub heirs: Vec<String>,
}

/// One chip: the votes (`(member, written at)`) for one emoji on one message or post. The groups
/// come in the order of their first votes.
pub fn groups(l: &Lineage, votes: &[(String, i64)], at: i64) -> Vec<Group> {
    // §4.9: the last entry, in canonical order, whose `to` names the heir decides. Someone who
    // came to the heir through earlier remaps passed that entry last too. An entry applies when it
    // does for one of these votes, so a bounded remap that ended still decides for what was
    // written in it (D-270).
    let as_one = |heir: &String| {
        let mut last: Option<(&Remap, &RemapEntry)> = None;
        for r in &l.remaps {
            if !votes.iter().any(|(_, written)| lineage::applicable(r, *written, at, Reading::Record)) {
                continue;
            }
            for e in r.entries.iter().filter(|e| e.to.contains(heir)) {
                if last.is_none_or(|(lr, le)| lineage::in_order(lr, r).then_with(|| le.id.cmp(&e.id)).is_lt()) {
                    last = Some((r, e));
                }
            }
        }
        last.is_some_and(|(_, e)| e.counts == Counts::Merged)
    };
    let mut out: Vec<Group> = Vec::new();
    for (i, (id, written)) in votes.iter().enumerate() {
        let mut heirs = lineage::resolve(l, id, *written, at, Reading::Record).ids;
        heirs.retain(as_one);
        let mut one = Group { votes: vec![i], heirs };
        // every earlier group it shares an heir with joins it, at the first one's place
        let mut place = None;
        let mut k = 0;
        while k < out.len() {
            if !out[k].heirs.iter().any(|h| one.heirs.contains(h)) {
                k += 1;
                continue;
            }
            let joined = out.remove(k);
            place.get_or_insert(k);
            one.votes.extend(joined.votes);
            for h in joined.heirs {
                if !one.heirs.contains(&h) {
                    one.heirs.push(h);
                }
            }
        }
        sort::by(&mut one.votes, |a, b| a.cmp(b));
        sort::by(&mut one.heirs, |a, b| a.cmp(b));
        out.insert(place.unwrap_or(out.len()), one);
    }
    out
}
