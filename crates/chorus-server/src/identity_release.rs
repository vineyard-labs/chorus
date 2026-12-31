//! Durable, private release journal (IDENTITY §10.2). Inputs are complete,
//! audience-filtered revisions assembled by the access reader, never client JSON.
//! Only the released column is readable externally. No timer or read advances it.
use anyhow::{Result, ensure};
use chorus_core::identity::release::{self, Observable, PlanInput};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use crate::holds::{Holds, Part, Unit};

// ─── relations (R2f2b) ───────────────────────────────────────────────────────────────────────

/// One relation as a viewer was shown it at a release: only a row whose own audience and every
/// end reached that viewer, with nothing of a hidden end (a48).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasedRelation {
    pub id: String,
    pub from_member_id: String,
    pub to_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
}

/// The relations part of one viewer's released revision (`Observable::relations`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationView {
    #[serde(default)]
    pub rows: Vec<ReleasedRelation>,
    /// Directory `others` (§1.6): members a `one_shown` pair keeps out of this viewer's directory.
    #[serde(default)]
    pub others: BTreeSet<String>,
    /// The `one_shown` rows in force and reaching the viewer that `others` was computed from:
    /// with `rows`, the eligibility a last-row cleanup is judged on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub others_from: BTreeSet<String>,
}

impl RelationView {
    /// Never null, even when empty: a relations part present in a viewer's released revision
    /// replaces the account's baseline for that viewer, so a revision trimmed to nothing must stay
    /// distinguishable from one that never had a relations part. An account without relations
    /// never stages one (its view and its baseline are both empty), so it validates as before.
    fn value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    /// A malformed part reads as empty: fail closed.
    fn of(v: &Value) -> Self {
        if v.is_null() { Self::default() } else { serde_json::from_value(v.clone()).unwrap_or_default() }
    }
    fn ids(&self) -> BTreeSet<String> {
        self.rows.iter().map(|r| r.id.clone()).chain(self.others_from.iter().cloned()).collect()
    }
    fn observable(&self) -> Observable {
        Observable { relations: self.value(), ..Observable::default() }
    }
}

/// One relation as a profile shows it: the type's name, the target's card (an external row's
/// label) and the note.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownRelation {
    pub id: String,
    pub type_name: Option<String>,
    pub target: Value,
    pub note: Option<String>,
}

/// One of the owner's own live relationship rows, as the account's own views list it.
pub struct OwnRelation {
    pub id: String,
    pub to_kind: Option<String>,
    pub to_id: Option<String>,
    pub to_label: Option<String>,
    pub to_name: Option<String>,
    pub note: Option<String>,
    pub type_live: bool,
    pub type_id: Option<String>,
    pub type_name: Option<String>,
    pub inverse_name: Option<String>,
    pub symmetric: bool,
}

/// The owner's own live relationship rows of one member: the one live read for the account's
/// own views (its profile, the Journal profile). Never answer another account with it; they read
/// [`visible_relations`].
pub(crate) fn own_relations(c: &Connection, owner: &str, member: &str) -> Result<Vec<OwnRelation>> {
    let mut st = c.prepare_cached(concat!(
        "SELECT r.id, r.to_kind, r.to_id, r.to_label, r.note, r.type_id, t.name, t.inverse_name, t.is_symmetric, ",
        crate::profiles::shown_name_sql!("m."),
        ", t.id IS NOT NULL
         FROM relationship r
         LEFT JOIN relationship_type t ON t.id = r.type_id AND t.account_id = r.account_id AND t.deleted_at IS NULL
         LEFT JOIN member m ON r.to_kind = 'member' AND m.id = r.to_id AND m.account_id = r.account_id
         WHERE r.account_id = ?1 AND r.from_member_id = ?2 AND r.deleted_at IS NULL
         ORDER BY t.name, r.created_at, r.id",
    ))?;
    let rows = st
        .query_map(params![owner, member], |r| {
            Ok(OwnRelation {
                id: r.get(0)?,
                to_kind: r.get(1)?,
                to_id: r.get(2)?,
                to_label: r.get(3)?,
                note: r.get(4)?,
                type_id: r.get(5)?,
                type_name: r.get(6)?,
                inverse_name: r.get(7)?,
                symmetric: r.get::<_, Option<bool>>(8)?.unwrap_or(false),
                to_name: r.get(9)?,
                type_live: r.get(10)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The one external relation reader (IDENTITY_STEP2 §4, D-197): what `viewer` is shown of
/// `member`'s relations. The owner reads its live rows. Any other viewer reads only its last
/// released revision; current restrictions (a deleted or privatized row, a type deleted, an end
/// or the member closed) take rows away at once and never add one. No clock passes here.
pub fn visible_relations(c: &Connection, viewer: &str, owner: &str, member: &str) -> Result<Vec<ShownRelation>> {
    let rows: Vec<ReleasedRelation> = if viewer == owner {
        let mut rows: Vec<_> = own_relations(c, owner, member)?
            .into_iter()
            .filter(|r| r.type_live)
            .filter_map(|r| {
                Some(ReleasedRelation {
                    id: r.id,
                    from_member_id: member.into(),
                    to_kind: r.to_kind?,
                    to_id: r.to_id,
                    to_label: r.to_label,
                    note: r.note,
                    type_name: r.type_name,
                })
            })
            .collect();
        rows.sort_by(|a, b| (&a.type_name, &a.id).cmp(&(&b.type_name, &b.id)));
        rows
    } else {
        let v = crate::profiles::Viewer::of(c, viewer, owner)?;
        let mut rows = match released_part(c, owner, viewer)? {
            Some(part) => part.rows,
            None => baseline_rows(c, owner, viewer, &v)?,
        };
        rows.retain(|r| r.from_member_id == member);
        if rows.is_empty() || crate::profiles::visible_card(c, viewer, member)?.is_none() {
            return Ok(Vec::new());
        }
        let live = live_rows(c, owner, Some(member))?;
        rows.retain(|r| live.iter().any(|l| l.id == r.id && !l.deleted && l.type_live && v.allows(&l.visibility)));
        rows
    };
    let mut out = Vec::new();
    for r in rows {
        let target = if r.to_kind == "external" {
            let Some(label) = r.to_label.filter(|s| !s.trim().is_empty()) else { continue };
            json!({ "name": label })
        } else {
            let to = r.to_id.as_deref().unwrap_or_default();
            let Some(mid) = crate::profiles::target_member(c, &r.to_kind, to)? else { continue };
            let Some(card) = crate::profiles::visible_card(c, viewer, &mid)? else { continue };
            card
        };
        out.push(ShownRelation { id: r.id, type_name: r.type_name, target, note: r.note });
    }
    Ok(out)
}

/// Directory `others` as `viewer` last had it released for `owner` (a54: never moved by a switch
/// or a live edit, only by a release). Empty for the owner itself and for accounts without
/// `one_shown` relations.
pub fn released_others(c: &Connection, owner: &str, viewer: &str) -> Result<BTreeSet<String>> {
    if viewer == owner {
        return Ok(BTreeSet::new());
    }
    // the baseline has no `others`: before R2f2b the directory hid no member for a relation
    Ok(released_part(c, owner, viewer)?.map(|p| p.others).unwrap_or_default())
}

/// [`released_others`] for every account that has released anything to `viewer`, in one probe
/// (the target directory lists every account at once, D9). An account missing from the map has
/// released nothing to the viewer: its `others` is empty.
pub fn released_others_by_source(
    c: &Connection,
    viewer: &str,
) -> Result<std::collections::HashMap<String, BTreeSet<String>>> {
    let mut st = c.prepare_cached(
        "SELECT source_id, released FROM identity_release_viewer
         WHERE audience_id=?1 AND released IS NOT NULL AND source_id<>?1",
    )?;
    let mut rows = st.query([viewer])?;
    let mut out = std::collections::HashMap::new();
    while let Some(row) = rows.next()? {
        let source: String = row.get(0)?;
        let revision = row
            .get::<_, String>(1)
            .map_err(anyhow::Error::from)
            .and_then(|raw| parse_released(&source, Audience::Viewer(viewer), &raw));
        let others = relation_part(revision.map(Some)).unwrap_or_default().others;
        if !others.is_empty() {
            out.insert(source, others);
        }
    }
    Ok(out)
}

/// The relations part of the viewer's last released revision, or `None` when it has none yet (the
/// viewer then reads the account's baseline). A damaged revision reads as an empty part (fail
/// closed, never the baseline) and is restaged from trusted input by the worker.
fn released_part(c: &Connection, source: &str, viewer: &str) -> Result<Option<RelationView>> {
    Ok(relation_part(released_view(c, source, Audience::Viewer(viewer))))
}

fn relation_part(revision: Result<Option<Released>>) -> Option<RelationView> {
    let released = match revision {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "unreadable released identity revision");
            return Some(RelationView::default());
        }
    };
    released
        .and_then(|r| r.actions.into_iter().rev().find(|v| !v.observable.relations.is_null()))
        .map(|v| RelationView::of(&v.observable.relations))
}

// ─── the deploy baseline ────────────────────────────────────────────────────────────────────

/// The `audience_id` of an account's baseline row in `identity_release_viewer`: never an account
/// id, so no viewer reads, stages or is released through it.
const BASELINE: &str = "*baseline";

/// The `server_meta` key written, in the same transaction, when [`activate`] seeded every
/// account's baseline: from then on an account without a baseline row has an empty one.
pub const BASELINE_KEY: &str = "identity_relations_baseline_at";

/// One relation as every external viewer could see it when the release journal began (the
/// pre-R2f2b profile rule), with the audiences that must all still reach a viewer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct BaselineRow {
    #[serde(flatten)]
    rel: ReleasedRelation,
    /// The row's, its member's and its same-account end's audiences at activation, plus every
    /// different audience any of them has had since. A viewer must be in all of them, so a
    /// narrowing takes the row away at once and widening back never returns it: that is a new
    /// fact, released only to viewers with a reveal path (§15.25).
    gates: Vec<Value>,
    /// When the end is another account's member: its audience at activation. Its account judges
    /// it, so it is no gate of this account; instead any change to it, or that member closing,
    /// drops the row from the baseline for good (the baseline only ever loses rows, so the end
    /// opening again never returns it: that is a new fact, released only with a reveal path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end: Option<Value>,
}

/// The account's baseline (§15.25: what external viewers saw before the journal began is not a
/// new fact). Empty when absent or damaged (fail closed).
fn baseline(c: &Connection, source: &str) -> Result<Vec<BaselineRow>> {
    let released = match released_view(c, source, Audience::Viewer(BASELINE)) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "unreadable identity relation baseline");
            None
        }
    };
    Ok(released
        .and_then(|r| r.actions.into_iter().next())
        .and_then(|v| serde_json::from_value(v.observable.relations).ok())
        .unwrap_or_default())
}

/// The baseline rows whose every gate reaches `v`: what a viewer with no released relations part
/// is shown, before the current restrictions every read applies.
fn baseline_rows(
    c: &Connection,
    source: &str,
    viewer: &str,
    v: &crate::profiles::Viewer,
) -> Result<Vec<ReleasedRelation>> {
    let rows = baseline(c, source)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let hidden = c
        .prepare_cached("SELECT row_key FROM identity_baseline_hidden WHERE viewer_id=?1 AND source_id=?2")?
        .query_map(params![viewer, source], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(rows
        .into_iter()
        .filter(|b| !hidden.contains(&b.rel.id) && b.gates.iter().all(|g| v.allows(g)))
        .map(|b| b.rel)
        .collect())
}

fn write_baseline(c: &Connection, source: &str, rows: &[BaselineRow]) -> Result<()> {
    let a = Audience::Viewer(BASELINE);
    if rows.is_empty() {
        c.execute(
            "DELETE FROM identity_release_viewer WHERE source_id=?1 AND audience_id=?2",
            params![source, BASELINE],
        )?;
        return Ok(());
    }
    let actions = vec![View {
        front: None,
        eligible: rows.iter().map(|b| b.rel.id.clone()).collect(),
        observable: Observable { relations: serde_json::to_value(rows)?, ..Observable::default() },
    }];
    let released = Released { validator: validator(source, a, &actions)?, actions };
    c.execute(
        "INSERT INTO identity_release_viewer(source_id,audience_id,released) VALUES(?1,?2,?3)
         ON CONFLICT(source_id,audience_id) DO UPDATE SET released=excluded.released",
        params![source, BASELINE, serde_json::to_string(&released)?],
    )?;
    Ok(())
}

/// Seed every account's baseline from the relations external viewers could see under the
/// pre-R2f2b rules, once per database, atomically with [`BASELINE_KEY`]; then stage each seeded
/// account against it. Run at startup before anything is served, so deploying R2f2b takes no
/// relation away from anyone; a restart or a restore of a database already activated changes
/// nothing, and a restore of an older one is seeded from what it holds. True when it seeded.
pub fn activate(c: &Connection, now: i64) -> Result<bool> {
    if c.is_autocommit() {
        let tx = c.unchecked_transaction()?;
        let seeded = activate(&tx, now)?;
        tx.commit()?;
        return Ok(seeded);
    }
    if crate::db::meta(c, BASELINE_KEY)?.is_some() {
        return Ok(false);
    }
    let all: Vec<String> = c
        .prepare("SELECT id FROM account ORDER BY id")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut accounts = Vec::new();
    for source in all {
        // the relation rows through the one staging reader (no second relation query, D-443)
        let src = Source::load(c, &source)?;
        if src.rows.is_empty() {
            continue;
        }
        // the pre-R2f2b profile rule: a live `from_member_id` row of a live type; its audience,
        // its member's and its end's are judged per viewer, now by the gates
        let mut rows = Vec::new();
        for r in src.rows.iter().filter(|r| !r.deleted && r.type_live) {
            // an end of another account that is closed now was not shown: never seeded
            let end = match src.foreign_end(c, r)? {
                Some(None) => continue,
                Some(Some(audience)) => Some(audience),
                None => None,
            };
            if let (Some(rel), Some(gates)) = (src.released(r), src.gates(c, r)?) {
                rows.push(BaselineRow { rel, gates, end });
            }
        }
        write_baseline(c, &source, &rows)?;
        accounts.push(source);
    }
    crate::db::set_meta(c, BASELINE_KEY, &now.to_string())?;
    for source in &accounts {
        stage_relations(c, source, now)?;
    }
    Ok(true)
}

/// Keep the baseline to what current restrictions leave, at once: a row deleted, its type deleted,
/// its member or same-account end gone, its content edited (the old text is never shown again; the
/// new one is a new fact), or its other account's end closed or given another audience leaves it;
/// a changed audience of this account is added to its gates.
fn refresh_baseline(c: &Connection, source: &str, src: &Source) -> Result<()> {
    let old = baseline(c, source)?;
    if old.is_empty() {
        return Ok(());
    }
    let mut rows = Vec::new();
    for mut b in old.iter().cloned() {
        let Some(r) = src.rows.iter().find(|r| r.id == b.rel.id) else { continue };
        if r.deleted || !r.type_live || src.released(r).as_ref() != Some(&b.rel) {
            continue;
        }
        // another account's end must still be open with the audience it had at activation
        if src.foreign_end(c, r)? != b.end.clone().map(Some) {
            continue;
        }
        let Some(gates) = src.gates(c, r)? else { continue };
        for g in gates {
            if !b.gates.contains(&g) {
                b.gates.push(g);
            }
        }
        rows.push(b);
    }
    if rows != old {
        write_baseline(c, source, &rows)?;
    }
    Ok(())
}

/// The relations part of the waiting candidate, and whether access parked it.
fn staged_part(c: &Connection, source: &str, a: Audience) -> Result<(Option<RelationView>, bool)> {
    let row: Option<(Option<String>, bool)> = c
        .query_row(
            &format!("SELECT staged,needs_restage FROM {} WHERE source_id=?1 AND audience_id=?2", a.table()),
            params![source, a.id()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((staged, parked)) = row else { return Ok((None, false)) };
    let view = staged
        .and_then(|raw| Candidate::parse(source, a, &raw).ok())
        .and_then(|cand| cand.input.facts.into_iter().find(|f| f.id == RELATIONS_FACT))
        .map(|f| RelationView::of(&f.follower.current.relations));
    Ok((view, parked))
}

const RELATIONS_FACT: &str = "relations";

/// A live relationship row of the source account, read only to stage releases and to take away
/// what current restrictions no longer allow.
struct LiveRow {
    id: String,
    from: Option<String>,
    to_kind: Option<String>,
    to_id: Option<String>,
    to_label: Option<String>,
    note: Option<String>,
    visibility: Value,
    type_name: Option<String>,
    type_live: bool,
    since_at: Option<i64>,
    until_at: Option<i64>,
    deleted: bool,
    /// The row or its type may carry `one_shown` (an override, the type's own, or a template).
    one_shown: bool,
}

impl LiveRow {
    fn in_force(&self, at: i64) -> bool {
        self.since_at.is_none_or(|s| s <= at) && self.until_at.is_none_or(|u| at < u)
    }
}

fn live_rows(c: &Connection, owner: &str, member: Option<&str>) -> Result<Vec<LiveRow>> {
    let mut st = c.prepare_cached(
        "SELECT r.id,r.from_member_id,r.to_kind,r.to_id,r.to_label,r.note,r.visibility,t.name,t.id IS NOT NULL,
                r.since_at,r.until_at,r.deleted_at IS NOT NULL,
                r.one_shown IS NOT NULL OR t.one_shown IS NOT NULL OR t.template IS NOT NULL
         FROM relationship r
         LEFT JOIN relationship_type t ON t.id=r.type_id AND t.account_id=r.account_id AND t.deleted_at IS NULL
         WHERE r.account_id=?1 AND (?2 IS NULL OR r.from_member_id=?2) ORDER BY t.name,r.id",
    )?;
    let rows = st
        .query_map(params![owner, member], |r| {
            Ok(LiveRow {
                id: r.get(0)?,
                from: r.get(1)?,
                to_kind: r.get(2)?,
                to_id: r.get(3)?,
                to_label: r.get(4)?,
                note: r.get(5)?,
                visibility: crate::profiles::json_of(r.get(6)?),
                type_name: r.get(7)?,
                type_live: r.get(8)?,
                since_at: r.get(9)?,
                until_at: r.get(10)?,
                deleted: r.get(11)?,
                one_shown: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The other accounts with a relationship row ending at `member` of `account`, or at `account`
/// itself when this is its self member: whose baselines and views a change to that member must be judged against again.
/// With no particular member, a membership change affects every end in the account.
fn relations_ending_at(c: &Connection, account: &str, member: Option<&str>) -> Result<Vec<String>> {
    let mut st = c.prepare_cached(
        "SELECT account_id FROM relationship
         WHERE to_kind='member' AND to_id=?2 AND account_id<>?1 AND deleted_at IS NULL
         UNION
         SELECT account_id FROM relationship
         WHERE ?2 IS NULL AND to_kind='member' AND to_id IN (SELECT id FROM member WHERE account_id=?1)
           AND account_id<>?1 AND deleted_at IS NULL
         UNION
         SELECT account_id FROM relationship
         WHERE to_kind='account' AND to_id=?1 AND account_id<>?1 AND deleted_at IS NULL
           AND (?2 IS NULL OR EXISTS (SELECT 1 FROM member WHERE id=?2 AND account_id=?1 AND is_self))",
    )?;
    let sources = st.query_map(params![account, member], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(sources)
}

/// Whether `source` has any relationship row or relation journal row: the one probe that keeps
/// staging free for accounts without relations.
fn has_relations(c: &Connection, source: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM relationship WHERE account_id=?1)
             OR EXISTS(SELECT 1 FROM identity_release_viewer WHERE source_id=?1)",
        [source],
        |r| r.get(0),
    )?)
}

/// Everything about the source a relation snapshot needs, read once per staging pass.
struct Source {
    rows: Vec<LiveRow>,
    /// Live, unarchived members of the source and their profile audience.
    members: std::collections::HashMap<String, Value>,
    /// The account's identity config, only when a live row has `one_shown` (directory `others`).
    cfg: Option<chorus_core::identity::Config>,
}

impl Source {
    fn load(c: &Connection, source: &str) -> Result<Self> {
        let rows = live_rows(c, source, None)?;
        let mut st = c.prepare_cached(
            "SELECT id,visibility FROM member WHERE account_id=?1 AND deleted_at IS NULL AND archived_at IS NULL",
        )?;
        let members = st
            .query_map([source], |r| Ok((r.get::<_, String>(0)?, crate::profiles::json_of(r.get(1)?))))?
            .collect::<rusqlite::Result<_>>()?;
        let cfg = if rows.iter().any(|r| r.one_shown && !r.deleted) {
            Some(crate::access::identity::release_config(c, source)?)
        } else {
            None
        };
        Ok(Source { rows, members, cfg })
    }

    /// A v1 row as a relation list shows it, with nothing about who may see it.
    fn released(&self, r: &LiveRow) -> Option<ReleasedRelation> {
        Some(ReleasedRelation {
            id: r.id.clone(),
            from_member_id: r.from.clone()?,
            to_kind: r.to_kind.clone()?,
            to_id: r.to_id.clone(),
            to_label: r.to_label.clone(),
            note: r.note.clone(),
            type_name: r.type_name.clone(),
        })
    }

    /// The audiences that must all reach a viewer for `r` to be shown, as they are now: the row's,
    /// its member's and its end's when the end is a live member of this account. `None` when the
    /// member or a member end is gone. Another account's end is judged by its current card.
    fn gates(&self, c: &Connection, r: &LiveRow) -> Result<Option<Vec<Value>>> {
        let (Some(from), Some(kind)) = (r.from.as_deref(), r.to_kind.as_deref()) else { return Ok(None) };
        let Some(from_vis) = self.members.get(from) else { return Ok(None) };
        let mut gates = vec![r.visibility.clone(), from_vis.clone()];
        if kind != "external" {
            let Some(end) = crate::profiles::target_member(c, kind, r.to_id.as_deref().unwrap_or_default())? else {
                return Ok(None);
            };
            if let Some(vis) = self.members.get(&end) {
                gates.push(vis.clone());
            }
        }
        Ok(Some(gates))
    }

    /// `r`'s end when it is another account's member, as it is now: `Some(Some(audience))` while
    /// that member is live and unarchived, `Some(None)` when it is gone or archived (a member end
    /// of this account that is archived counts the same). `None` for an external end or a live
    /// member of this account, which [`Source::gates`] judges.
    fn foreign_end(&self, c: &Connection, r: &LiveRow) -> Result<Option<Option<Value>>> {
        let Some(kind) = r.to_kind.as_deref().filter(|k| *k != "external") else { return Ok(None) };
        let Some(end) = crate::profiles::target_member(c, kind, r.to_id.as_deref().unwrap_or_default())? else {
            return Ok(Some(None));
        };
        if self.members.contains_key(&end) {
            return Ok(None);
        }
        let audience = c
            .prepare_cached("SELECT visibility FROM member WHERE id=?1 AND deleted_at IS NULL AND archived_at IS NULL")?
            .query_row([&end], |r| Ok(crate::profiles::json_of(r.get(0)?)))
            .optional()?;
        Ok(Some(audience))
    }

    /// What `viewer` may be shown at `at` (live): rows whose audience, type, time bounds and every
    /// end reach the viewer (a48), and the directory `others` from a viewer-scoped config.
    fn snapshot(&self, c: &Connection, viewer: &str, v: &crate::profiles::Viewer, at: i64) -> Result<RelationView> {
        self.snapshot_with(c, viewer, v, Some(at))
    }

    /// The rows current restrictions allow, whatever their time bounds: a released row outside
    /// this set has lost its audience, type or an end and is taken away at once. A row that only
    /// ran out of time is not: a clock passing changes nothing external until a release.
    fn allowed(&self, c: &Connection, viewer: &str, v: &crate::profiles::Viewer) -> Result<BTreeSet<String>> {
        Ok(self.snapshot_with(c, viewer, v, None)?.rows.into_iter().map(|r| r.id).collect())
    }

    fn snapshot_with(
        &self,
        c: &Connection,
        viewer: &str,
        v: &crate::profiles::Viewer,
        timed: Option<i64>,
    ) -> Result<RelationView> {
        let open = |id: &str| self.members.get(id).is_some_and(|vis| v.allows(vis));
        let mut rows = Vec::new();
        for r in &self.rows {
            let (Some(from), Some(kind)) = (r.from.as_deref(), r.to_kind.as_deref()) else { continue };
            let in_force = timed.is_none_or(|at| r.in_force(at));
            if r.deleted || !r.type_live || !in_force || !v.allows(&r.visibility) || !open(from) {
                continue;
            }
            let end = if kind == "external" {
                r.to_label.as_deref().is_some_and(|s| !s.trim().is_empty())
            } else {
                match crate::profiles::target_member(c, kind, r.to_id.as_deref().unwrap_or_default())? {
                    None => false,
                    Some(mid) if self.members.contains_key(&mid) => open(&mid),
                    Some(mid) => crate::profiles::visible_card(c, viewer, &mid)?.is_some(),
                }
            };
            if end {
                rows.push(ReleasedRelation {
                    id: r.id.clone(),
                    from_member_id: from.into(),
                    to_kind: kind.into(),
                    to_id: r.to_id.clone(),
                    to_label: r.to_label.clone(),
                    note: r.note.clone(),
                    type_name: r.type_name.clone(),
                });
            }
        }
        let (others, others_from) = match (&self.cfg, timed) {
            (Some(cfg), Some(at)) => {
                let from = self
                    .rows
                    .iter()
                    .filter(|r| r.one_shown && !r.deleted && r.in_force(at) && v.allows(&r.visibility))
                    .map(|r| r.id.clone())
                    .collect();
                (self.others(cfg, v, at), from)
            }
            _ => (BTreeSet::new(), BTreeSet::new()),
        };
        Ok(RelationView { rows, others, others_from })
    }

    /// §1.6 `others` for a directory, from the viewer-scoped config core requires: every audience
    /// the viewer may see becomes public, every other one private, and only rows whose own
    /// audience reaches the viewer are eligible. Core does the rest.
    fn others(&self, base: &chorus_core::identity::Config, v: &crate::profiles::Viewer, at: i64) -> BTreeSet<String> {
        use chorus_core::identity::expand;
        let scoped = |a: &Value| if v.allows(a) { json!({ "mode": "server" }) } else { json!({ "mode": "private" }) };
        let mut cfg = base.clone();
        for m in cfg.members.values_mut() {
            m.visibility = scoped(&m.visibility);
        }
        for g in cfg.groups.values_mut() {
            g.visibility = scoped(&g.visibility);
        }
        for rm in cfg.lineage.remaps.iter_mut() {
            rm.visibility = Some(rm.visibility.as_ref().map_or_else(|| json!({ "mode": "private" }), scoped));
        }
        let rows: BTreeSet<String> =
            self.rows.iter().filter(|r| !r.deleted && v.allows(&r.visibility)).map(|r| r.id.clone()).collect();
        let open: Vec<String> = self
            .members
            .iter()
            .filter(|(_, vis)| v.allows(vis))
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let front = Default::default();
        expand::one_shown_external(
            &expand::Released { cfg: &cfg, rows: &rows, front: &front, at },
            expand::Surface::Directory { open: &open },
        )
    }

    /// Time bounds after `now`, earliest first: the instants a time-only release may need.
    fn boundaries(&self, now: i64) -> Vec<i64> {
        let mut at: BTreeSet<i64> = BTreeSet::new();
        for r in self.rows.iter().filter(|r| !r.deleted) {
            at.extend([r.since_at, r.until_at].into_iter().flatten().filter(|&b| b > now));
        }
        at.into_iter().collect()
    }

    /// Why rows the viewer had are gone, for a last-row cleanup.
    fn cleanup_reason(&self, gone: &BTreeSet<String>, at: i64) -> release::CleanupReason {
        use release::CleanupReason::*;
        let rows = self.rows.iter().filter(|r| gone.contains(&r.id));
        let mut reason = LastRowDeleted;
        for r in rows {
            if !r.deleted {
                reason = if r.until_at.is_some_and(|u| u <= at) { LastRowExpired } else { LastRowPrivatized };
            }
        }
        reason
    }
}

/// The ops after which a source's relation revisions are staged again: relation rows and types,
/// member and group audiences, buckets, remaps, and follows (which change who may see what).
fn touches_relations(kind: &str) -> bool {
    matches!(
        kind.split_once('.').map(|(family, _)| family),
        Some("relationship" | "reltype" | "member" | "group" | "bucket" | "follow" | "remap")
    )
}

/// Rejudge the changed account's gates, including historical ones, and its ends on other
/// accounts' rows. Restage those sources too, so even a viewer already released gets the new floor.
fn membership_changed(c: &Connection, owner: &str, viewers: &[String], sources: &mut BTreeSet<String>) -> Result<()> {
    let mut affected = relations_ending_at(c, owner, None)?;
    affected.push(owner.to_owned());
    let mut views = Vec::new();
    for source in affected {
        let rows = baseline(c, &source)?;
        if !rows.is_empty() && views.is_empty() {
            for viewer in viewers {
                views.push((viewer, crate::profiles::Viewer::of(c, viewer, owner)?));
            }
        }
        for &(viewer, ref v) in &views {
            if viewer == &source {
                continue;
            }
            for row in &rows {
                let denied = |g: &Value| {
                    matches!(g["mode"].as_str(), Some("followers" | "following" | "friends" | "buckets"))
                        && !v.allows(g)
                };
                let drop = if source == owner {
                    row.gates.iter().any(denied)
                } else if row.end.as_ref().is_some_and(denied) {
                    let id = row.rel.to_id.as_deref().unwrap_or_default();
                    match row.rel.to_kind.as_str() {
                        "account" => id == owner,
                        "member" => c
                            .prepare_cached("SELECT EXISTS(SELECT 1 FROM member WHERE id=?1 AND account_id=?2)")?
                            .query_row(params![id, owner], |r| r.get(0))?,
                        _ => false,
                    }
                } else {
                    false
                };
                if drop {
                    c.prepare_cached(
                        "INSERT INTO identity_baseline_hidden(source_id,row_key,viewer_id)
                         VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
                    )?
                    .execute(params![source, row.rel.id, viewer])?;
                }
            }
        }
        sources.insert(source);
    }
    Ok(())
}

fn rejudge_bucket(c: &Connection, o: &chorus_core::op::Op, sources: &mut BTreeSet<String>) -> Result<()> {
    let (Some(owner), Some(id)) = (o.scope.strip_prefix("account:"), o.entity()) else { return Ok(()) };
    let viewers = match o.kind.as_str() {
        "bucket.assign" | "bucket.unassign" => {
            o.payload["follower_account_id"].as_str().map(String::from).into_iter().collect()
        }
        "bucket.set" | "bucket.delete" => crate::profiles::bucket_assignees(c, id)?,
        _ => return Ok(()),
    };
    if !viewers.is_empty() {
        membership_changed(c, owner, &viewers, sources)?;
    }
    Ok(())
}

fn rejudge_membership(c: &Connection, o: &chorus_core::op::Op, sources: &mut BTreeSet<String>) -> Result<()> {
    if o.kind.starts_with("follow.")
        && let Some(id) = o.entity()
        && let Some((follower, target)) = c
            .query_row("SELECT follower_account_id,target_account_id FROM follow WHERE id=?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?
    {
        if matches!(o.kind.as_str(), "follow.request" | "follow.accept" | "follow.end") {
            membership_changed(c, &target, std::slice::from_ref(&follower), sources)?;
            membership_changed(c, &follower, std::slice::from_ref(&target), sources)?;
        }
        sources.extend([follower, target]);
    }
    if o.kind.starts_with("bucket.") {
        rejudge_bucket(c, o, sources)?;
    }
    Ok(())
}

/// A first assignment, reopened bucket or request pending at deploy can widen access without
/// an earlier removal op. Record the old restriction before projection. The post-projection
/// pass stages the return.
pub(crate) fn before_membership_change(c: &Connection, o: &chorus_core::op::Op) -> Result<()> {
    if matches!(o.kind.as_str(), "bucket.assign" | "bucket.set" | "follow.accept") {
        rejudge_membership(c, o, &mut BTreeSet::new())?;
    }
    Ok(())
}

/// After live ingest of `o` (never a rebuild or restore): stage the relation revision of every
/// account it changes, in the same transaction. A member op also changes every other account
/// with a relation ending at that member (or at its account): their baselines and views judge it.
pub fn on_op(c: &Connection, o: &chorus_core::op::Op, now: i64) -> Result<()> {
    on_ops(c, [o], now)
}

/// [`on_op`] for ops stored together, once every one is projected: each account they change is staged once.
pub fn on_ops<'a>(c: &Connection, ops: impl IntoIterator<Item = &'a chorus_core::op::Op>, now: i64) -> Result<()> {
    let mut sources = BTreeSet::new();
    for o in ops {
        if !touches_relations(&o.kind) {
            continue;
        }
        if let Some(account) = o.scope.strip_prefix("account:") {
            sources.insert(account.to_string());
        }
        rejudge_membership(c, o, &mut sources)?;
        if o.kind.starts_with("member.")
            && let (Some(account), Some(member)) = (o.scope.strip_prefix("account:"), o.entity())
        {
            sources.extend(relations_ending_at(c, account, Some(member))?);
        }
    }
    for source in sources {
        stage_relations(c, &source, now)?;
    }
    Ok(())
}

/// Stage `source`'s relation revision for every viewer with a permitted reveal path (§10.2,
/// D-197). A change at `now` is a new fact (a cleanup when the viewer's last row went); with
/// nothing changed now, the next time bound that changes the view is a time-only fact. No
/// permitted path means nothing new is ever released to that viewer (§15.25). One cheap probe
/// for accounts without relations: they stage nothing.
pub fn stage_relations(c: &Connection, source: &str, now: i64) -> Result<()> {
    if !has_relations(c, source)? {
        return Ok(());
    }
    if c.is_autocommit() {
        let tx = c.unchecked_transaction()?;
        stage_relations(&tx, source, now)?;
        return Ok(tx.commit()?);
    }
    let src = Source::load(c, source)?;
    // the baseline first: a viewer who has had no release reads it, as every staging pass below
    // takes it for that viewer's old view
    refresh_baseline(c, source, &src)?;
    let mut staged_for = BTreeSet::new();
    for (viewer, path) in crate::notifier::reveal_paths(c, source)? {
        if !path.permitted {
            continue;
        }
        staged_for.insert(viewer.clone());
        let a = Audience::Viewer(&viewer);
        let v = crate::profiles::Viewer::of(c, &viewer, source)?;
        // A removal of access cancels at once (§10.2): what was released and is no longer allowed
        // leaves the released revision now, so giving it back is a new fact with its own release.
        let allowed = src.allowed(c, &viewer, &v)?;
        let old = match released_part(c, source, &viewer)? {
            Some(old) if old.rows.iter().any(|r| !allowed.contains(&r.id)) => {
                trim_released(c, source, a, &allowed)?;
                released_part(c, source, &viewer)?.unwrap_or_default()
            }
            Some(old) => old,
            // no release yet: the baseline as this viewer reads it
            None => {
                let mut rows = baseline_rows(c, source, &viewer, &v)?;
                rows.retain(|r| allowed.contains(&r.id));
                RelationView { rows, ..RelationView::default() }
            }
        };
        let (pending, parked) = staged_part(c, source, a)?;
        let mut waiting = pending.clone().unwrap_or_else(|| old.clone());
        let now_view = src.snapshot(c, &viewer, &v, now)?;
        let (current, boundary) = if now_view != old && (now_view != waiting || parked) {
            (now_view, None)
        } else if now_view != old {
            // The waiting revision is still the right one.
            continue;
        } else {
            // Back to what was released: a waiting revision has nothing left to say, and the
            // next time bound that changes the view, if any, is a time-only fact.
            if pending.is_some() || parked {
                drop_staged(c, source, a)?;
                waiting = old.clone();
            }
            let mut found = None;
            for b in src.boundaries(now).into_iter().take(16) {
                let at_b = src.snapshot(c, &viewer, &v, b)?;
                if at_b != old {
                    found = Some((at_b, b));
                    break;
                }
            }
            match found {
                Some((view, b)) => (view, Some(b)),
                None => continue,
            }
        };
        let gone: BTreeSet<String> = old.ids().union(&waiting.ids()).cloned().collect();
        let cleanup = current.ids().is_empty() && !gone.is_empty();
        let cause = match (cleanup, boundary) {
            (true, _) => release::Cause::Cleanup,
            (false, Some(_)) => release::Cause::TimeBoundary,
            (false, None) => release::Cause::IdentityFact,
        };
        let fact = release::Fact {
            id: RELATIONS_FACT.into(),
            cause,
            cleanup_reason: cleanup.then(|| src.cleanup_reason(&gone, boundary.unwrap_or(now))),
            front: Some(release::BODY_FRONT.into()),
            accepted_at: now,
            occurred_at: None,
            boundary_at: boundary,
            boundary_condition: None,
            notify: Default::default(),
            member_extra: Vec::new(),
            draws: crate::notifier::fresh_draws(),
            path_draws: Default::default(),
            eligibility: release::Eligibility { old: old.ids(), pending: waiting.ids(), current: current.ids() },
            follower: release::Revision {
                old: old.observable(),
                pending: waiting.observable(),
                current: current.observable(),
            },
            spaces: Default::default(),
        };
        let input = PlanInput {
            settle_ms: chorus_core::notify::DEFAULT_SETTLE_MS,
            time_rules: Default::default(),
            paths: vec![path],
            spaces: Vec::new(),
            facts: vec![fact],
            pending: Vec::new(),
            stored: Vec::new(),
        };
        stage(c, source, a, input)?;
    }
    // A viewer who no longer has a permitted path keeps what was released (§10.2) but gets
    // nothing new: restrictions still take away, and anything waiting is dropped.
    let mut st = c.prepare_cached("SELECT audience_id FROM identity_release_viewer WHERE source_id=?1")?;
    let journal: Vec<String> = st.query_map([source], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for viewer in journal.iter().filter(|v| *v != BASELINE && !staged_for.contains(*v)) {
        let a = Audience::Viewer(viewer);
        let v = crate::profiles::Viewer::of(c, viewer, source)?;
        let allowed = src.allowed(c, viewer, &v)?;
        let lost = released_part(c, source, viewer)?.is_some_and(|p| p.rows.iter().any(|r| !allowed.contains(&r.id)));
        if lost {
            trim_released(c, source, a, &allowed)?;
        }
        drop_staged(c, source, a)?;
    }
    Ok(())
}

/// Take released relation rows outside `keep` out of the released revision, revalidated. Only
/// ever removes: `others` (a member coming back) and every other part are left as released.
fn trim_released(c: &Connection, source: &str, a: Audience, keep: &BTreeSet<String>) -> Result<()> {
    let Some(mut released) = released_view(c, source, a)? else { return Ok(()) };
    for view in released.actions.iter_mut().filter(|v| !v.observable.relations.is_null()) {
        let mut part = RelationView::of(&view.observable.relations);
        part.rows.retain(|r| keep.contains(&r.id));
        view.eligible.retain(|id| keep.contains(id));
        view.observable.relations = part.value();
    }
    let validator = validator(source, a, &released.actions)?;
    let released = Released { validator, actions: released.actions };
    c.execute(
        &format!("UPDATE {} SET released=?3 WHERE source_id=?1 AND audience_id=?2", a.table()),
        params![source, a.id(), serde_json::to_string(&released)?],
    )?;
    Ok(())
}

fn drop_staged(c: &Connection, source: &str, a: Audience) -> Result<()> {
    c.execute(
        &format!(
            "UPDATE {} SET staged=NULL,due_at=NULL,needs_restage=0 WHERE source_id=?1 AND audience_id=?2",
            a.table()
        ),
        params![source, a.id()],
    )?;
    Ok(())
}

/// The worker's identity-release tick, once, for a caller that is not the worker: a failure is its error, after every
/// other source had its turn.
pub fn tick(c: &Connection, now: i64) -> Result<Vec<Notice>> {
    crate::holds::alone(now, |holds| release_due(c, now, holds))
}

/// The worker's identity-release tick: restage parked revisions from current access, release what is due, then stage
/// each released source again so its next time bound is scheduled. A source that fails holds back only itself, and its
/// release and the staging after it are one: nothing else would come back to a bound that was not scheduled.
pub(crate) fn release_due(c: &Connection, now: i64, holds: &mut Holds) -> Result<Vec<Notice>> {
    quarantine_non_text_parked(c, Audience::Viewer("").table(), now, holds)?;
    let parked: BTreeSet<String> = parked_sources(c, Audience::Viewer("").table(), now, holds)?;
    for source in parked {
        let keys = [source];
        if !holds.holds(Part::Releases, &keys, now) {
            let unit = Unit { part: Part::Releases, account: &keys[0], keys: &keys };
            holds.run(c, now, &unit, || stage_relations(c, &keys[0], now))?;
        }
    }
    release_sources(c, now, holds, |source| stage_relations(c, source, now))
}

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
pub(crate) const PURGE_HIDDEN: &str = "DELETE FROM identity_baseline_hidden WHERE viewer_id=?1 OR source_id=?1";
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
            "SELECT kind,payload FROM op WHERE scope=?1 AND seq>?2 AND status='applied' AND kind NOT GLOB 'message.*'",
        )?;
        for scope in scopes {
            let mut rows = st.query(params![scope, self.seq])?;
            while let Some(row) = rows.next()? {
                let (kind, payload) = (row.get::<_, String>(0)?, serde_json::from_str(&row.get::<_, String>(1)?)?);
                if crate::notifier::policy_edit(&kind, &payload)
                    || (kind != "member.set" && crate::access::identity::changes_config(&kind, &payload))
                    || extra_access_edit(&kind, &payload)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

// Access changes left after policy and identity classification. A member rename
// invalidates the cache but only visibility and lock edits here require restaging.
fn extra_access_edit(kind: &str, payload: &serde_json::Value) -> bool {
    match kind {
        "member.set" => ["visibility", "field_visibility", "is_locked"].iter().any(|key| payload.get(key).is_some()),
        "account.set" | "front.define" | "front.layer" | "admin.purge" => true,
        _ => matches!(
            kind.split_once('.'),
            Some(("follow" | "space" | "identity" | "policy" | "time_rules" | "blend", _))
        ),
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

fn read_text_key(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<String>> {
    match row.get_ref(idx)? {
        rusqlite::types::ValueRef::Text(bytes) => Ok(std::str::from_utf8(bytes).ok().map(str::to_owned)),
        _ => Ok(None),
    }
}

fn quarantine_unreadable_key(c: &Connection, table: &str, rowid: i64, holds: &mut Holds, now: i64) -> Result<()> {
    let key = format!("row {table} {rowid}");
    let keys = [key];
    if holds.holds(Part::Releases, &keys, now) {
        return Ok(());
    }
    holds.run(c, now, &Unit { part: Part::Releases, account: "", keys: &keys }, || {
        tracing::warn!(table, rowid, "identity release row has unreadable key; quarantined");
        c.execute(&format!("UPDATE {table} SET quarantined=1,needs_restage=0 WHERE rowid=?1"), [rowid])?;
        Ok(())
    })?;
    Ok(())
}

fn quarantine_non_text_parked(c: &Connection, table: &str, now: i64, holds: &mut Holds) -> Result<()> {
    let mut st = c.prepare_cached(&format!(
        "SELECT rowid FROM {table} WHERE needs_restage=1 AND quarantined=0
         AND (typeof(source_id)!='text' OR typeof(audience_id)!='text') LIMIT 64"
    ))?;
    let rowids: Vec<i64> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for rowid in rowids {
        quarantine_unreadable_key(c, table, rowid, holds, now)?;
    }
    Ok(())
}

fn parked_sources(c: &Connection, table: &str, now: i64, holds: &mut Holds) -> Result<BTreeSet<String>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT rowid,source_id,audience_id FROM {table} WHERE needs_restage=1 AND quarantined=0
         AND typeof(source_id)='text' AND typeof(audience_id)='text' ORDER BY source_id,audience_id"
    ))?;
    let mut rows = st.query([])?;
    let mut sources = BTreeSet::new();
    let mut bad = Vec::new();
    while let Some(r) = rows.next()? {
        let rowid: i64 = r.get(0)?;
        match (read_text_key(r, 1)?, read_text_key(r, 2)?) {
            (Some(source), Some(_)) => {
                sources.insert(source);
            }
            _ => bad.push(rowid),
        }
    }
    drop(rows);
    drop(st);
    for rowid in bad {
        quarantine_unreadable_key(c, table, rowid, holds, now)?;
    }
    Ok(sources)
}

/// R2f2b drains this durable work list on the worker tick. Re-read access
/// and call stage in the same transaction. Only a successful stage clears it.
pub fn needs_restage(c: &Connection, space: bool) -> Result<Vec<(String, String)>> {
    let table = if space { Audience::Space("") } else { Audience::Viewer("") }.table();
    let mut st = c.prepare_cached(&format!(
        "SELECT rowid,source_id,audience_id FROM {table} WHERE needs_restage=1 AND quarantined=0
         AND typeof(source_id)='text' AND typeof(audience_id)='text' ORDER BY source_id,audience_id"
    ))?;
    let mut rows = st.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let rowid: i64 = r.get(0)?;
        match (read_text_key(r, 1)?, read_text_key(r, 2)?) {
            (Some(source), Some(audience)) => out.push((source, audience)),
            _ => tracing::warn!(table, rowid, "parked identity release row has unreadable key; skipped"),
        }
    }
    Ok(out)
}

/// [`tick`] without its staging.
pub fn process_due(c: &Connection, now: i64) -> Result<Vec<Notice>> {
    crate::holds::alone(now, |holds| release_sources(c, now, holds, |_| Ok(())))
}

/// Release what is due, each source whole or not at all with what `then` does after it. What is held back is not read,
/// so it takes none of the query's places.
fn release_sources(
    c: &Connection,
    now: i64,
    holds: &mut Holds,
    then: impl Fn(&str) -> Result<()>,
) -> Result<Vec<Notice>> {
    let held = serde_json::to_string(&holds.keys(Part::Releases, now))?;
    let mut due: BTreeMap<String, Vec<(bool, String)>> = BTreeMap::new();
    for space in [false, true] {
        let table = if space { Audience::Space("") } else { Audience::Viewer("") }.table();
        let mut bad_st = c.prepare_cached(&format!(
            "SELECT rowid FROM {table} WHERE due_at<=?1 AND quarantined=0 AND needs_restage=0
             AND (typeof(source_id)!='text' OR typeof(audience_id)!='text') LIMIT 64"
        ))?;
        let mut bad: Vec<i64> = bad_st.query_map([now], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(bad_st);
        let mut st = c.prepare_cached(&format!(
            "SELECT rowid,source_id,audience_id FROM {table} WHERE due_at<=?1 AND quarantined=0 AND needs_restage=0
             AND typeof(source_id)='text' AND typeof(audience_id)='text'
             AND source_id NOT IN (SELECT value FROM json_each(?2)) ORDER BY due_at LIMIT 64"
        ))?;
        let mut rows = st.query(params![now, held])?;
        while let Some(r) = rows.next()? {
            let rowid: i64 = r.get(0)?;
            match (read_text_key(r, 1)?, read_text_key(r, 2)?) {
                (Some(source), Some(audience)) => due.entry(source).or_default().push((space, audience)),
                _ => bad.push(rowid),
            }
        }
        drop(rows);
        drop(st);
        for rowid in bad {
            quarantine_unreadable_key(c, table, rowid, holds, now)?;
        }
    }
    let mut notices = Vec::new();
    for (source, audiences) in due {
        let work = || {
            let mut released = Vec::new();
            for (space, id) in &audiences {
                released.extend(release_one(
                    c,
                    &source,
                    if *space { Audience::Space(id) } else { Audience::Viewer(id) },
                    now,
                )?);
            }
            if !released.is_empty() {
                then(&source)?;
            }
            Ok(released)
        };
        let unit = Unit { part: Part::Releases, account: &source, keys: std::slice::from_ref(&source) };
        notices.extend(holds.run(c, now, &unit, work)?.into_iter().flatten());
    }
    Ok(notices)
}

/// A single commit covers the snapshot, all front/layer views, selector nulls,
/// counts and validator. Return invalidations only after commit, never pings.
fn release_one(c: &Connection, source: &str, a: Audience, now: i64) -> Result<Option<Notice>> {
    let (table, id) = (a.table(), a.id());
    let row = c
        .prepare_cached(&format!(
            "SELECT staged,due_at,released FROM {table}
             WHERE source_id=?1 AND audience_id=?2 AND due_at<=?3 AND quarantined=0 AND needs_restage=0"
        ))?
        .query_row(params![source, id, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((raw, due, old)): Option<(String, i64, Option<String>)> = row else { return Ok(None) };
    let Ok(Checked { candidate: Some(candidate), previous }) = check(source, a, Some(&raw), old.as_deref()) else {
        c.execute(
            &format!("UPDATE {table} SET quarantined=1 WHERE source_id=?1 AND audience_id=?2"),
            params![source, id],
        )?;
        tracing::warn!("quarantined an identity revision");
        return Ok(None);
    };
    let ready = evaluate(&candidate.input, a);
    let floor = ready.as_ref().map_or(due, |(fresh, _)| due.max(*fresh));
    let park = ready.is_none() || !candidate.current(c, source, a)?;
    if park || floor > now {
        c.execute(
            &format!("UPDATE {table} SET due_at=?3,needs_restage=?4 WHERE source_id=?1 AND audience_id=?2"),
            params![source, id, floor, park],
        )?;
        return Ok(None);
    }
    let (_, actions) = ready.expect("withheld revisions parked above");
    let validator = validator(source, a, &actions)?;
    let unchanged = previous.is_some_and(|v| v.validator == validator);
    let released = Released { validator: validator.clone(), actions };
    c.execute(
        &format!("UPDATE {table} SET released=?3,staged=NULL,due_at=NULL WHERE source_id=?1 AND audience_id=?2"),
        params![source, id, serde_json::to_string(&released)?],
    )?;
    let to = |here: bool| here.then(|| id.to_string());
    let space = matches!(a, Audience::Space(_));
    Ok((!unchanged).then(|| Notice { source: source.into(), viewer: to(!space), space: to(space), validator }))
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
