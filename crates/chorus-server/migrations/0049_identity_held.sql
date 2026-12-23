-- I2a2a (IDENTITY §8.2–§8.7, D-544): unproven op provenance + durable held-evidence ledger.
-- Requires integration changes including 0048_identity_release.sql first.
ALTER TABLE op ADD COLUMN unproven INTEGER NOT NULL DEFAULT 0 CHECK(unproven IN (0, 1));
CREATE INDEX IF NOT EXISTS op_unproven_scope ON op(scope, seq) WHERE restored = 1 OR unproven = 1;
CREATE INDEX IF NOT EXISTS op_holds_on_scope ON op(scope, seq)
    WHERE status = 'applied' AND kind = 'pref.set'
      AND json_valid(payload) AND json_extract(payload, '$.key') = 'identity.holds_on';
-- The held ledger's frontier (held::load_frontier): remaps, and front ops that are not v1 or not proven.
-- held::HELD_FRONTIER_WHERE repeats this condition word for word, or SQLite does not use the index.
CREATE INDEX IF NOT EXISTS op_held_frontier ON op(scope, seq)
    WHERE status = 'applied' AND (kind IN ('remap.create', 'remap.reverse')
        OR (kind GLOB 'front.*' AND (v <> 1 OR restored = 1 OR unproven = 1)));
-- The corrections of a front op (amend, retract, unretract), by the op they correct. Op ids only.
-- Not per account: the loader checks the scope of what it finds.
CREATE INDEX IF NOT EXISTS op_front_target ON op(json_extract(payload, '$.target_op_id'))
    WHERE status = 'applied' AND kind GLOB 'front.*' AND json_extract(payload, '$.target_op_id') IS NOT NULL;

CREATE TABLE IF NOT EXISTS identity_ledger_checkpoint (
    account_id      TEXT PRIMARY KEY,
    t_held_op       TEXT,
    t_held          INTEGER,
    t_held_unproven INTEGER NOT NULL DEFAULT 0 CHECK(t_held_unproven IN (0, 1)),
    through_seq     INTEGER,
    rules           INTEGER NOT NULL,
    integrity_hash  TEXT NOT NULL,
    quarantined     INTEGER NOT NULL DEFAULT 0 CHECK(quarantined IN (0, 1)),
    CHECK((t_held_op IS NULL) = (t_held IS NULL)),
    CHECK(t_held IS NULL OR t_held > 0),
    CHECK(t_held_op IS NOT NULL OR t_held_unproven = 0)
);
CREATE TABLE IF NOT EXISTS front_held (
    account_id    TEXT NOT NULL,
    item_id       TEXT NOT NULL,
    op_id         TEXT NOT NULL,
    kind          TEXT NOT NULL,
    front_id      TEXT,
    reason        TEXT NOT NULL CHECK(reason IN ('late','locked','unsettled','lineage','restored')),
    detail        TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(detail)),
    decided_by    TEXT NOT NULL,
    at_ingest     INTEGER NOT NULL DEFAULT 0 CHECK(at_ingest IN (0, 1)),
    applied       INTEGER NOT NULL DEFAULT 0 CHECK(applied IN (0, 1)),
    resolution    TEXT CHECK(resolution IS NULL OR resolution IN ('apply','discard','hold','replaced','erase')),
    resolution_op TEXT,
    by            TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(by)),
    resolved_hlc  TEXT,
    PRIMARY KEY(account_id, item_id)
);
CREATE INDEX IF NOT EXISTS front_held_op ON front_held(account_id, op_id);
CREATE TABLE IF NOT EXISTS identity_ledger_win (
    account_id TEXT NOT NULL,
    op_id      TEXT NOT NULL,
    PRIMARY KEY(account_id, op_id)
);
-- What followers and spaces may see of an account's fronts while held review is on (I2a2a S2):
-- the two publication folds, each stored as front_system_cache stores its index. Derived, rebuilt by
-- held/publication.rs; `with_unproven` is NULL while both publication masks are equal. Holds front
-- and layer names (project::DERIVED, data_locations).
CREATE TABLE IF NOT EXISTS front_publication_cache (
    account_id       TEXT PRIMARY KEY,
    version          INTEGER NOT NULL,
    last_front_seq   INTEGER NOT NULL,
    masks            TEXT NOT NULL,
    without_unproven TEXT NOT NULL,
    with_unproven    TEXT
);
