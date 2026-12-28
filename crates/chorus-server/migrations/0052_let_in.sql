-- D-454 (docs/ACCESS.md §4.4): when a guest was let into a channel, the server time of the earliest `view` grant after
-- the latest removal. Only on account targets that may view; NULL = not let in, or unknown (fails closed).
-- `access::let_in::migrate` runs this and fills it from the log in the same transaction, as a rebuild would.
ALTER TABLE channel_permission ADD COLUMN let_in_at INTEGER;
