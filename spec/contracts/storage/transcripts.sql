PRAGMA user_version = 1;

CREATE TABLE blobs (
  hash TEXT PRIMARY KEY,
  codec TEXT NOT NULL CHECK (codec IN ('raw', 'zstd')),
  size INTEGER NOT NULL CHECK (size >= 0),
  data BLOB NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE chat_blocks (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL CHECK (seq >= 1),
  turn_id TEXT NOT NULL,
  context_epoch INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('user_message', 'assistant_message', 'context_injection', 'event_envelope', 'system_info')),
  origin_kind TEXT CHECK (origin_kind IN ('human', 'router', 'architect', 'module_owner', 'worker', 'engine', 'plugin')),
  summary TEXT NOT NULL,
  content_hash TEXT NOT NULL REFERENCES blobs (hash),
  at INTEGER NOT NULL,
  PRIMARY KEY (session_id, seq),
  CHECK (kind <> 'event_envelope' OR (origin_kind IS NOT NULL AND origin_kind <> 'human')),
  CHECK (kind <> 'user_message' OR origin_kind IS NOT NULL)
) STRICT, WITHOUT ROWID;

CREATE TABLE turn_raw (
  session_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  raw_hash TEXT NOT NULL REFERENCES blobs (hash),
  at INTEGER NOT NULL,
  PRIMARY KEY (session_id, turn_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE epoch_snapshots (
  session_id TEXT NOT NULL,
  epoch INTEGER NOT NULL CHECK (epoch >= 0),
  content_hash TEXT NOT NULL REFERENCES blobs (hash),
  at INTEGER NOT NULL,
  PRIMARY KEY (session_id, epoch)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER blobs_append_only_update BEFORE UPDATE ON blobs BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER blobs_append_only_delete BEFORE DELETE ON blobs BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER chat_blocks_append_only_update BEFORE UPDATE ON chat_blocks BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER chat_blocks_append_only_delete BEFORE DELETE ON chat_blocks BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER turn_raw_append_only_update BEFORE UPDATE ON turn_raw BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER turn_raw_append_only_delete BEFORE DELETE ON turn_raw BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER epoch_snapshots_append_only_update BEFORE UPDATE ON epoch_snapshots BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER epoch_snapshots_append_only_delete BEFORE DELETE ON epoch_snapshots BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
