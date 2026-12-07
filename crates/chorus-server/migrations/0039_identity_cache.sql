-- ACCESS-0 (docs/ACCESS.md §4.3, §7; IDENTITY §1.7, §3.3; D-448): the per-account identity
-- resolver's invalidation counters, the DB-wide generation token every in-process cache key carries,
-- and the per-space chat revision.
--
-- `identity_cache` holds what the projector bumped last, never a resolved answer: `(config_seq,
-- config_op_id)` for an op that changes the resolver's `Config` (members, groups, states, relations, a
-- `pref.set` of an identity pref), `(presence_seq, presence_op_id)` for a front op. A missing row reads
-- as `(0, '', 0, '')`. `config` stays NULL in slice 0: `Db::read()` runs under `PRAGMA query_only = ON`
-- and must never write it, so the resolved `Config` lives in the process LRU only.
--
-- Projected like every row: derived (the log rebuilds the counters), so a rebuild clears it and the
-- data-location registry names it; `backup::verify_rebuild` skips it (a lazy cache may be cold).
CREATE TABLE IF NOT EXISTS identity_cache (
    account_id TEXT PRIMARY KEY,
    version INTEGER NOT NULL DEFAULT 0,
    config_seq INTEGER NOT NULL DEFAULT 0,
    config_op_id TEXT NOT NULL DEFAULT '',
    presence_seq INTEGER NOT NULL DEFAULT 0,
    presence_op_id TEXT NOT NULL DEFAULT '',
    config TEXT
) WITHOUT ROWID;

-- The `Chats` revision of a space: stage 4 reads a channel's own list and its thread parent channel's,
-- so a `channel.*` op or a late parent message changes exactly its space's chats. Read by
-- `identity_load::SPACE_FOR_POLICY` (one extra pair of columns, no extra query) and bumped in the op's
-- transaction.
--
-- The table is rebuilt (rather than `ALTER TABLE space ADD COLUMN`) so this migration is replayable:
-- the tests that simulate "a database one migration behind" rewind `server_meta.schema_version` and
-- migrate again, and an ALTER would fail on the columns' second creation. Replaying is otherwise a
-- no-op: `CREATE ... IF NOT EXISTS` on a table the replay renamed back to `space` makes it fresh, the
-- explicit column lists copy nothing new, and the defaults reset the revision to `(0, '')`.
CREATE TABLE IF NOT EXISTS space_0039 (
    id TEXT PRIMARY KEY,
    kind TEXT CHECK (kind IS NULL OR kind IN ('internal','shared','dm')),
    owner_account_id TEXT NOT NULL,
    name TEXT, icon TEXT, color TEXT, description TEXT,
    settings TEXT NOT NULL DEFAULT '{}',
    roles TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL, deleted_at INTEGER, clocks TEXT NOT NULL DEFAULT '{}',
    roles_hlc TEXT, roles_op TEXT,
    chats_seq INTEGER NOT NULL DEFAULT 0,
    chats_op_id TEXT NOT NULL DEFAULT ''
);
INSERT INTO space_0039 (id, kind, owner_account_id, name, icon, color, description, settings, roles,
                        created_at, deleted_at, clocks, roles_hlc, roles_op)
    SELECT id, kind, owner_account_id, name, icon, color, description, settings, roles,
           created_at, deleted_at, clocks, roles_hlc, roles_op FROM space;
DROP TABLE space;
ALTER TABLE space_0039 RENAME TO space;
