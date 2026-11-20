-- A verified upload's rename into the shared path is attributed before it happens (review round 2,
-- Sol-1 / GLM-1). A crash between `fs::rename` and the `blob` row leaves this record with the file in
-- place and no blob row; only the account recorded here may finish the promotion. Without it, a
-- stale row of another account could adopt a file it never sent.
CREATE TABLE IF NOT EXISTS blob_promotion (
  hash       TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  size       INTEGER NOT NULL,
  mime       TEXT NOT NULL,
  at         INTEGER NOT NULL                       -- when the rename was recorded
);
