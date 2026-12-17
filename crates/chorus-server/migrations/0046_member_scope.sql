-- D-119 / SPEC §9 (I-S2, 2026-12-17): `ingest::foreign_scope` asks whether an earlier applied op
-- on a member entity exists in another scope. A member's same-scope `member.set` history made the
-- plain `scope <> ?` scan grow with every edit; this member-only partial covering index serves the
-- two ordered ranges (`scope < ?` and `scope > ?`) without table lookups. The kind list must match
-- `ingest::kinds_writing("member")` in catalogue order (tested in ingest::member_scope_tests).
CREATE INDEX IF NOT EXISTS op_member_scope ON op(entity_id, scope, status, kind) WHERE status = 'applied' AND kind IN ('member.create', 'member.set', 'member.archive', 'member.unarchive', 'member.delete', 'member.restore');
