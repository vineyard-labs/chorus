-- I2a2c step 8 (IDENTITY §8.7, D-553): the purged ops of an account's held ledger. They go out with the
-- account's held evidence, so with every switch; without this the whole log was read again after each purge.
-- held::purged_where repeats this condition word for word, or SQLite does not use the index.
CREATE INDEX IF NOT EXISTS op_purged_ledger ON op(scope, seq)
    WHERE status = 'applied' AND (kind GLOB 'front.*' OR kind GLOB 'remap.*' OR kind = 'pref.set')
      AND (json_valid(payload) AND coalesce(json_extract(payload, '$.purged'), 0) = 1);
