-- Private primary data. Reprojection cannot recover the draws or what was shown.
CREATE TABLE IF NOT EXISTS identity_release_viewer (
    source_id TEXT NOT NULL,
    audience_id TEXT NOT NULL,
    staged TEXT CHECK(json_valid(staged)),
    due_at INTEGER,
    quarantined INTEGER NOT NULL DEFAULT 0,
    released TEXT CHECK(json_valid(released)),
    PRIMARY KEY(source_id, audience_id),
    CHECK(due_at IS NULL OR staged IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS identity_release_viewer_due ON identity_release_viewer(due_at) WHERE due_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS identity_release_space (
    source_id TEXT NOT NULL,
    audience_id TEXT NOT NULL,
    staged TEXT CHECK(json_valid(staged)),
    due_at INTEGER,
    quarantined INTEGER NOT NULL DEFAULT 0,
    released TEXT CHECK(json_valid(released)),
    PRIMARY KEY(source_id, audience_id),
    CHECK(due_at IS NULL OR staged IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS identity_release_space_due ON identity_release_space(due_at) WHERE due_at IS NOT NULL;
CREATE TABLE IF NOT EXISTS identity_companion_stage (
    source_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    manifest TEXT NOT NULL CHECK(json_valid(manifest)),
    PRIMARY KEY(source_id,revision)
);
