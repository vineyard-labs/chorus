//! What must hold for every account (D-564): each tap moves its chip by exactly one, and nothing depends on
//! the order the reactions come in. The cases found here are in `fixtures/identity/lineage/count_groups.json`.

use proptest::prelude::*;

use super::*;
use crate::identity::lineage::{Past, RemapMode};

const PEOPLE: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];

fn remap(id: &str, effective_at: i64, until_at: Option<i64>, entries: Vec<RemapEntry>) -> Remap {
    Remap { id: id.into(), effective_at, until_at, entries, ..Default::default() }
}

fn entry(id: &str, from: &[&str], to: &[&str], counts: Counts) -> RemapEntry {
    let ids = |all: &[&str]| all.iter().map(|m| m.to_string()).collect();
    RemapEntry {
        id: id.into(),
        from: ids(from),
        to: ids(to),
        mode: RemapMode::Replaced,
        past: Past::Heirs,
        counts,
        ..Default::default()
    }
}

/// The groups of one chip.
fn groups(l: &Lineage, votes: &[(String, i64)], at: i64) -> Vec<Group> {
    super::groups(l, &[votes.to_vec()], at).remove(0)
}

/// Each count as its members, and whose tap takes it away.
fn named(l: &Lineage, votes: &[(&str, i64)], at: i64) -> Vec<(Vec<String>, Vec<String>)> {
    let votes: Vec<(String, i64)> = votes.iter().map(|(m, t)| (m.to_string(), *t)).collect();
    let who = |g: &Group| g.votes.iter().map(|i| votes[*i].0.clone()).collect();
    groups(l, &votes, at).iter().map(|g| (who(g), g.taps.clone())).collect()
}

fn members(l: &Lineage, votes: &[(&str, i64)], at: i64) -> Vec<String> {
    named(l, votes, at).iter().map(|(who, _)| who.concat()).collect()
}

/// M2 of the review: a remap that ended decided for reactions it never named.
#[test]
fn only_votes_that_read_as_the_heir_decide_its_policy() {
    let split = remap("r1", 10, None, vec![entry("e1", &["a", "b"], &["e"], Counts::Split)]);
    let ended = remap("r2", 100, Some(200), vec![entry("e1", &["c"], &["e"], Counts::Merged)]);
    let l = Lineage { remaps: vec![split, ended] };
    assert_eq!(members(&l, &[("a", 250), ("b", 250)], 300), ["a", "b"]);
    assert_eq!(members(&l, &[("a", 250), ("b", 250), ("d", 150)], 300), ["a", "b", "d"], "d was never e");
    // the one vote it applies to is enough for the heir's own
    assert_eq!(members(&l, &[("c", 150), ("d", 150)], 300), ["c", "d"]);
}

/// Taking away a vote never changes how the others count: each goes by the entries that apply to it.
#[test]
fn a_split_that_ended_holds_nobody_else_apart() {
    let merged = remap("r1", 10, None, vec![entry("e1", &["a"], &["e"], Counts::Merged)]);
    let ended = remap("r2", 100, Some(200), vec![entry("e1", &["c"], &["e"], Counts::Split)]);
    let l = Lineage { remaps: vec![merged, ended] };
    assert_eq!(members(&l, &[("a", 250), ("e", 250)], 300), ["ae"]);
    assert_eq!(members(&l, &[("a", 250), ("c", 150), ("e", 250)], 300), ["ae", "c"]);
}

/// M1 of the review: the tap of somebody whose reaction would join a count nobody "moved" is in.
#[test]
fn a_tap_joins_a_count_only_the_heir_is_in() {
    let l = Lineage { remaps: vec![remap("r1", 10, None, vec![entry("e1", &["a"], &["e"], Counts::Merged)])] };
    assert_eq!(named(&l, &[("e", 50)], 300), [(vec!["e".into()], vec!["a".to_string(), "e".into()])]);
}

/// M1 of the review: a new reaction of `a` would make one count of two.
#[test]
fn a_tap_that_would_bridge_two_counts_takes_the_smaller_one_in_any_order() {
    let l = Lineage {
        remaps: vec![remap(
            "r1",
            10,
            None,
            vec![entry("e1", &["a"], &["e", "f"], Counts::Merged), entry("e2", &["b"], &["e"], Counts::Merged)],
        )],
    };
    let takes = |votes: &[(&str, i64)]| {
        let all = named(&l, votes, 300);
        all.into_iter().filter(|(_, taps)| taps.iter().any(|m| m == "a")).map(|(who, _)| who).collect::<Vec<_>>()
    };
    // as many in each: the one with the first member id
    assert_eq!(takes(&[("e", 50), ("f", 50)]), [["e"]]);
    assert_eq!(takes(&[("f", 50), ("e", 50)]), [["e"]]);
    assert_eq!(takes(&[("b", 50), ("e", 50), ("f", 50)]), [["f"]]);
    assert_eq!(takes(&[("f", 50), ("e", 50), ("b", 50)]), [["f"]]);
}

/// Who somebody becomes, the mode, what happens to the past, and whether they count as one.
type Drawn = (Vec<&'static str>, usize, usize, bool);
/// When, for how long, reversed, and an entry for some of the people.
type DrawnRemap = (i64, Option<i64>, bool, Vec<Option<Drawn>>);

fn lineages() -> impl Strategy<Value = Lineage> {
    // who each person becomes in one remap: an entry of their own, so nobody is named twice
    let one = (proptest::sample::subsequence(&PEOPLE[..], 0..=2), 0..5usize, 0..3usize, any::<bool>());
    let entries = proptest::collection::vec(proptest::option::weighted(0.4, one), PEOPLE.len());
    let remap = (0..30i64, proptest::option::of(1..20i64), proptest::bool::weighted(0.1), entries);
    proptest::collection::vec(remap, 0..5).prop_map(|remaps| {
        let remap = |(n, (at, len, reversed, entries)): (usize, DrawnRemap)| {
            let entries = entries.into_iter().enumerate().filter_map(|(i, e)| {
                let (to, mode, past, merged) = e?;
                let mut mode = [
                    RemapMode::Replaced,
                    RemapMode::Recreated,
                    RemapMode::Shared,
                    RemapMode::Dormant,
                    RemapMode::Ended,
                ][mode];
                if to.is_empty() && mode != RemapMode::Dormant {
                    mode = RemapMode::Ended;
                }
                let to = if mode == RemapMode::Dormant || mode == RemapMode::Ended { Vec::new() } else { to };
                let counts = if merged { Counts::Merged } else { Counts::Split };
                let past = [Past::Keep, Past::Heirs, Past::Both][past];
                Some(RemapEntry { mode, past, ..entry(&format!("e{i}"), &[PEOPLE[i]], &to, counts) })
            });
            Remap { reversed, ..self::remap(&format!("r{n}"), at, len.map(|l| at + l), entries.collect()) }
        };
        Lineage { remaps: remaps.into_iter().enumerate().map(remap).collect() }
    })
}

fn chips() -> impl Strategy<Value = Vec<(String, i64)>> {
    proptest::collection::vec(proptest::option::of(0..50i64), PEOPLE.len())
        .prop_map(|all| PEOPLE.iter().zip(all).filter_map(|(m, t)| Some((m.to_string(), t?))).collect::<Vec<_>>())
        .prop_shuffle()
}

/// The counts by member, order left out.
fn sets(votes: &[(String, i64)], all: &[Group]) -> Vec<(Vec<String>, Vec<String>, Vec<String>)> {
    let mut out: Vec<_> = all
        .iter()
        .map(|g| {
            let mut who: Vec<String> = g.votes.iter().map(|i| votes[*i].0.clone()).collect();
            who.sort();
            (who, g.heirs.clone(), g.taps.clone())
        })
        .collect();
    out.sort();
    out
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::with_cases(4096) })]

    #[test]
    fn every_tap_moves_its_chip_by_one(l in lineages(), votes in chips(), at in 0..50i64) {
        let before = groups(&l, &votes, at);
        for who in PEOPLE.iter().chain(&["stranger"]) {
            let ours: Vec<&Group> = before.iter().filter(|g| g.taps.iter().any(|m| m == who)).collect();
            prop_assert!(ours.len() <= 1, "{who} has one answer");
            let voted = votes.iter().position(|(m, _)| m == who);
            if let Some(g) = ours.first() {
                prop_assert!(voted.is_none_or(|v| g.votes.contains(&v)), "{who}'s own reaction goes first");
                let left: Vec<_> = votes.iter().enumerate().filter(|(i, _)| !g.votes.contains(i)).map(|(_, v)| v.clone()).collect();
                prop_assert_eq!(groups(&l, &left, at).len() + 1, before.len(), "{} takes one away", who);
            } else {
                prop_assert!(voted.is_none(), "{who} can take their own away");
                let more: Vec<_> = votes.iter().cloned().chain([(who.to_string(), at)]).collect();
                prop_assert_eq!(groups(&l, &more, at).len(), before.len() + 1, "{} adds one", who);
            }
        }
    }

    #[test]
    fn the_order_of_the_votes_changes_nothing(l in lineages(), (votes, other) in chips().prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle())), at in 0..50i64) {
        prop_assert_eq!(sets(&votes, &groups(&l, &votes, at)), sets(&other, &groups(&l, &other, at)));
    }

    /// Somebody no remap names counts by themselves and moves nobody.
    #[test]
    fn a_stranger_changes_nothing(l in lineages(), votes in chips(), written in 0..50i64, at in 0..50i64) {
        let more: Vec<_> = votes.iter().cloned().chain([("stranger".to_string(), written)]).collect();
        let mut after = sets(&more, &groups(&l, &more, at));
        after.retain(|(who, _, _)| who != &["stranger"]);
        prop_assert_eq!(after, sets(&votes, &groups(&l, &votes, at)));
    }
}
