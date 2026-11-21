-- Unfinished proofs in `blob_holder` must behave like unfinished uploads in `blob_upload` so an
-- unreadable stored blob cannot be distinguished from an absent hash (D-119, R4 Hyd-1): `size` is
-- the caller's declared total (never the stored blob's true size) for quota reservations, HEAD
-- offsets and changed-total conflicts, and `stored_at` lets the expiry sweep drop abandoned proofs
-- instead of leaking open-upload slots for ever. (Number provisional, like 0030-0034.)
ALTER TABLE blob_holder ADD COLUMN size INTEGER NOT NULL DEFAULT 0;
ALTER TABLE blob_holder ADD COLUMN stored_at INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS blob_holder_incomplete_account
  ON blob_holder(account_id) WHERE NOT is_complete;
CREATE INDEX IF NOT EXISTS blob_holder_incomplete_sweep
  ON blob_holder(stored_at, hash, account_id) WHERE NOT is_complete;
