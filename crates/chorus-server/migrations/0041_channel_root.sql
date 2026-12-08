-- ACCESS-1b (docs/ACCESS.md §4.6, §7; D-442, D-463): every channel records the root channel of its
-- thread chain and its depth below it. A root channel is its own root at depth 0; a thread is its parent
-- message's channel's root, one level deeper, when that channel is placed in the same space within 32
-- levels; anything else stays NULL and fails closed. Derived from structural ids only (the thread's
-- `parent_message_id`, the parent message's `channel_id`, which a purge keeps on the op row, D-463), so
-- `project::rebuild` reproduces it (`access::chain::fill_roots`) and the projector keeps it current with a
-- whole-subtree late fill (`access::chain::{place_channel, place_waiting_on}`).
--
-- The table is rebuilt (rather than `ALTER TABLE channel ADD COLUMN`) so this migration is replayable, as
-- 0039 is: a replay copies the structural columns only, and `db::migrate` refills the root columns
-- (`access::chain::fill_roots`) in the same transaction, for this migration and every replay of it.
CREATE TABLE IF NOT EXISTS channel_0041 (
  id TEXT PRIMARY KEY,
  space_id TEXT,
  kind TEXT CHECK (kind IS NULL OR kind IN ('text','thread','member_dm')),
  category TEXT, name TEXT, topic TEXT, icon TEXT, color TEXT,
  parent_message_id TEXT,
  member_ids TEXT CHECK (member_ids IS NULL OR json_valid(member_ids)),
  settings TEXT NOT NULL DEFAULT '{}',
  sort_key TEXT,
  created_at INTEGER NOT NULL, archived_at INTEGER, deleted_at INTEGER,
  clocks TEXT NOT NULL DEFAULT '{}',
  avatar_blob TEXT,
  special TEXT CHECK (special IS NULL OR special IN ('handover','notes')),
  root_channel_id TEXT,
  depth INTEGER
);
INSERT INTO channel_0041 (id, space_id, kind, category, name, topic, icon, color, parent_message_id, member_ids,
                          settings, sort_key, created_at, archived_at, deleted_at, clocks, avatar_blob, special)
    SELECT id, space_id, kind, category, name, topic, icon, color, parent_message_id, member_ids,
           settings, sort_key, created_at, archived_at, deleted_at, clocks, avatar_blob, special FROM channel;
DROP TABLE channel;
ALTER TABLE channel_0041 RENAME TO channel;

CREATE INDEX IF NOT EXISTS channel_special ON channel(space_id, special) WHERE special IS NOT NULL;
CREATE INDEX IF NOT EXISTS channel_parent_message ON channel(parent_message_id)
    WHERE parent_message_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS channel_space ON channel(space_id);
-- ACCESS.md §4.6: the threads under one root; and, for the late fill, the channel a purged send's
-- tombstone keeps (D-463), over purged sends only, so a channel placed late finds the threads waiting
-- under its erased messages without scanning the log.
CREATE INDEX IF NOT EXISTS channel_root ON channel(root_channel_id);
CREATE INDEX IF NOT EXISTS op_purged_send_channel ON op(json_extract(payload, '$.channel_id'))
    WHERE kind IN ('message.send', 'message.forward')
      AND (json_valid(payload) AND coalesce(json_extract(payload, '$.purged'), 0) = 1);
