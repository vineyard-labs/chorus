-- Private primary data. Reprojection cannot recover the draws or what was shown.
CREATE TABLE IF NOT EXISTS identity_release_viewer (
    source_id TEXT NOT NULL,
    audience_id TEXT NOT NULL,
    staged TEXT CHECK(json_valid(staged)),
    due_at INTEGER,
    needs_restage INTEGER NOT NULL DEFAULT 0,
    quarantined INTEGER NOT NULL DEFAULT 0,
    released TEXT CHECK(json_valid(released)),
    PRIMARY KEY(source_id, audience_id),
    CHECK(due_at IS NULL OR staged IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS identity_release_viewer_due ON identity_release_viewer(due_at) WHERE due_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS identity_release_viewer_restage ON identity_release_viewer(source_id,audience_id) WHERE needs_restage=1;
CREATE TABLE IF NOT EXISTS identity_release_space (
    source_id TEXT NOT NULL,
    audience_id TEXT NOT NULL,
    staged TEXT CHECK(json_valid(staged)),
    due_at INTEGER,
    needs_restage INTEGER NOT NULL DEFAULT 0,
    quarantined INTEGER NOT NULL DEFAULT 0,
    released TEXT CHECK(json_valid(released)),
    PRIMARY KEY(source_id, audience_id),
    CHECK(due_at IS NULL OR staged IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS identity_release_space_due ON identity_release_space(due_at) WHERE due_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS identity_release_space_restage ON identity_release_space(source_id,audience_id) WHERE needs_restage=1;
CREATE TABLE IF NOT EXISTS identity_companion_stage (
    source_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    manifest TEXT NOT NULL CHECK(json_valid(manifest)),
    PRIMARY KEY(source_id,revision)
);

CREATE INDEX IF NOT EXISTS relationship_to ON relationship(to_kind, to_id, account_id);

-- A membership loss is private delivery state, independent of the source's validated baseline.
CREATE TABLE IF NOT EXISTS identity_baseline_hidden (
    source_id TEXT NOT NULL,
    row_key TEXT NOT NULL,
    viewer_id TEXT NOT NULL,
    PRIMARY KEY(source_id, row_key, viewer_id)
);
CREATE INDEX IF NOT EXISTS identity_baseline_hidden_viewer ON identity_baseline_hidden(viewer_id, source_id);
