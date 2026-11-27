-- In-progress uploads belong to one account (D1's second review, finding 3): `blob` is shared by
-- hash once a file is complete (D-119), but two accounts may be sending the same bytes at once, each
-- with its own part file, offset and quota reservation.
CREATE TABLE IF NOT EXISTS blob_upload (
  hash        TEXT NOT NULL,
  account_id  TEXT NOT NULL,
  size        INTEGER NOT NULL,
  mime        TEXT NOT NULL,
  received    INTEGER NOT NULL DEFAULT 0,
  stored_at   INTEGER NOT NULL,                 -- last chunk received; expiry counts from it
  legacy      INTEGER NOT NULL DEFAULT 0,       -- started before this table, part at `<hash>.part`
  state       TEXT NOT NULL DEFAULT 'receiving',-- 'receiving' | 'verified' | 'renamed'
  PRIMARY KEY (hash, account_id)
);

CREATE INDEX IF NOT EXISTS blob_upload_account ON blob_upload(account_id);

-- Before this table, an unfinished upload was a row in `blob` keyed by hash, with its part at
-- `<hash>.part` (one account: another account's upload of the same hash was refused). Keep every
-- one of them (review round 2, Sol-2): deleting them lost an ordinary partial's reservation and its
-- bytes' cleanup, and - worse - a verified file whose rename had outrun the DB update (the old code
-- finished such a row by marking it complete) became unreadable and orphaned on disk. `legacy` lets
-- the server adopt the old part name; 0032 records the rename attribution for rows that claimed
-- every byte, so recovery can still finish them.
INSERT OR IGNORE INTO blob_upload(hash, account_id, size, mime, received, stored_at, legacy)
  SELECT hash, uploaded_by, size, mime, received, stored_at, 1
    FROM blob WHERE is_complete = 0;
DELETE FROM blob WHERE is_complete = 0;

-- In-progress proofs of another account's stored blob now stage in `blob_upload` identically to
-- new uploads (D-119, R5 Group A), so `blob_holder` stores completed holders only. Any unfinished
-- pre-0030 proof row held no on-disk bytes; clients restart from byte 0 on 404.
DELETE FROM blob_holder WHERE NOT is_complete;
