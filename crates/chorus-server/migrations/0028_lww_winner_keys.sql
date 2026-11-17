-- Three fields are written by a live projector one op at a time (`project.rs::special`): a space's
-- `roles`, a member's `role` and a highlight's `sort_key`. The core fold decides them by per-field
-- LWW: `model::dedupe` applies the ops ascending by (hlc, id) and `lww::Clocks::wins` is a strict
-- `>`, so the winner is the GREATEST HLC and, on an equal HLC, the SMALLEST op id. Keeping the
-- winner's clock and op id beside the value lets the projector decide from its own row, instead of
-- scanning the op history (a reorder scanned every earlier reorder of every account; a role write
-- scanned the kind's ops for the entity).
--
-- Number provisional: renumber at merge (the seed branch adds 0031).
ALTER TABLE space ADD COLUMN roles_hlc TEXT;
ALTER TABLE space ADD COLUMN roles_op TEXT;
ALTER TABLE space_member ADD COLUMN role_hlc TEXT;
ALTER TABLE space_member ADD COLUMN role_op TEXT;
ALTER TABLE highlight ADD COLUMN sort_hlc TEXT;
ALTER TABLE highlight ADD COLUMN sort_op TEXT;

-- One backfill, proportional to the data: every row takes the winner's clock, id and value, so a
-- projection written by the old arrival-order rule is corrected here rather than at the next
-- rename. A row with no such op keeps its default value and a NULL pair.
CREATE TEMP TABLE winner_roles AS
SELECT key, hlc, id, value FROM (
    SELECT entity_id AS key, hlc, id, coalesce(json_extract(payload, '$.roles'), '[]') AS value,
           row_number() OVER (PARTITION BY entity_id ORDER BY hlc DESC, id ASC) AS rn
    FROM op WHERE kind = 'space.set_roles' AND status = 'applied' AND entity_id IS NOT NULL
) WHERE rn = 1;
CREATE INDEX winner_roles_key ON winner_roles(key);
UPDATE space SET roles_hlc = w.hlc, roles_op = w.id, roles = w.value
FROM winner_roles w WHERE w.key = space.id;
DROP TABLE winner_roles;

CREATE TEMP TABLE winner_role AS
SELECT space_id, account_id, hlc, id, value FROM (
    SELECT entity_id AS space_id, json_extract(payload, '$.account_id') AS account_id,
           hlc, id,
           CASE WHEN json_type(payload, '$.role') = 'text' THEN json_extract(payload, '$.role') ELSE '' END AS value,
           row_number() OVER (PARTITION BY entity_id, json_extract(payload, '$.account_id')
                              ORDER BY hlc DESC, id ASC) AS rn
    FROM op WHERE kind = 'space.set_role' AND status = 'applied' AND entity_id IS NOT NULL
) WHERE rn = 1;
CREATE INDEX winner_role_key ON winner_role(space_id, account_id);
UPDATE space_member SET role_hlc = w.hlc, role_op = w.id, role = w.value
FROM winner_role w
WHERE w.space_id = space_member.space_id AND w.account_id = space_member.account_id;
DROP TABLE winner_role;

CREATE TEMP TABLE winner_sort AS
SELECT profile_member_id, post_id, hlc, id, value FROM (
    SELECT json_extract(payload, '$.profile_member_id') AS profile_member_id,
           json_extract(payload, '$.post_id') AS post_id,
           hlc, id,
           CASE WHEN json_type(payload, '$.sort_key') = 'text' THEN json_extract(payload, '$.sort_key') ELSE '' END AS value,
           row_number() OVER (PARTITION BY json_extract(payload, '$.profile_member_id'),
                                           json_extract(payload, '$.post_id')
                              ORDER BY hlc DESC, id ASC) AS rn
    FROM op WHERE kind = 'highlight.reorder' AND status = 'applied'
) WHERE rn = 1;
CREATE INDEX winner_sort_key ON winner_sort(profile_member_id, post_id);
UPDATE highlight SET sort_hlc = w.hlc, sort_op = w.id, sort_key = w.value
FROM winner_sort w
WHERE w.profile_member_id = highlight.profile_member_id AND w.post_id = highlight.post_id;
DROP TABLE winner_sort;
