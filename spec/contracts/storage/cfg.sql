PRAGMA user_version = 1;

CREATE TABLE harness_bindings (
  scope TEXT NOT NULL CHECK (scope IN ('project_role', 'role', 'tier')),
  key TEXT NOT NULL CHECK (length(key) > 0),
  harness TEXT NOT NULL,
  model TEXT,
  thinking TEXT,
  client_name TEXT,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (scope, key),
  CHECK ((scope = 'project_role') = (instr(key, ':') > 0)),
  CHECK (harness <> 'script-engine' OR (model IS NULL AND thinking IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE resource_capacity (
  resource TEXT NOT NULL CHECK (resource GLOB 'core:harness:*' OR resource = 'core:terminal-pty' OR resource GLOB 'plugin:*:*'),
  client_name TEXT NOT NULL,
  capacity INTEGER NOT NULL CHECK (capacity >= 0),
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (resource, client_name)
) STRICT, WITHOUT ROWID;

CREATE TABLE plugin_envelopes (
  project TEXT PRIMARY KEY,
  permissions TEXT NOT NULL CHECK (json_valid(permissions) AND json_type(permissions) = 'array'),
  updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE desk_state (
  namespace TEXT NOT NULL CHECK (length(namespace) > 0),
  key TEXT NOT NULL CHECK (length(key) > 0),
  value TEXT NOT NULL CHECK (json_valid(value)),
  version INTEGER NOT NULL CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (namespace, key)
) STRICT, WITHOUT ROWID;
