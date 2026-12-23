-- I2a2a (IDENTITY §8.2–§8.7, D-544): unproven op provenance + durable held-evidence ledger.
-- Requires integration changes including 0048_identity_release.sql first.
ALTER TABLE op ADD COLUMN unproven INTEGER NOT NULL DEFAULT 0 CHECK(unproven IN (0, 1));
CREATE INDEX IF NOT EXISTS op_unproven_scope ON op(scope, seq) WHERE restored = 1 OR unproven = 1;
CREATE INDEX IF NOT EXISTS op_holds_on_scope ON op(scope, seq)
    WHERE status = 'applied' AND kind = 'pref.set'
      AND json_valid(payload) AND json_extract(payload, '$.key') = 'identity.holds_on';
CREATE INDEX IF NOT EXISTS op_remap_scope ON op(scope, seq)
    WHERE status = 'applied' AND kind IN ('remap.create', 'remap.reverse');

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
