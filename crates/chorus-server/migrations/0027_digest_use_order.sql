-- Derived only; upgrades and reruns start empty, filled lazily by full replicas.
-- A (scope, account) pair now keeps its full row plus up to four D-075 cutoffs; `used_at` orders
-- those cutoffs so a fifth evicts the least recently used one. The counter is per pair (the
-- largest value stored for it plus one), which is all the eviction order needs. Safe to run
-- twice: every statement either replaces or empties the disposable table.
DROP TABLE IF EXISTS scope_digest;
CREATE TABLE IF NOT EXISTS scope_digest (
    scope TEXT NOT NULL,
    account_id TEXT NOT NULL,
    window_at INTEGER NOT NULL, -- i64::MIN = full; up to four other cutoffs per pair
    used_at INTEGER NOT NULL DEFAULT 0, -- per-pair recency of a window cutoff; the full row is never evicted
    op_count INTEGER NOT NULL CHECK (op_count >= 0),
    xor BLOB NOT NULL CHECK (length(xor) = 16),
    at_seq INTEGER NOT NULL,
    PRIMARY KEY (scope, account_id, window_at)
) WITHOUT ROWID;
DELETE FROM scope_digest;
