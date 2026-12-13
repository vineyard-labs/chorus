-- IDENTITY §3.3. Existing v1 rows have no ends or effects.
ALTER TABLE relationship_type ADD COLUMN arity TEXT;
ALTER TABLE relationship_type ADD COLUMN is_directional INTEGER;
ALTER TABLE relationship_type ADD COLUMN is_reciprocal INTEGER;
ALTER TABLE relationship_type ADD COLUMN is_transitive INTEGER;
ALTER TABLE relationship_type ADD COLUMN exclusive TEXT;
ALTER TABLE relationship_type ADD COLUMN template TEXT;
ALTER TABLE relationship_type ADD COLUMN priority INTEGER;
ALTER TABLE relationship_type ADD COLUMN ends TEXT;
ALTER TABLE relationship_type ADD COLUMN see TEXT;
ALTER TABLE relationship_type ADD COLUMN act TEXT;
ALTER TABLE relationship_type ADD COLUMN side TEXT;
ALTER TABLE relationship_type ADD COLUMN shown TEXT;
ALTER TABLE relationship_type ADD COLUMN listed TEXT;
ALTER TABLE relationship_type ADD COLUMN posts TEXT;
ALTER TABLE relationship_type ADD COLUMN see_messages TEXT;
ALTER TABLE relationship_type ADD COLUMN inseparable INTEGER;
ALTER TABLE relationship_type ADD COLUMN one_shown TEXT;
ALTER TABLE relationship_type ADD COLUMN present TEXT;
ALTER TABLE relationship ADD COLUMN form TEXT;
ALTER TABLE relationship ADD COLUMN since_at INTEGER;
ALTER TABLE relationship ADD COLUMN until_at INTEGER;
ALTER TABLE relationship ADD COLUMN is_certain INTEGER NOT NULL DEFAULT 1;
ALTER TABLE relationship ADD COLUMN condition TEXT;
ALTER TABLE relationship ADD COLUMN supersedes_id TEXT;
ALTER TABLE relationship ADD COLUMN migration_source TEXT;
ALTER TABLE relationship ADD COLUMN priority INTEGER;
ALTER TABLE relationship ADD COLUMN ends TEXT;
ALTER TABLE relationship ADD COLUMN see TEXT;
ALTER TABLE relationship ADD COLUMN act TEXT;
ALTER TABLE relationship ADD COLUMN side TEXT;
ALTER TABLE relationship ADD COLUMN shown TEXT;
ALTER TABLE relationship ADD COLUMN listed TEXT;
ALTER TABLE relationship ADD COLUMN posts TEXT;
ALTER TABLE relationship ADD COLUMN see_messages TEXT;
ALTER TABLE relationship ADD COLUMN inseparable INTEGER;
ALTER TABLE relationship ADD COLUMN one_shown TEXT;
ALTER TABLE relationship ADD COLUMN present TEXT;
CREATE TABLE relation_end (
    relationship_id TEXT NOT NULL, idx INTEGER NOT NULL, role TEXT NOT NULL,
    kind TEXT NOT NULL, end_id TEXT NOT NULL, PRIMARY KEY (relationship_id, idx)
) WITHOUT ROWID;
CREATE INDEX relation_end_lookup ON relation_end(kind, end_id);
