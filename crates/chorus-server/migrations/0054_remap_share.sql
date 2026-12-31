-- D-565, D-566, D-567 (I3x, A2): server-only register of shared simple remaps and per-reader
-- release state. Outside projections, sync and exports; cleared on restore.
CREATE TABLE IF NOT EXISTS remap_share (
    account_id TEXT NOT NULL,
    remap_id   TEXT NOT NULL,
    revision   TEXT NOT NULL,
    state      TEXT NOT NULL CHECK (state IN ('on', 'off')),
    from_id    TEXT,
    to_id      TEXT,
    audience   TEXT CHECK (audience IS NULL OR json_valid(audience)),
    changed_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, remap_id),
    CHECK (
        (state = 'on' AND from_id IS NOT NULL AND to_id IS NOT NULL AND audience IS NOT NULL)
        OR (state = 'off' AND from_id IS NULL AND to_id IS NULL AND audience IS NULL)
    )
) STRICT;

CREATE INDEX IF NOT EXISTS remap_share_live
    ON remap_share(account_id)
    WHERE state = 'on';

CREATE TABLE IF NOT EXISTS remap_share_reader (
    account_id  TEXT NOT NULL,
    remap_id    TEXT NOT NULL,
    reader_id   TEXT NOT NULL,
    accepted_at INTEGER NOT NULL,
    draws       TEXT NOT NULL CHECK (json_valid(draws)),
    due_at      INTEGER NOT NULL,
    released_at INTEGER,
    PRIMARY KEY (account_id, remap_id, reader_id)
) STRICT;

CREATE INDEX IF NOT EXISTS remap_share_reader_released
    ON remap_share_reader(reader_id, account_id)
    WHERE released_at IS NOT NULL;
