//! §4.9 (D-199): which votes for one thing count as one, once members have become one another, and
//! which of those counts a tap by somebody takes away. The one place that decides either (D-443).
//! Our own devices ask it for reactions (D-564), with the reactions of our own members only: another
//! account's is always a count of its own. Polls count recorded votes and do not ask.
//!
//! Each vote reads as [`Reading::Record`] says at the time it was written, and goes by the entries
//! that apply to it: for each of its heirs, the last of them that names the heir says whether it
//! counts as one there. The heir's own reaction, which no entry applies to, joins those that do. Votes
//! that share an heir, directly or through others, are one count; one that joins nobody counts by
//! itself, as recorded, and so does every vote when there is no remap.
//!
//! So a vote never decides for another, and taking a count away leaves the others as they were.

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
    /// Whose tap takes this count away, by id. Each member is in one group at most; a tap by
    /// somebody who is in none adds a reaction of their own, and with it one count.
    pub taps: Vec<String>,
}

/// The heirs one vote may count with others as.
struct Reads {
    /// Counted as one there.
    merged: Vec<String>,
    /// No entry says: only with somebody who counts as one there.
    open: Vec<String>,
}

impl Reads {
    fn joins(&self, other: &Reads) -> bool {
        self.merged.iter().any(|h| other.merged.contains(h) || other.open.contains(h))
            || self.open.iter().any(|h| other.merged.contains(h))
    }
}

/// How what `id` wrote at `written` counts.
fn reads(l: &Lineage, id: &str, written: i64, at: i64) -> Reads {
    let mut out = Reads { merged: Vec::new(), open: Vec::new() };
    for heir in lineage::resolve(l, id, written, at, Reading::Record).ids {
        // §4.9: the last entry, in canonical order, whose `to` names the heir decides. Someone who
        // came to the heir through earlier remaps passed that entry last too.
        let mut last: Option<(&Remap, &RemapEntry)> = None;
        for r in l.remaps.iter().filter(|r| lineage::applicable(r, written, at, Reading::Record)) {
            for e in r.entries.iter().filter(|e| e.to.contains(&heir)) {
                if last.is_none_or(|(lr, le)| lineage::in_order(lr, r).then_with(|| le.id.cmp(&e.id)).is_lt()) {
                    last = Some((r, e));
                }
            }
        }
        match last {
            Some((_, e)) if e.counts == Counts::Merged => out.merged.push(heir),
            Some(_) => {}
            None => out.open.push(heir),
        }
    }
    out
}

/// Many chips at one moment, a chip being the votes (`(member, written at)`) for one emoji on one
/// message or post. The groups of each come in the order of their first votes.
pub fn groups(l: &Lineage, chips: &[Vec<(String, i64)>], at: i64) -> Vec<Vec<Group>> {
    // whoever a remap names can take away a reaction they did not make; a reaction of theirs would
    // count like this now
    let mut named: Vec<String> =
        l.remaps.iter().flat_map(|r| &r.entries).flat_map(|e| e.from.iter().chain(&e.to)).cloned().collect();
    sort::ord(&mut named);
    named.dedup();
    let now: Vec<(String, Reads)> = named
        .into_iter()
        .map(|m| {
            let r = reads(l, &m, at, at);
            (m, r)
        })
        .collect();
    chips.iter().map(|votes| chip(l, votes, at, &now)).collect()
}

fn chip(l: &Lineage, votes: &[(String, i64)], at: i64, now: &[(String, Reads)]) -> Vec<Group> {
    let read: Vec<Reads> = votes.iter().map(|(id, written)| reads(l, id, *written, at)).collect();
    let mut out: Vec<Group> = Vec::new();
    for (i, one) in read.iter().enumerate() {
        let mut votes = vec![i];
        // every earlier group it joins becomes one with it, at the first one's place
        let mut place = None;
        let mut k = 0;
        while k < out.len() {
            if out[k].votes.iter().any(|v| read[*v].joins(one)) {
                votes.extend(out.remove(k).votes);
                place.get_or_insert(k);
            } else {
                k += 1;
            }
        }
        sort::ord(&mut votes);
        out.insert(place.unwrap_or(out.len()), Group { votes, heirs: Vec::new(), taps: Vec::new() });
    }
    for g in &mut out {
        g.heirs = g.votes.iter().flat_map(|v| read[*v].merged.iter().cloned()).collect();
        sort::ord(&mut g.heirs);
        g.heirs.dedup();
        g.taps = g.votes.iter().map(|v| votes[*v].0.clone()).collect();
    }
    for (m, now) in now.iter().filter(|(m, _)| !votes.iter().any(|(id, _)| id == m)) {
        // Theirs would join each of these. Of several, which it would make one, the tap takes the
        // one with the fewest reactions, then the one with the first member id.
        let least = |g: &Group| (g.votes.len(), g.votes.iter().map(|v| votes[*v].0.as_str()).min());
        let theirs = (0..out.len()).filter(|k| out[*k].votes.iter().any(|v| read[*v].joins(now)));
        if let Some(k) = theirs.min_by(|a, b| least(&out[*a]).cmp(&least(&out[*b]))) {
            out[k].taps.push(m.clone());
        }
    }
    for g in &mut out {
        sort::ord(&mut g.taps);
    }
    out
}

#[cfg(test)]
mod tests;
