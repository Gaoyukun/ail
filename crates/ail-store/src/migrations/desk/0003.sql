CREATE TABLE shell_builds (
  build TEXT PRIMARY KEY,
  sha256 TEXT NOT NULL,
  source_commit TEXT NOT NULL,
  binary TEXT NOT NULL,
  stored_at INTEGER NOT NULL,
  active INTEGER NOT NULL CHECK (active IN (0, 1))
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX shell_builds_single_active ON shell_builds (active) WHERE active = 1;
