-- In-progress uploads belong to one account (D1's second review, finding 3): `blob` is shared by
-- hash once a file is complete (D-119), but two accounts may be sending the same bytes at once, each
-- with its own part file, offset and quota reservation. A row still incomplete in `blob` here was
-- an upload started before this table, and an unfinished upload is not stored data: the client
-- re-sends it. (This branch has not shipped, so the only rows that can lose their part are its own.)
CREATE TABLE IF NOT EXISTS blob_upload (
  hash        TEXT NOT NULL,
  account_id  TEXT NOT NULL,
  size        INTEGER NOT NULL,
  mime        TEXT NOT NULL,
  received    INTEGER NOT NULL DEFAULT 0,
  stored_at   INTEGER NOT NULL,                 -- last chunk received; expiry counts from it
  PRIMARY KEY (hash, account_id)
);

CREATE INDEX IF NOT EXISTS blob_upload_account ON blob_upload(account_id);

DELETE FROM blob WHERE is_complete = 0;
