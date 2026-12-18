//! Bounded witnesses, never an alternative evaluator. The ordinary condition evaluator
//! must accept each witness. Exhaustion is reported separately from contradiction.
use super::*;
use crate::front_system::{Front, System};
use crate::identity::explain::Copy;
const LIMIT: usize = 256;
type Clause<'a> = Vec<(&'a Value, bool)>;
fn branches<'a>(e: &'a Value, positive: bool, limited: &mut bool) -> Vec<Clause<'a>> {
    if let Some(x) = e.get("not") {
        return branches(x, !positive, limited);
    }
    for key in ["any", "all"] {
        if let Some(xs) = e[key].as_array() {
            let product = (key == "all") == positive;
            let mut out: Vec<Clause<'_>> = if product { vec![vec![]] } else { vec![] };
            for x in xs {
                let next = branches(x, positive, limited);
                if product {
                    out = out
                        .iter()
                        .flat_map(|a| next.iter().map(move |b| [a.as_slice(), b.as_slice()].concat()))
                        .take(LIMIT + 1)
                        .collect();
                } else {
                    out.extend(next)
                }
                if out.len() > LIMIT {
                    *limited = true;
                    out.truncate(LIMIT);
                }
            }
            return out;
        }
    }
    vec![vec![(e, positive)]]
}

fn matches(cfg: &Config, s: &System, at: i64, e: &Value) -> bool {
    let fronts: Vec<_> = s.fronts.iter().map(|(id, f)| (id.as_str(), f.own.as_slice())).collect();
    eval(cfg, &fronts, at, e)
}

fn describe(cfg: &Config, clause: &Clause<'_>, copy: &Copy<'_>) -> String {
    let mut here = vec![];
    let mut parts = vec![];
    for &(e, on) in clause {
        visit_present(e, &mut |p| {
            let name = copy.name(p.who_member.or(p.who_group).unwrap_or("anyone"));
            let front = p.front.unwrap_or(&cfg.account_id);
            if front == cfg.account_id && p.layers.is_empty() {
                if on { here.push(name.to_owned()) } else { parts.push(format!("{name} is away")) }
            } else {
                let layers = if p.layers.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", p.layers.iter().map(|l| copy.name(l)).collect::<Vec<_>>().join(", "))
                };
                parts.push(format!("{name} is {}in {}{layers}", if on { "" } else { "not " }, copy.name(front)));
            }
        });
        if let Some(t) = e.get("time") {
            let days = t["days"]
                .as_array()
                .map(|ds| {
                    ds.iter()
                        .filter_map(|d| {
                            ["", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].get(d.as_u64()? as usize).copied()
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            parts.push(format!(
                "{}{}–{} {}({} time)",
                if on { "" } else { "outside " },
                t["from"].as_str().unwrap_or_default(),
                t["to"].as_str().unwrap_or_default(),
                if days.is_empty() { days } else { days + " " },
                copy.term("system")
            ));
        }
    }
    if !here.is_empty() {
        parts.insert(
            0,
            format!(
                "{} {}",
                here.join(" and "),
                match here.len() {
                    1 => "is here",
                    2 => "are both here",
                    _ => "are here",
                }
            ),
        );
    }
    parts.join(" and ")
}

/// Describe one satisfied clause in an already resolved probe without enumerating
/// alternatives or spending another synthetic scenario.
pub(in crate::identity) fn observed(
    cfg: &Config,
    fronts: &Recorded<'_>,
    at: i64,
    expr: &Value,
    copy: &Copy<'_>,
) -> Option<String> {
    fn collect<'a>(e: &'a Value, on: bool, accepts: &impl Fn(&Value) -> bool, out: &mut Clause<'a>) {
        if let Some(x) = e.get("not") {
            return collect(x, !on, accepts, out);
        }
        for key in ["any", "all"] {
            if let Some(xs) = e[key].as_array() {
                let every = (key == "all") == on;
                for x in xs {
                    if every || accepts(x) == on {
                        collect(x, on, accepts, out);
                        if !every {
                            break;
                        }
                    }
                }
                return;
            }
        }
        out.push((e, on));
    }
    let accepts = |e: &Value| eval(cfg, fronts, at, e);
    if !accepts(expr) {
        return None;
    }
    let mut clause = vec![];
    collect(expr, true, &accepts, &mut clause);
    Some(describe(cfg, &clause, copy))
}

/// Shared across all expressions in one preview, including unsuccessful searches.
pub(in crate::identity) struct Budget {
    trials: usize,
    boundaries: usize,
    branches: usize,
}
impl Budget {
    pub(in crate::identity) fn new() -> Self {
        Self { trials: 16384, boundaries: 4096, branches: LIMIT }
    }
}

/// Each disjunct gets a witness. Try all clause boundaries in a local week, including
/// overnight tails. A missing schedule uses an illustrative week only for the preview.
pub(in crate::identity) fn witnesses(
    cfg: &Config,
    e: &Value,
    start: i64,
    copy: &Copy<'_>,
    budget: &mut Budget,
) -> (Vec<(System, i64, String)>, bool) {
    let mut limited = false;
    let mut out = vec![];
    if !valid(e) {
        return (out, true);
    }
    if budget.branches == 0 {
        return (out, true);
    }
    for branch in branches(e, true, &mut limited) {
        if budget.branches == 0 {
            return (out, true);
        }
        budget.branches -= 1;
        let mut at = start;
        let mut found = false;
        for i in 0..=1024 {
            if i == 1024 {
                limited = true;
                break;
            }
            if branch
                .iter()
                .all(|&(atom, on)| atom.get("present").is_some() || matches(cfg, &System::default(), at, atom) == on)
            {
                found = true;
                break;
            }
            if budget.boundaries == 0 {
                return (out, true);
            }
            budget.boundaries -= 1;
            let Some(next) = next_time_boundary(&cfg.time_rules, e, at) else {
                if offset(&cfg.time_rules, at).is_none() {
                    limited = true
                }
                break;
            };
            if next.saturating_sub(start) > 9 * 86400000 {
                break;
            }
            at = next;
        }
        if !found {
            continue;
        }
        let mut pool = vec![System::legacy(&cfg.account_id, vec![])];
        for &(atom, on) in &branch {
            if !on {
                continue;
            }
            visit_present(atom, &mut |p| {
                let front = p.front.unwrap_or(&cfg.account_id);
                let mut next = vec![];
                let mut layers = p.layers.clone();
                if layers.is_empty() {
                    layers.push("front");
                    if branch.iter().any(|(x, _)| x["present"].get("layers").is_some()) {
                        layers.extend(["cocon", "present"]);
                    }
                }
                let members = if p.who_anyone {
                    cfg.members.keys().cloned().collect()
                } else {
                    subjects(cfg, at, p.who_member, p.who_group)
                };
                'outer: for s in &pool {
                    if matches(cfg, s, at, atom) {
                        next.push(s.clone());
                        continue;
                    }
                    for id in &members {
                        for layer in &layers {
                            if budget.trials == 0 {
                                limited = true;
                                break 'outer;
                            }
                            budget.trials -= 1;
                            let mut candidate = s.clone();
                            let f = candidate
                                .fronts
                                .entry(front.to_owned())
                                .or_insert_with(|| Front::new(front.into(), front.into()));
                            if f.own.iter().any(|p| p.subject_id == *id) {
                                continue;
                            }
                            f.own.push(Presence {
                                subject_type: SubjectType::Member,
                                subject_id: id.clone(),
                                layer_id: layer.to_string(),
                                is_primary: false,
                            });
                            if matches(cfg, &candidate, at, atom)
                                && branch.iter().all(|&(x, b)| b || !matches(cfg, &candidate, at, x))
                            {
                                next.push(candidate);
                                if next.len() >= LIMIT {
                                    limited = true;
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
                pool = next;
            });
        }
        if let Some(s) = pool.into_iter().find(|s| matches(cfg, s, at, e)) {
            out.push((s, at, describe(cfg, &branch, copy)));
        }
    }
    (out, limited)
}
