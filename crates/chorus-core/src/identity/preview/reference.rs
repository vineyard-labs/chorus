//! The slow stage 3 of the effect-change preview, for the tests: every assignment is resolved in
//! full with its own presence, and every chat is answered by [`access::chat_answer`]. The preview
//! must give the same bytes over [`enumerate`] here as over its own (D-545).
use super::*;

/// (effect, gain, member, listed member) → the chats that open or close.
type ChatMap = BTreeMap<(Effect, bool, String, String), BTreeSet<usize>>;

struct Eval {
    delta: Delta,
    changed_chats: ChatMap,
    /// (chat, excluded before, excluded after)
    exclusions: Vec<(usize, Vec<String>, Vec<String>)>,
    live: BTreeSet<(String, String)>,
}

struct Slow(Vec<Eval>);

impl Evals for Slow {
    fn delta(&self, eval: usize) -> &Delta {
        &self.0[eval].delta
    }

    fn chats_for(&self, eval: usize, (gain, (effect, u, v, _)): &(bool, Fact)) -> ChatSet {
        let eval = &self.0[eval];
        match effect {
            Effect::See | Effect::Act => {
                let key = (*effect, *gain, u.clone(), v.clone());
                eval.changed_chats.get(&key).into_iter().flatten().copied().collect()
            }
            Effect::Inseparable => eval
                .exclusions
                .iter()
                .filter_map(|(chat, old, new)| {
                    let (from, to) = if *gain { (old, new) } else { (new, old) };
                    ((from.contains(u) != from.contains(v)) && to.contains(u) && to.contains(v)).then_some(*chat)
                })
                .collect(),
            _ => ChatSet::new(),
        }
    }

    fn live(&self, eval: usize) -> BTreeSet<(String, String)> {
        self.0[eval].live.clone()
    }
}

fn compare_chats(e: &Enumerable<'_>, x: &Counted, y: &Counted, out: &mut Eval) {
    for (chat, id) in e.chats.keys().enumerate() {
        let old = access::chat_answer(e.before, x, e.chats, id, None);
        let new = access::chat_answer(e.after, y, e.chats, id, None);
        if old.space != access::SpaceKind::Internal && old.excluded != new.excluded {
            out.exclusions.push((chat, old.excluded, new.excluded));
        }
        let (a, b) = (old.access, new.access);
        for (effect, was, now) in [(Effect::See, a.kept, b.kept), (Effect::Act, a.speakers, b.speakers)] {
            for (gain, from, to, seeds) in [(true, &was, &now, &new.seeds), (false, &now, &was, &old.seeds)] {
                for member in to.iter().filter(|m| !from.contains(m)) {
                    for seed in seeds {
                        let key = (effect, gain, member.clone(), seed.member.clone());
                        out.changed_chats.entry(key).or_default().insert(chat);
                    }
                }
            }
        }
    }
}

pub(super) fn enumerate<'a>(e: &Enumerable<'a>) -> Option<Enumeration<'a>> {
    let edited = Config { relations: e.edited.to_vec(), ..e.after.clone() };
    let mut assignments = Vec::new();
    let mut matched = BTreeSet::new();
    let mut evals = Vec::new();
    for (interval_idx, &at) in e.interval_starts.iter().enumerate() {
        for p_mask in 0..(1usize << e.atoms.len()) {
            let system = build_system(e.before, e.presence, at, e.atoms, p_mask);
            let presence = crate::front_projection::Current { resolved: system.resolve(), system };
            let recorded = condition::recorded(&presence.resolved);
            let holds = condition::eligibility(&edited, &recorded, at);
            for (r, _) in e.edited.iter().zip(holds).filter(|(r, holds)| *holds && r.since_at.is_none_or(|s| s <= at)) {
                matched.insert(r.id.clone());
            }
            let moment = Moment { at, presence: &presence, reader: None };
            let side = |cfg: &Config| {
                let mut graph = GraphCache::default();
                let counted = resolve_reusing(cfg, &moment, "reference", &mut graph).counted.value().clone();
                let facts = facts(cfg, &counted, graph.preview_scopes());
                let live: Vec<_> = expand::row_views_with_presence(cfg, at, &recorded).0;
                (counted, facts, live.into_iter().map(|v| (v.id, v.type_id)))
            };
            let ((x, facts_before, live_before), (y, facts_after, live_after)) = (side(e.before), side(e.after));
            let mut eval = Eval {
                delta: diff_facts(&facts_before, &facts_after),
                changed_chats: ChatMap::new(),
                exclusions: Vec::new(),
                live: live_before.chain(live_after).collect(),
            };
            if eval.delta.len() > MAX_CHANGED_FACTS {
                return None;
            }
            compare_chats(e, &x, &y, &mut eval);
            assignments.push(Assignment { interval_idx, bits: p_mask as u32, eval_idx: evals.len() });
            evals.push(eval);
        }
    }
    Some(Enumeration { assignments, matched, evals: Box::new(Slow(evals)) })
}
