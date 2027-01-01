//! One decision for admission, release and every live read (D-566).
use super::*;
use crate::{notifier, profiles, space_fronts};
use chorus_core::notify::{self, Audience, Ceiling, DelayRange, MemberPolicy};

pub(super) struct Live<'a> {
    pub owner: &'a str,
    pub id: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    pub audience: &'a Value,
}

pub(super) struct ReaderRights {
    pub fronts: bool,
    pub strip: bool,
    pub delays: Vec<(DelayRange, DelayRange)>,
}

/// Only the recorded id keys the result. No replacement id crosses this boundary.
#[derive(Debug, PartialEq, Eq)]
pub struct SharedName {
    pub name: String,
    pub fronts: bool,
    pub strip: bool,
}

impl SharedName {
    /// Only the released name crosses over. Mentions still address the recorded chat author.
    pub(crate) fn apply_card(&self, card: &mut serde_json::Value) {
        for field in ["name", "display_name"] {
            card[field] = serde_json::json!(self.name);
        }
        for field in ["color", "avatar_blob", "pronouns"] {
            card[field] = serde_json::Value::Null;
        }
        card["sigils"] = serde_json::json!([]);
    }
}

#[derive(Default)]
struct Paths {
    follows: Vec<(Ceiling, BTreeSet<String>)>,
    spaces: Vec<DelayRange>,
}

/// Loaded once per share in the caller's snapshot, including for a group of many readers.
pub(super) struct Snapshot<'a> {
    owner: &'a str,
    to: &'a str,
    audience: &'a Value,
    visibility: Vec<Value>,
    pub name: String,
    policies: BTreeMap<String, MemberPolicy>,
    default: Ceiling,
    paths: BTreeMap<String, Paths>,
}

impl<'a> Snapshot<'a> {
    pub fn load(conn: &Connection, share: &Live<'a>, reader: Option<&str>) -> anyhow::Result<Option<Self>> {
        let Live { owner, from, to, audience, .. } = *share;
        let mut visibility = Vec::new();
        let mut policies = BTreeMap::new();
        let mut name = String::new();
        let mut st = conn.prepare_cached(
            "SELECT visibility,notify_policy,display_name,name FROM member
            WHERE account_id=?1 AND id=?2 AND archived_at IS NULL AND deleted_at IS NULL",
        )?;
        for id in [from, to] {
            let mut rows = st.query([owner, id])?;
            let Some(row) = rows.next()? else { return Ok(None) };
            visibility.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
            policies.insert(id.to_owned(), serde_json::from_str(&row.get::<_, String>(1)?)?);
            if id == to {
                name = profiles::shown_name(row.get(2)?, row.get(3)?).unwrap_or_default();
            }
        }
        let base = notifier::default_ceiling(conn, owner)?;
        let default = notify::effective_ceiling(&base, &[], &json!({}));
        let mut paths = BTreeMap::<String, Paths>::new();
        for follow in notifier::active_follows_for(conn, owner, reader)? {
            let path = notifier::ceiling_with_default(conn, owner, &follow, &base)?;
            paths.entry(follow.follower).or_default().follows.push(path);
        }
        for (id, delay) in space_fronts::sharing_readers(conn, owner, reader)? {
            paths.entry(id).or_default().spaces.push(delay);
        }
        Ok(Some(Self { owner, to, audience, visibility, name, policies, default, paths }))
    }

    pub fn readers(&self) -> impl Iterator<Item = &String> {
        self.paths.keys()
    }

    pub fn extras(&self) -> Vec<DelayRange> {
        self.policies.values().filter_map(|p| p.extra_delay_range).collect()
    }
}

pub(super) fn rights(conn: &Connection, share: &Snapshot<'_>, reader: &str) -> anyhow::Result<Option<ReaderRights>> {
    if reader == share.owner {
        return Ok(None);
    }
    let Some(paths) = share.paths.get(reader) else { return Ok(None) };
    let viewer = profiles::Viewer::of(conn, reader, share.owner)?;
    if !viewer.allows(share.audience) || !share.visibility.iter().all(|v| viewer.allows(v)) {
        return Ok(None);
    }
    let visible = |ceiling, follower_buckets| {
        Audience { ceiling, follower_buckets, policies: &share.policies }.member_rules(share.to).visible
    };
    let mut delays = Vec::new();
    let mut fronts = false;
    for (c, buckets) in &paths.follows {
        if notifier::permits_reveal(c) {
            delays.push((c.delay, c.extra_delay));
            fronts |= visible(c, buckets);
        }
    }
    let c = &share.default;
    let strip = !paths.spaces.is_empty() && notifier::permits_reveal(c) && visible(c, &BTreeSet::new());
    // A path can lengthen the wait even when it cannot announce the replacement.
    delays.extend(paths.spaces.iter().map(|&d| (d, c.extra_delay)));
    Ok((fronts || strip).then_some(ReaderRights { fronts, strip, delays }))
}

pub fn names(conn: &Connection, reader: &str, owner: &str) -> anyhow::Result<BTreeMap<String, SharedName>> {
    let mut out = BTreeMap::new();
    if !is_enabled() || reader == owner {
        return Ok(out);
    }
    let mut st = conn.prepare_cached(
        "SELECT s.remap_id,s.from_id,s.to_id,s.audience
        FROM remap_share_reader r JOIN remap_share s USING(account_id,remap_id)
        WHERE r.reader_id=?1 AND r.account_id=?2 AND r.released_at IS NOT NULL AND s.state='on'",
    )?;
    let mut rows = st.query([reader, owner])?;
    while let Some(row) = rows.next()? {
        let (id, from, to): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let audience = serde_json::from_str(&row.get::<_, String>(3)?)?;
        let live = Live { owner, id: &id, from: &from, to: &to, audience: &audience };
        if let Some(snapshot) = Snapshot::load(conn, &live, Some(reader))?
            && let Some(r) = rights(conn, &snapshot, reader)?
        {
            let shown = SharedName { name: snapshot.name, fronts: r.fronts, strip: r.strip };
            out.insert(from, shown);
        }
    }
    Ok(out)
}
