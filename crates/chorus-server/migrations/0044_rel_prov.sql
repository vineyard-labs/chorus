-- IDENTITY §3.6, §5.3 step 2 (R2a1): replay-derived creation/link provenance and separate
-- explicit legacy Contains target/tombstone columns, plus canonical pref tie-break op_id.
ALTER TABLE relationship ADD COLUMN created_seq INTEGER;
ALTER TABLE relationship ADD COLUMN created_hlc TEXT;
ALTER TABLE relationship ADD COLUMN link_hlc TEXT;
ALTER TABLE relationship ADD COLUMN link_op_id TEXT;
ALTER TABLE relationship ADD COLUMN explicit_ends TEXT;
ALTER TABLE relationship ADD COLUMN explicit_deleted INTEGER;
ALTER TABLE pref ADD COLUMN op_id TEXT;
