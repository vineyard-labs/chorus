-- D-550: the switches with an extra delay that a space is still to be told of, so that undoing what took their
-- place brings the delay back. JSON, ids and times only; NULL = none, and every row from before.
ALTER TABLE space_front_view ADD COLUMN waits TEXT;
