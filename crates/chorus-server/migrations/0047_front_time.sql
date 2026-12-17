-- The current identity cache only needs the last applied front boundary.
CREATE INDEX IF NOT EXISTS op_front_time ON op(scope, coalesce(occurred_at, device_at), kind)
  WHERE status = 'applied' AND kind GLOB 'front.*';
