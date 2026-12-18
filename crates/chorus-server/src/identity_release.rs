//! Durable, private release journal (IDENTITY §10.2). Inputs are complete,
//! audience-filtered revisions assembled by the access reader, never client JSON.
//! Only the released column is readable externally. No timer or read advances it.
use anyhow::{Result, ensure};
use chorus_core::identity::release::{self, Observable, PlanInput};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

macro_rules! purge_revision {
    ($table:literal,$audience:literal) => {
        concat!(
            "DELETE FROM ",
            $table,
            " WHERE source_id=?1 OR ",
            $audience,
            " OR source_id IN (SELECT id FROM temp.purge_front_author)
        OR source_id IN (SELECT account_id FROM op WHERE id IN (SELECT id FROM temp.purge_op)
           AND (kind LIKE 'relationship%' OR kind LIKE 'remap.%' OR kind LIKE 'group.%' OR kind LIKE 'blend.%'))
        OR (?1 IS NOT NULL AND (EXISTS (SELECT 1 FROM json_tree(staged) WHERE atom=?1 OR key=?1)
        OR EXISTS (SELECT 1 FROM json_tree(released) WHERE atom=?1 OR key=?1)))"
        )
    };
}
pub(crate) const PURGE_VIEWER: &str = purge_revision!("identity_release_viewer", "audience_id=?1");
pub(crate) const PURGE_SPACE: &str = purge_revision!(
    "identity_release_space",
    "(?1 IS NOT NULL AND audience_id IN (SELECT id FROM temp.purge_author_space))"
);
pub(crate) const PURGE_COMPANION: &str = "DELETE FROM identity_companion_stage WHERE source_id=?1
    OR revision IN (SELECT id FROM temp.purge_op)
    OR EXISTS (SELECT 1 FROM json_each(manifest) WHERE value IN (SELECT id FROM temp.purge_op))";

#[derive(Clone, Copy)]
pub enum Audience<'a> {
    Viewer(&'a str),
    Space(&'a str),
}
impl Audience<'_> {
    fn table(self) -> &'static str {
        match self {
            Self::Viewer(_) => "identity_release_viewer",
            Self::Space(_) => "identity_release_space",
        }
    }
    fn id(&self) -> &str {
        match self {
            Self::Viewer(id) | Self::Space(id) => id,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Candidate {
    seq: i64,
    input: PlanInput,
    proof: String,
}

impl Candidate {
    fn proof(source: &str, a: Audience, seq: i64, input: &PlanInput) -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&(source, a.table(), a.id(), seq, input))?)))
    }

    // The same transaction checks every account that supplied access or a delay,
    // plus shared membership. Unrelated accounts and chat traffic cannot starve a timer.
    fn current(&self, c: &Connection, source: &str, a: Audience) -> Result<bool> {
        if self.proof != Self::proof(source, a, self.seq, &self.input)? {
            return Ok(false);
        }
        let now = watermark(c)?;
        if now <= self.seq {
            return Ok(now == self.seq);
        }
        let mut scopes = BTreeSet::from([format!("account:{source}")]);
        match a {
            Audience::Viewer(id) => scopes.insert(format!("account:{id}")),
            Audience::Space(id) => scopes.insert(format!("space:{id}")),
        };
        for space in &self.input.spaces {
            scopes.insert(format!("space:{}", space.id));
            scopes.extend(space.readers.iter().map(|r| format!("account:{}", r.id)));
        }
        let mut st = c.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM op WHERE scope=?1 AND seq>?2
            AND status='applied' AND kind NOT LIKE 'message.%')",
        )?;
        for scope in scopes {
            if st.query_row(params![scope, self.seq], |r| r.get::<_, bool>(0))? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[derive(Serialize, Deserialize)]
pub struct View {
    pub front: Option<String>,
    pub eligible: BTreeSet<String>,
    pub observable: Observable,
}
#[derive(Serialize, Deserialize)]
pub struct Released {
    pub validator: String,
    pub actions: Vec<View>,
}
pub struct Notice {
    pub source: String,
    pub viewer: Option<String>,
    pub space: Option<String>,
    pub validator: String,
}
fn validator(source: &str, a: Audience, views: &[View]) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&(source, a.table(), a.id(), views))?)))
}

fn watermark(c: &Connection) -> Result<i64> {
    Ok(c.query_row("SELECT coalesce(max(seq),0) FROM op", [], |r| r.get(0))?)
}

fn manifest_ok(ids: &[&str]) -> bool {
    ids.len() <= 5000 && ids.iter().all(|s| !s.is_empty()) && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
}
/// The immutable ordered header. I2a2b checks arrival and held state before staging a release.
pub fn stage_manifest(c: &Connection, source: &str, revision: &str, ids: &[&str]) -> Result<()> {
    ensure!(manifest_ok(ids), "invalid companion ids");
    let n = c.execute(
        "INSERT INTO identity_companion_stage(source_id,revision,manifest) VALUES(?1,?2,?3)
 ON CONFLICT(source_id,revision) DO UPDATE SET manifest=excluded.manifest WHERE manifest=excluded.manifest",
        params![source, revision, serde_json::to_string(ids)?],
    )?;
    ensure!(n == 1, "companion manifest changed");
    Ok(())
}

/// A revision is indivisible. A withheld cause keeps the revision private. A space
/// may use only its own admitted observable, even when a follow was permitted.
fn evaluate(input: &PlanInput, a: Audience) -> Option<(i64, Vec<View>)> {
    let plan = release::plan(input);
    if plan
        .withheld
        .iter()
        .any(|w| w.space.is_none() || matches!(a,Audience::Space(id) if w.space.as_deref()==Some(id)))
    {
        return None;
    }
    // A complete replacement can include the effects of a waiting cause without
    // repeating its id. Core retains each aggregate until this revision commits,
    // even if an access change parks it and clears the timer.
    let due = input
        .stored
        .iter()
        .filter(|s| s.space.is_none() && s.reader.is_none() && s.path.is_none())
        .fold(plan.revision_due()?, |due, s| due.max(s.due_at).max(s.floor));
    let mut views = Vec::new();
    for mut action in plan.releases {
        let observable = match a {
            Audience::Viewer(_) => action.observable,
            Audience::Space(id) => action.space_observables.remove(id)?,
        };
        views.push(View { front: action.front, eligible: action.eligible, observable });
    }
    Some((due, views))
}

/// Private input for policy rejudgment only. Contains other readers' delay
/// provenance and must never be sent to a client.
pub fn waiting_plan(c: &Connection, source: &str, a: Audience) -> Result<Option<PlanInput>> {
    let table = a.table();
    let old: Option<String> = c
        .query_row(
            &format!("SELECT staged FROM {table} WHERE source_id=?1 AND audience_id=?2"),
            params![source, a.id()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(raw) = old else { return Ok(None) };
    let candidate: Candidate = serde_json::from_str(&raw)?;
    ensure!(
        candidate.proof == Candidate::proof(source, a, candidate.seq, &candidate.input)?,
        "invalid staged identity provenance"
    );
    Ok(Some(candidate.input))
}

/// Replace the complete waiting revision, carrying forward the journal's original
/// draws and floors even across a disappearing path. Call within the same write
/// transaction that reads the current policy and constructs the projection.
pub fn stage(c: &Connection, source: &str, a: Audience, mut input: PlanInput) -> Result<()> {
    if c.is_autocommit() {
        let tx = c.unchecked_transaction()?;
        stage(&tx, source, a, input)?;
        return Ok(tx.commit()?);
    }
    let table = a.table();
    if let Some(prior) = waiting_plan(c, source, a)? {
        input.stored.extend(prior.stored);
    } else if input.facts.is_empty() {
        return Ok(());
    }
    let (_, saved) = release::plan_with_schedules(&input);
    input.stored = saved;
    let due = evaluate(&input, a).map(|x| x.0);
    let seq = watermark(c)?;
    let candidate = Candidate { proof: Candidate::proof(source, a, seq, &input)?, seq, input };
    c.execute(
        &format!(
            "INSERT INTO {table}(source_id,audience_id,staged,due_at) VALUES(?1,?2,?3,?4)
 ON CONFLICT(source_id,audience_id) DO UPDATE SET staged=excluded.staged,due_at=excluded.due_at"
        ),
        params![source, a.id(), serde_json::to_string(&candidate)?, due],
    )?;
    Ok(())
}

pub fn released_view(c: &Connection, source: &str, a: Audience) -> Result<Option<Released>> {
    let raw: Option<String> = c
        .query_row(
            &format!("SELECT released FROM {} WHERE source_id=?1 AND audience_id=?2", a.table()),
            params![source, a.id()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(raw) = raw else { return Ok(None) };
    let released: Released = serde_json::from_str(&raw)?;
    ensure!(released.validator == validator(source, a, &released.actions)?, "invalid identity validator");
    Ok(Some(released))
}

/// A single commit covers the snapshot, all front/layer views, selector nulls,
/// counts and validator. Return invalidations only after commit, never pings.
pub fn process_due(c: &Connection, now: i64) -> Result<Vec<Notice>> {
    let tx = c.unchecked_transaction()?;
    let mut notices = Vec::new();
    for space in [false, true] {
        let audience = |id| if space { Audience::Space(id) } else { Audience::Viewer(id) };
        let table = audience("").table();
        let rows = tx
            .prepare_cached(&format!(
                "SELECT source_id,audience_id,staged,due_at FROM {table} WHERE due_at<=?1 ORDER BY due_at LIMIT 64"
            ))?
            .query_map([now], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (source, id, raw, due) in rows {
            let a = if space { Audience::Space(&id) } else { Audience::Viewer(&id) };
            let candidate: Candidate = serde_json::from_str(&raw)?;
            // Until the external reader can rebuild a changed access projection, a
            // different op horizon invalidates the proof. Preserve schedules for restaging.
            let ready = evaluate(&candidate.input, a).filter(|(at, _)| *at == due);
            if ready.is_none() || !candidate.current(&tx, &source, a)? {
                tx.execute(
                    &format!("UPDATE {table} SET due_at=NULL WHERE source_id=?1 AND audience_id=?2"),
                    params![source, id],
                )?;
                continue;
            }
            let (_, actions) = ready.unwrap();
            let validator = validator(&source, a, &actions)?;
            let unchanged = released_view(&tx, &source, a)?.is_some_and(|v| v.validator == validator);
            let released = Released { validator: validator.clone(), actions };
            tx.execute(
                &format!(
                    "UPDATE {table} SET released=?3,staged=NULL,due_at=NULL WHERE source_id=?1 AND audience_id=?2"
                ),
                params![source, id, serde_json::to_string(&released)?],
            )?;
            if !unchanged {
                notices.push(Notice {
                    source,
                    viewer: (!space).then(|| id.clone()),
                    space: space.then_some(id),
                    validator,
                });
            }
        }
    }
    tx.commit()?;
    Ok(notices)
}

/// Called on the migrated backup copy, including restores of older schemas
/// whose journal starts empty. Never seed an absent snapshot from projections.
pub fn verify(c: &Connection) -> Result<()> {
    for is_space in [false, true] {
        let table = if is_space { Audience::Space("") } else { Audience::Viewer("") }.table();
        let mut st = c.prepare(&format!("SELECT source_id,audience_id,staged,due_at FROM {table}"))?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let id: String = row.get(1)?;
            let a = if is_space { Audience::Space(&id) } else { Audience::Viewer(&id) };
            released_view(c, &source, a)?;
            if let Some(raw) = row.get::<_, Option<String>>(2)? {
                let candidate: Candidate = serde_json::from_str(&raw)?;
                ensure!(
                    candidate.proof == Candidate::proof(&source, a, candidate.seq, &candidate.input)?,
                    "invalid staged identity provenance"
                );
                if let Some(due) = row.get::<_, Option<i64>>(3)? {
                    ensure!(
                        evaluate(&candidate.input, a).is_some_and(|(at, _)| at == due),
                        "identity schedule mismatch"
                    );
                }
            }
        }
    }
    let mut st = c.prepare("SELECT manifest FROM identity_companion_stage")?;
    for raw in st.query_map([], |r| r.get::<_, String>(0))? {
        let raw = raw?;
        ensure!(manifest_ok(&serde_json::from_str::<Vec<&str>>(&raw)?), "invalid manifest");
    }
    Ok(())
}
