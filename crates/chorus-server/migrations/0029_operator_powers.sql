-- D-167 operator powers: suspension and a per-account file quota. Neither is an op in the log:
-- suspending an account must not change anything another account can see, and a quota is the
-- operator's setting, not the account's history. The log below records what the operator did so a
-- suspension or a quota change survives a backup/restore with its reason.
--
-- Safe to run twice (CREATE ... IF NOT EXISTS), and it never touches existing data.
CREATE TABLE IF NOT EXISTS account_operator (
  account_id      TEXT PRIMARY KEY,
  suspended_at    INTEGER,                    -- NULL: may write; else when it was suspended
  suspend_reason  TEXT NOT NULL DEFAULT '',
  quota_bytes     INTEGER,                    -- NULL: the [limits] blob_quota_mb default; 0: no limit
  quota_set_at    INTEGER                     -- when the override was written, NULL if never
);

CREATE TABLE IF NOT EXISTS operator_log (
  id          INTEGER PRIMARY KEY,
  at          INTEGER NOT NULL,
  account_id  TEXT NOT NULL,
  action      TEXT NOT NULL,                  -- suspend | resume | quota
  detail      TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS operator_log_account ON operator_log(account_id, at);
