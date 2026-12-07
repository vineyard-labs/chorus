-- The author cards of a space (spaces.rs `space_author_source`, `GET /spaces/{id}/authors` and the
-- message card's channel lookups) drive from a space's channels. Without this index SQLite has no
-- way to find a space's channels, and its plan reads every channel, every message and both author
-- tables: 11.9 s on the 2 M-op seed (docs/NOTES.md, "Notifier cost and history size" and the D8
-- audit). With it the plan is `SEARCH c USING INDEX channel_space (space_id=?)` then
-- `message_channel_time` per channel. Additive and replayable; `channel` rows are the number of
-- channels (2 124 on the seed), not the history.
CREATE INDEX IF NOT EXISTS channel_space ON channel(space_id);

-- Message search walks the newest messages first (search.rs `messages_with`) instead of fetching and
-- sorting every match: 87 s for a common word on the 2 M-op seed (D8). `message_channel_time` covers
-- an `in:` filter's channel; this one covers every other search. Additive and replayable.
CREATE INDEX IF NOT EXISTS message_time ON message(occurred_at, id);

-- The avatar gate (spaces.rs `author_avatar_visible`, per GET /blobs/{hash} for another account's
-- member avatar) starts from the members whose avatar is that blob instead of reading every
-- message: without this it scans member (small, but the old shape then read the whole history).
CREATE INDEX IF NOT EXISTS member_avatar_blob ON member(avatar_blob) WHERE avatar_blob IS NOT NULL;
