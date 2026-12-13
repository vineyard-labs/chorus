-- IDENTITY §3.3, step 1 slice I3a (D-520): a remap's rows, projected from `remap.create` and
-- `remap.reverse` like every row and rebuilt from the log (`project::DERIVED`). Structure only:
-- member ids, times, modes and choices. Step 1 stores no note (it is refused, §4.11) and every
-- remap is private. The release journal, card variant keys and tally cache wait for I3g/I3x.
--
-- Read through `chorus_core::identity::lineage::from_rows` only (D-443): the server's loader
-- (`remap::load`) hands it these rows, as a device's projection does.
--
-- `IF NOT EXISTS`, so the migration replays on a rewound database (`db.rs`'s replay tests).
CREATE TABLE IF NOT EXISTS remap (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  -- the create's fields; NULL until it arrives (a reversal may come first, offline)
  effective_at INTEGER,
  until_at INTEGER,
  scope TEXT CHECK (scope IN ('full', 'partial', 'local')),
  root_id TEXT,
  maintainer_id TEXT,
  visibility TEXT,                          -- as written; NULL: not given (only us, step 1)
  companion_ids TEXT NOT NULL DEFAULT '[]', -- §3.2's manifest, a JSON array of op ids
  created_at INTEGER,
  hlc TEXT,                                 -- the create's: §4.2's total order
  op_id TEXT,                               -- the create; a second one is refused at ingest
  -- the winning `remap.reverse`: greatest HLC, smallest op id on an equal one (§4.7)
  reversed_at INTEGER,
  reversed_hlc TEXT,
  reversed_op TEXT
);
CREATE INDEX IF NOT EXISTS remap_account ON remap (account_id, effective_at);

CREATE TABLE IF NOT EXISTS remap_entry (
  remap_id TEXT NOT NULL,
  entry_id TEXT NOT NULL,
  position INTEGER NOT NULL,                -- the entry's place in the payload
  mode TEXT NOT NULL CHECK (mode IN ('dormant', 'recreated', 'replaced', 'shared', 'unknown', 'ended')),
  past TEXT NOT NULL CHECK (past IN ('keep', 'heirs', 'both')),
  counts TEXT NOT NULL CHECK (counts IN ('merged', 'split')),
  handles TEXT NOT NULL CHECK (handles IN ('keep', 'pass')),
  PRIMARY KEY (remap_id, entry_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS remap_member (
  remap_id TEXT NOT NULL,
  entry_id TEXT NOT NULL,
  side TEXT NOT NULL CHECK (side IN ('from', 'to')),
  member_id TEXT NOT NULL,
  position INTEGER NOT NULL,                -- the id's place on its side
  PRIMARY KEY (remap_id, entry_id, side, position)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS remap_member_member ON remap_member (member_id);
