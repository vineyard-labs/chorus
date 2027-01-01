-- D-453: find all carriers of a file, including when no message carries it yet.
CREATE INDEX IF NOT EXISTS item_attachment_by_attachment ON item_attachment(attachment_id);
