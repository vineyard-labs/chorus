-- Derived only; upgrades and reruns start empty, filled lazily by full replicas.
CREATE TABLE IF NOT EXISTS scope_digest (
    scope TEXT NOT NULL,
    account_id TEXT NOT NULL,
    window_at INTEGER NOT NULL, -- i64::MIN = full; at most one other cutoff per pair
    op_count INTEGER NOT NULL CHECK (op_count >= 0),
    xor BLOB NOT NULL CHECK (length(xor) = 16),
    at_seq INTEGER NOT NULL,
    PRIMARY KEY (scope, account_id, window_at)
) WITHOUT ROWID;
DELETE FROM scope_digest;
-- Late public sends must find earlier reactions as well as message_id references (0005).
CREATE INDEX IF NOT EXISTS op_target_ref ON op(json_extract(payload, '$.target_id'))
    WHERE json_extract(payload, '$.target_id') IS NOT NULL;
CREATE INDEX IF NOT EXISTS channel_parent_message ON channel(parent_message_id)
    WHERE parent_message_id IS NOT NULL;
-- Historical thread creates retain their own parent in the visibility rule.
CREATE INDEX IF NOT EXISTS op_parent_ref ON op(json_extract(payload, '$.parent_message_id'))
    WHERE json_extract(payload, '$.parent_message_id') IS NOT NULL;
