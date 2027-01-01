-- D-453. A purge has no new op sequence. Keep space even if its projection goes away.
CREATE TABLE IF NOT EXISTS access_notice (
    account_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    space_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('gone','back')),
    at INTEGER NOT NULL CHECK(typeof(at)='integer' AND at>0),
    seq INTEGER,
    UNIQUE(account_id,channel_id,at)
);
CREATE INDEX IF NOT EXISTS access_notice_seq ON access_notice(seq);
CREATE INDEX IF NOT EXISTS access_notice_space ON access_notice(space_id,kind);
