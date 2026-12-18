//! Durable, private release journal (IDENTITY §10.2). Inputs are complete,
//! audience-filtered revisions assembled by the access reader, never client JSON.
//! Only the released column is readable externally. No timer or read advances it.
use anyhow::{Result, ensure};
use chorus_core::identity::release::{self, Observable, PlanInput};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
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

#[cfg(test)]
pub(crate) fn seed_damaged_revision(c: &Connection) {
    c.execute("INSERT INTO identity_release_viewer(source_id,audience_id,staged) VALUES('s','v','{}')", []).unwrap();
}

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
struct Candidate<T = PlanInput> {
    seq: i64,
    // A withheld replacement has no timer. Carry its predecessor's due until
    // a permitted replacement can use it, even if all fact ids changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    withheld_floor: Option<i64>,
    input: T,
    proof: String,
}

impl Candidate {
    fn proof(source: &str, a: Audience, seq: i64, input: impl Serialize, floor: Option<i64>) -> Result<String> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&(source, a.table(), a.id(), seq, input))?);
        if let Some(at) = floor {
            digest.update(at.to_be_bytes());
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    // Authenticate the stored bytes before applying defaults or skipping unknown fields.
    fn parse(source: &str, a: Audience, raw: &str) -> Result<Self> {
        let row: Candidate<Box<RawValue>> = serde_json::from_str(raw)?;
        let withheld_floor = row.withheld_floor;
        ensure!(
            row.proof == Self::proof(source, a, row.seq, &row.input, withheld_floor)?,
            "invalid staged identity provenance"
        );
        Ok(Self { seq: row.seq, input: serde_json::from_str(row.input.get())?, proof: row.proof, withheld_floor })
    }

    // The same transaction checks every account that supplied access or a delay,
    // plus shared membership. Unrelated accounts and chat traffic cannot starve a timer.
    fn current(&self, c: &Connection, source: &str, a: Audience) -> Result<bool> {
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
            "SELECT kind,payload,(
              kind GLOB 'relationship.*' OR kind GLOB 'reltype.*' OR kind GLOB 'remap.*'
              OR kind GLOB 'group.*' OR kind GLOB 'follow.*' OR kind GLOB 'space.*'
              OR kind GLOB 'identity.*' OR kind GLOB 'state.*'
              OR kind GLOB 'policy.*' OR kind GLOB 'time_rules.*' OR kind GLOB 'blend.*'
              OR kind IN ('account.set','system.set','front.define','front.layer','admin.purge',
                          'member.create','member.archive','member.unarchive','member.delete','member.restore')
              OR (kind='member.set' AND EXISTS (SELECT 1 FROM json_each(op.payload)
                    WHERE key IN ('visibility','field_visibility','is_locked')))
            ) FROM op WHERE scope=?1 AND seq>?2 AND status='applied' AND kind NOT GLOB 'message.*'",
        )?;
        for scope in scopes {
            let mut rows = st.query(params![scope, self.seq])?;
            while let Some(row) = rows.next()? {
                let (kind, payload) = (row.get::<_, String>(0)?, serde_json::from_str(&row.get::<_, String>(1)?)?);
                if row.get::<_, bool>(2)?
                    || crate::notifier::policy_edit(&kind, &payload)
                    // a rename is Config for the cache but changes no release: member.set is judged by
                    // the SQL visibility keys above
                    || (kind != "member.set" && crate::access::identity::changes_config(&kind, &payload))
                {
                    return Ok(false);
                }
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
pub struct Released<T = Vec<View>> {
    pub validator: String,
    pub actions: T,
}
pub struct Notice {
    pub source: String,
    pub viewer: Option<String>,
    pub space: Option<String>,
    pub validator: String,
}
fn validator(source: &str, a: Audience, views: impl Serialize) -> Result<String> {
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
#[derive(Default)]
struct Waiting {
    plan: Option<PlanInput>,
    floor: Option<i64>,
    discard_invalid_view: bool,
}

fn waiting_plan(c: &Connection, source: &str, a: Audience) -> Result<Waiting> {
    let table = a.table();
    let mut st = c.prepare_cached(&format!(
        "SELECT staged,due_at,released,quarantined FROM {table} WHERE source_id=?1 AND audience_id=?2"
    ))?;
    let mut rows = st.query(params![source, a.id()])?;
    let Some(row) = rows.next()? else { return Ok(Waiting::default()) };
    let staged = row.get::<_, Option<String>>(0)?;
    let released = row.get::<_, Option<String>>(2)?;
    let candidate = staged.as_deref().map(|raw| Candidate::parse(source, a, raw)).transpose();
    let discard_invalid_view = released.is_some_and(|raw| parse_released(source, a, &raw).is_err());
    if row.get::<_, bool>(3)? || candidate.is_err() || discard_invalid_view {
        tracing::warn!(discard_invalid_view, "restaging damaged identity revision from trusted input");
    }
    let candidate = candidate.ok().flatten();
    let floor = row.get::<_, Option<i64>>(1)?.max(candidate.as_ref().and_then(|c| c.withheld_floor));
    Ok(Waiting { plan: candidate.map(|c| c.input), floor, discard_invalid_view })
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
    let waiting = waiting_plan(c, source, a)?;
    if let Some(prior) = waiting.plan {
        input.stored.extend(prior.stored);
    } else if input.facts.is_empty() {
        return Ok(());
    }
    let (_, saved) = release::plan_with_schedules(&input);
    input.stored = saved;
    let due = evaluate(&input, a).map(|x| x.0.max(waiting.floor.unwrap_or(i64::MIN)));
    let seq = watermark(c)?;
    let withheld_floor = if due.is_none() { waiting.floor } else { None };
    let candidate =
        Candidate { proof: Candidate::proof(source, a, seq, &input, withheld_floor)?, seq, input, withheld_floor };
    c.execute(
        &format!(
            "INSERT INTO {table}(source_id,audience_id,staged,due_at) VALUES(?1,?2,?3,?4)
 ON CONFLICT(source_id,audience_id) DO UPDATE SET staged=excluded.staged,due_at=excluded.due_at,
 released=CASE WHEN ?5 THEN NULL ELSE released END,needs_restage=0,quarantined=0"
        ),
        params![source, a.id(), serde_json::to_string(&candidate)?, due, waiting.discard_invalid_view],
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
    parse_released(source, a, &raw).map(Some)
}

fn parse_released(source: &str, a: Audience, raw: &str) -> Result<Released> {
    let released: Released<Box<RawValue>> = serde_json::from_str(raw)?;
    ensure!(released.validator == validator(source, a, &released.actions)?, "invalid identity validator");
    Ok(Released { validator: released.validator, actions: serde_json::from_str(released.actions.get())? })
}

struct Checked {
    candidate: Option<Candidate>,
    previous: Option<Released>,
}

fn check(source: &str, a: Audience, staged: Option<&str>, released: Option<&str>) -> Result<Checked> {
    let previous = released.map(|raw| parse_released(source, a, raw)).transpose()?;
    let candidate = staged.map(|raw| Candidate::parse(source, a, raw)).transpose()?;
    Ok(Checked { candidate, previous })
}

/// R2f2b drains this durable work list on the worker tick. Re-read access
/// and call stage in the same transaction. Only a successful stage clears it.
pub fn needs_restage(c: &Connection, space: bool) -> Result<Vec<(String, String)>> {
    let table = if space { Audience::Space("") } else { Audience::Viewer("") }.table();
    let mut st = c.prepare_cached(&format!(
        "SELECT source_id,audience_id FROM {table} WHERE needs_restage=1 ORDER BY source_id,audience_id"
    ))?;
    Ok(st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

/// A single commit covers the snapshot, all front/layer views, selector nulls,
/// counts and validator. Return invalidations only after commit, never pings.
pub fn process_due(c: &Connection, now: i64) -> Result<Vec<Notice>> {
    let tx = c.unchecked_transaction()?;
    let mut notices = Vec::new();
    let mut damaged = 0;
    for space in [false, true] {
        let audience = |id| if space { Audience::Space(id) } else { Audience::Viewer(id) };
        let table = audience("").table();
        let rows = tx
            .prepare_cached(&format!(
                "SELECT source_id,audience_id,staged,due_at,released FROM {table}
                 WHERE due_at<=?1 AND quarantined=0 AND needs_restage=0 ORDER BY due_at LIMIT 64"
            ))?
            .query_map([now], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (source, id, raw, due, old) in rows {
            let a = if space { Audience::Space(&id) } else { Audience::Viewer(&id) };
            let Ok(Checked { candidate: Some(candidate), previous }) = check(&source, a, Some(&raw), old.as_deref())
            else {
                tx.execute(
                    &format!("UPDATE {table} SET quarantined=1 WHERE source_id=?1 AND audience_id=?2"),
                    params![source, id],
                )?;
                damaged += 1;
                continue;
            };
            let ready = evaluate(&candidate.input, a);
            let floor = ready.as_ref().map_or(due, |(fresh, _)| due.max(*fresh));
            let park = ready.is_none() || !candidate.current(&tx, &source, a)?;
            if park || floor > now {
                tx.execute(
                    &format!("UPDATE {table} SET due_at=?3,needs_restage=?4 WHERE source_id=?1 AND audience_id=?2"),
                    params![source, id, floor, park],
                )?;
                continue;
            }
            let (_, actions) = ready.expect("withheld revisions parked above");
            let validator = validator(&source, a, &actions)?;
            let unchanged = previous.is_some_and(|v| v.validator == validator);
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
    if damaged > 0 {
        tracing::warn!(damaged, "quarantined identity revisions");
    }
    Ok(notices)
}

/// Called on the migrated backup copy, including restores of older schemas
/// whose journal starts empty. Never seed an absent snapshot from projections.
pub fn verify(c: &Connection) -> Result<usize> {
    let mut damaged = 0;
    for is_space in [false, true] {
        let table = if is_space { Audience::Space("") } else { Audience::Viewer("") }.table();
        let mut st = c.prepare(&format!("SELECT source_id,audience_id,staged,released,quarantined FROM {table}"))?;
        let mut rows = st.query([])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let id: String = row.get(1)?;
            let a = if is_space { Audience::Space(&id) } else { Audience::Viewer(&id) };
            if row.get::<_, bool>(4)?
                || check(
                    &source,
                    a,
                    row.get::<_, Option<String>>(2)?.as_deref(),
                    row.get::<_, Option<String>>(3)?.as_deref(),
                )
                .is_err()
            {
                damaged += 1;
            }
        }
    }
    let mut st = c.prepare("SELECT manifest FROM identity_companion_stage")?;
    for raw in st.query_map([], |r| r.get::<_, String>(0))? {
        let raw = raw?;
        if !serde_json::from_str::<Vec<String>>(&raw)
            .is_ok_and(|ids| manifest_ok(&ids.iter().map(String::as_str).collect::<Vec<_>>()))
        {
            damaged += 1;
        }
    }
    if damaged > 0 {
        tracing::warn!(damaged, "backup contains damaged identity journal rows");
    }
    Ok(damaged)
}
