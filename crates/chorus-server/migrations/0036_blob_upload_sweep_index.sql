-- The expiry sweep walks (stored_at, hash, account_id) in that order, with a keyset range after the
-- last row of the previous page (review of the D1 range, finding 4). Without this index every
-- minute's sweep scans the whole table and sorts it.
CREATE INDEX IF NOT EXISTS blob_upload_sweep ON blob_upload(stored_at, hash, account_id);
