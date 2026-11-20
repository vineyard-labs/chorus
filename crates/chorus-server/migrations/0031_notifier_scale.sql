-- One follower's switch notifications delivered in the last day: notifier.rs's sent_today(), run
-- once for every switch reveal/delivery in a tick. Without this index each count is a full scan of
-- notification(), so one delivery costs the whole notification history and a tick's cost with work
-- due grows with every month the server keeps its history (NOTES, "Notifier cost and history size").
-- The idle tick already uses notification_due; this keeps the cost with work due proportional to
-- that follower's last day, not to all history. Additive and replayable.
CREATE INDEX IF NOT EXISTS notification_recipient_kind_delivered
  ON notification(recipient_account_id, kind, delivered_at);
