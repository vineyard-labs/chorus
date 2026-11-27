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

-- A legacy upload that had claimed every byte may have renamed its file before the upgrade and left
-- no `blob` row (the old code finished that row by marking it complete). Attribute it to its
-- uploader, which was the only account that could have renamed it then (review round 2, Sol-2).
INSERT OR IGNORE INTO blob_promotion(hash, account_id, size, mime, at)
  SELECT hash, account_id, size, mime, stored_at FROM blob_upload WHERE legacy = 1 AND received = size;
