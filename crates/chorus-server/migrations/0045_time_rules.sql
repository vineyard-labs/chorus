-- D-200, IDENTITY_STEP2 R2b: plain explicit system-zone offset schedules.
-- Derived with the system row from the append-only op log; clocks are in system.clocks.
ALTER TABLE system ADD COLUMN time_rules TEXT;
