-- Part files whose row is gone but whose unlink failed (review round 2, Sol-7 / GLM-4): a purge
-- records every part of the account in the commit that deletes its rows, and a proof that makes a
-- part redundant records it when the unlink fails. The expiry sweep only walks rows, so without this
-- nothing would ever try those files again. Only the file name is kept; the sweep resolves it beside
-- the hash's stored path in the configured blob directory. (Number provisional, like 0030-0032: the
-- integration branch already has 0031 and 0033.)
CREATE TABLE IF NOT EXISTS blob_cleanup (
  hash       TEXT NOT NULL,
  account_id TEXT NOT NULL,                 -- the account whose part it was (not a foreign key: purged)
  name       TEXT NOT NULL,                 -- `<hash>.<account>.part` or the legacy `<hash>.part`
  at         INTEGER NOT NULL,
  PRIMARY KEY (hash, account_id, name)
);
