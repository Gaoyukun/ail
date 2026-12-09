PRAGMA user_version = 6;

CREATE TABLE meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;

CREATE TABLE clients (
  name TEXT PRIMARY KEY,
  cert_fingerprint TEXT NOT NULL UNIQUE,
  is_main INTEGER NOT NULL CHECK (is_main IN (0, 1)),
  state TEXT NOT NULL CHECK (state IN ('online', 'offline', 'switching', 'left')),
  os TEXT NOT NULL,
  arch TEXT NOT NULL,
  version TEXT NOT NULL,
  capabilities TEXT NOT NULL,
  joined_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL,
  CHECK (NOT (is_main = 1 AND state = 'left'))
) STRICT;
CREATE UNIQUE INDEX clients_single_main ON clients (is_main) WHERE is_main = 1;

CREATE TABLE join_codes (
  code_hash TEXT PRIMARY KEY,
  client_name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  used_at INTEGER,
  CHECK (expires_at > created_at)
) STRICT;

CREATE TABLE version_switches (
  id INTEGER PRIMARY KEY,
  client TEXT NOT NULL REFERENCES clients (name),
  from_version TEXT NOT NULL,
  to_version TEXT NOT NULL,
  artifact_sha256 TEXT NOT NULL,
  phase TEXT NOT NULL CHECK (phase IN ('preflight', 'draining', 'swapping', 'handshake', 'done', 'rolled_back', 'failed')),
  error TEXT,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  CHECK ((phase IN ('done', 'rolled_back', 'failed')) = (ended_at IS NOT NULL)),
  CHECK ((phase IN ('rolled_back', 'failed')) = (error IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX version_switches_single_open ON version_switches (client) WHERE ended_at IS NULL;

CREATE TABLE projects (
  name TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('main', 'repo', 'plugin')),
  meta TEXT REFERENCES projects (name),
  client TEXT NOT NULL REFERENCES clients (name),
  remote TEXT,
  main_locked INTEGER GENERATED ALWAYS AS (kind IN ('main', 'plugin')) VIRTUAL,
  default_branch TEXT NOT NULL,
  archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
  registered_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX projects_single_main ON projects (kind) WHERE kind = 'main';

CREATE TRIGGER projects_main_lock_insert BEFORE INSERT ON projects
WHEN NEW.kind IN ('main', 'plugin')
  AND NEW.client IS NOT (SELECT name FROM clients WHERE is_main = 1)
BEGIN SELECT RAISE(ABORT, 'MAIN_LOCK_VIOLATION'); END;

CREATE TRIGGER projects_main_lock_update BEFORE UPDATE OF kind, client ON projects
WHEN NEW.kind IN ('main', 'plugin')
  AND NEW.client IS NOT (SELECT name FROM clients WHERE is_main = 1)
BEGIN SELECT RAISE(ABORT, 'MAIN_LOCK_VIOLATION'); END;

CREATE TRIGGER clients_main_lock BEFORE UPDATE OF is_main ON clients
WHEN OLD.is_main = 1 AND NEW.is_main = 0
  AND EXISTS (SELECT 1 FROM projects WHERE client = OLD.name AND main_locked = 1)
BEGIN SELECT RAISE(ABORT, 'MAIN_LOCK_VIOLATION'); END;

CREATE TRIGGER projects_pinned_while_active BEFORE UPDATE OF client ON projects
WHEN OLD.client IS NOT NEW.client
  AND EXISTS (SELECT 1 FROM workflows WHERE project = OLD.name AND state NOT IN ('done', 'terminated'))
BEGIN SELECT RAISE(ABORT, 'PROJECT_BUSY'); END;

CREATE TABLE goals (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('Story', 'Epic', 'Playbook')),
  title TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('running', 'waiting', 'failed', 'completed', 'terminated')),
  explicitly_terminated INTEGER NOT NULL DEFAULT 0 CHECK (explicitly_terminated IN (0, 1)),
  pending_handoffs INTEGER NOT NULL DEFAULT 0 CHECK (pending_handoffs >= 0),
  playbook_template TEXT,
  playbook_inputs TEXT,
  archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
  created_at INTEGER NOT NULL,
  finished_at INTEGER,
  CHECK ((kind = 'Playbook') = (playbook_template IS NOT NULL AND playbook_inputs IS NOT NULL)),
  CHECK (kind = 'Story' OR pending_handoffs = 0),
  CHECK ((state IN ('completed', 'terminated')) = (finished_at IS NOT NULL)),
  CHECK (explicitly_terminated = 0 OR (state = 'terminated' AND pending_handoffs = 0))
) STRICT;

CREATE TRIGGER goals_kind_immutable BEFORE UPDATE OF kind ON goals
WHEN NEW.kind IS NOT OLD.kind
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;

CREATE TRIGGER goals_termination_irreversible BEFORE UPDATE OF explicitly_terminated ON goals
WHEN OLD.explicitly_terminated = 1 AND NEW.explicitly_terminated = 0
BEGIN SELECT RAISE(ABORT, 'GOAL_TERMINATED'); END;

CREATE TABLE budget_scopes (
  id TEXT PRIMARY KEY,
  goal_id TEXT NOT NULL REFERENCES goals (id),
  module_name TEXT NOT NULL,
  explore_limit INTEGER NOT NULL CHECK (explore_limit >= 0),
  execute_limit INTEGER NOT NULL CHECK (execute_limit >= 0),
  UNIQUE (goal_id, module_name)
) STRICT;

CREATE TABLE workflows (
  id TEXT PRIMARY KEY,
  goal_id TEXT NOT NULL REFERENCES goals (id),
  project TEXT NOT NULL REFERENCES projects (name),
  parent_workflow_id TEXT REFERENCES workflows (id),
  replaces_workflow_id TEXT UNIQUE REFERENCES workflows (id),
  replaced INTEGER NOT NULL DEFAULT 0 CHECK (replaced IN (0, 1)),
  role_class TEXT NOT NULL CHECK (role_class IN ('worker', 'module_owner', 'architect')),
  module_name TEXT,
  graph TEXT NOT NULL CHECK (graph IN ('explore', 'execute')),
  intent TEXT NOT NULL,
  template TEXT NOT NULL,
  closing_mode TEXT NOT NULL CHECK (closing_mode IN ('git_archive', 'none')),
  budget_exempt INTEGER NOT NULL CHECK (budget_exempt IN (0, 1)),
  budget_scope_id TEXT REFERENCES budget_scopes (id),
  task_id TEXT,
  title TEXT NOT NULL,
  request TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending', 'queued', 'running', 'waiting', 'blocked', 'failed', 'done', 'terminated')),
  closing_state TEXT NOT NULL DEFAULT 'none' CHECK (closing_state IN ('none', 'running', 'done')),
  fault_kind TEXT CHECK (fault_kind IN ('closing_failed', 'orphan_blocked', 'driver_lost', 'handoff_failed')),
  fault_reason TEXT,
  fault_at INTEGER,
  verified_commit TEXT,
  created_at INTEGER NOT NULL,
  finished_at INTEGER,
  verified INTEGER NOT NULL DEFAULT 1,
  target_paths TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(target_paths) AND json_type(target_paths) = 'array'),
  CHECK ((fault_kind IS NULL) = (fault_reason IS NULL) AND (fault_kind IS NULL) = (fault_at IS NULL)),
  CHECK (fault_kind IS NULL OR state = 'failed'),
  CHECK (state <> 'done' OR closing_state = 'done'),
  CHECK (replaced = 0 OR state = 'terminated'),
  CHECK (graph = 'execute' OR (role_class = 'worker' AND closing_mode = 'none' AND budget_exempt = 0)),
  CHECK (budget_exempt = 0 OR (graph = 'execute' AND role_class = 'worker' AND closing_mode = 'none')),
  CHECK ((role_class = 'module_owner') = (module_name IS NOT NULL)),
  CHECK (role_class = 'worker' OR graph = 'execute'),
  CHECK (closing_state = 'none' OR closing_mode = 'none' OR task_id IS NOT NULL),
  CHECK ((state IN ('done', 'terminated')) = (finished_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX workflows_single_architect ON workflows (goal_id)
  WHERE role_class = 'architect' AND state NOT IN ('done', 'terminated');
CREATE UNIQUE INDEX workflows_single_module_owner ON workflows (goal_id, module_name)
  WHERE role_class = 'module_owner' AND state NOT IN ('done', 'terminated');
CREATE UNIQUE INDEX workflows_task_exclusive ON workflows (project, task_id)
  WHERE task_id IS NOT NULL AND state NOT IN ('done', 'terminated');
CREATE INDEX workflows_goal ON workflows (goal_id, state);
CREATE INDEX workflows_parent ON workflows (parent_workflow_id, state) WHERE parent_workflow_id IS NOT NULL;
CREATE INDEX workflows_budget ON workflows (budget_scope_id, graph) WHERE budget_scope_id IS NOT NULL;

CREATE TRIGGER workflows_budget_anchor BEFORE INSERT ON workflows
WHEN (NEW.budget_scope_id IS NULL) IS NOT (
  NEW.role_class = 'architect'
  OR NEW.budget_exempt = 1
  OR (SELECT kind FROM goals WHERE id = NEW.goal_id) = 'Playbook')
BEGIN SELECT RAISE(ABORT, 'BUDGET_SCOPE_ANCHOR'); END;

CREATE TRIGGER workflows_frozen BEFORE UPDATE OF goal_id, project, replaces_workflow_id, role_class, module_name, graph, intent, template, closing_mode, budget_exempt, budget_scope_id, task_id, target_paths ON workflows
WHEN NEW.goal_id IS NOT OLD.goal_id
  OR NEW.project IS NOT OLD.project
  OR NEW.replaces_workflow_id IS NOT OLD.replaces_workflow_id
  OR NEW.role_class IS NOT OLD.role_class
  OR NEW.module_name IS NOT OLD.module_name
  OR NEW.graph IS NOT OLD.graph
  OR NEW.intent IS NOT OLD.intent
  OR NEW.template IS NOT OLD.template
  OR NEW.closing_mode IS NOT OLD.closing_mode
  OR NEW.budget_exempt IS NOT OLD.budget_exempt
  OR NEW.budget_scope_id IS NOT OLD.budget_scope_id
  OR (OLD.task_id IS NOT NULL AND NEW.task_id IS NOT OLD.task_id)
  OR NEW.target_paths IS NOT OLD.target_paths
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;

CREATE TRIGGER workflows_replaced_irreversible BEFORE UPDATE OF replaced ON workflows
WHEN OLD.replaced = 1 AND NEW.replaced = 0
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;

CREATE TABLE workflow_edges (
  from_id TEXT NOT NULL REFERENCES workflows (id),
  to_id TEXT NOT NULL REFERENCES workflows (id),
  kind TEXT NOT NULL CHECK (kind IN ('depends_on', 'basis')),
  PRIMARY KEY (to_id, kind, from_id),
  CHECK (from_id <> to_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX workflow_edges_from ON workflow_edges (from_id, kind);

CREATE TABLE worktrees (
  id INTEGER PRIMARY KEY,
  client TEXT NOT NULL REFERENCES clients (name),
  path TEXT NOT NULL,
  project TEXT NOT NULL REFERENCES projects (name),
  branch TEXT NOT NULL,
  workflow_id TEXT REFERENCES workflows (id),
  session_id TEXT REFERENCES sessions (id),
  task_id TEXT,
  state TEXT NOT NULL CHECK (state IN ('active', 'merged', 'dropped')),
  merged_commit TEXT,
  created_at INTEGER NOT NULL,
  closed_at INTEGER,
  CHECK ((workflow_id IS NULL) <> (session_id IS NULL)),
  CHECK ((state = 'active') = (closed_at IS NULL)),
  CHECK ((state = 'merged') = (merged_commit IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX worktrees_active_path ON worktrees (client, path) WHERE state = 'active';
CREATE UNIQUE INDEX worktrees_active_workflow ON worktrees (workflow_id) WHERE state = 'active' AND workflow_id IS NOT NULL;

CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  owner TEXT NOT NULL CHECK (owner IN ('workflow', 'session', 'server', 'user')),
  workflow_id TEXT REFERENCES workflows (id),
  node_id TEXT,
  parent_session_id TEXT REFERENCES sessions (id),
  goal_id TEXT REFERENCES goals (id),
  role TEXT NOT NULL,
  permissions TEXT NOT NULL,
  harness TEXT NOT NULL,
  model TEXT,
  thinking TEXT,
  client TEXT NOT NULL REFERENCES clients (name),
  machine_set TEXT NOT NULL,
  interactive INTEGER NOT NULL CHECK (interactive IN (0, 1)),
  project TEXT REFERENCES projects (name),
  cwd TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'ready', 'failed')),
  queued_at INTEGER,
  schedulable INTEGER NOT NULL CHECK (schedulable IN (0, 1)),
  process_alive INTEGER NOT NULL CHECK (process_alive IN (0, 1)),
  close_failed INTEGER NOT NULL DEFAULT 0 CHECK (close_failed IN (0, 1)),
  error TEXT,
  task_state TEXT CHECK (task_state IN ('active', 'waiting', 'blocked', 'done', 'terminated')),
  rounds INTEGER NOT NULL DEFAULT 0 CHECK (rounds >= 0),
  context_epoch INTEGER NOT NULL DEFAULT 0 CHECK (context_epoch >= 0),
  wake_at INTEGER,
  idle_close_at INTEGER,
  close_sent_at INTEGER,
  external_session_id TEXT,
  configs TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(configs) AND json_type(configs) = 'array'),
  config_change TEXT CHECK (config_change IS NULL OR (json_valid(config_change) AND coalesce(json_extract(config_change, '$.status'), '') IN ('queued', 'applying', 'applied', 'failed'))),
  restart_count INTEGER NOT NULL DEFAULT 0 CHECK (restart_count >= 0),
  quota_retry_at INTEGER,
  quota_retries INTEGER NOT NULL DEFAULT 0 CHECK (quota_retries >= 0),
  report_rejections INTEGER NOT NULL DEFAULT 0 CHECK (report_rejections >= 0),
  idle_wake_turns INTEGER NOT NULL DEFAULT 0 CHECK (idle_wake_turns >= 0),
  wake_reports INTEGER NOT NULL DEFAULT 0 CHECK (wake_reports >= 0),
  span_seq_hwm INTEGER NOT NULL DEFAULT 0,
  block_seq_hwm INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  CHECK ((owner = 'workflow') = (workflow_id IS NOT NULL AND node_id IS NOT NULL)),
  CHECK ((owner = 'workflow') = (task_state IS NOT NULL)),
  CHECK ((owner = 'session') = (parent_session_id IS NOT NULL)),
  CHECK (owner <> 'user' OR schedulable = 0),
  CHECK (harness <> 'script-engine' OR (interactive = 0 AND model IS NULL AND thinking IS NULL)),
  CHECK (close_failed = 0 OR (status = 'failed' AND process_alive = 1)),
  CHECK ((status = 'queued') = (queued_at IS NOT NULL)),
  CHECK (close_sent_at IS NULL OR process_alive = 1),
  CHECK (idle_close_at IS NULL OR (status IN ('ready', 'failed') AND process_alive = 1 AND close_sent_at IS NULL AND close_failed = 0)),
  CHECK (quota_retry_at IS NULL OR (status = 'failed' AND close_failed = 0))
) STRICT;
CREATE UNIQUE INDEX sessions_single_router ON sessions (owner) WHERE owner = 'server';
CREATE UNIQUE INDEX sessions_chain_node ON sessions (workflow_id, node_id) WHERE owner = 'workflow';
CREATE UNIQUE INDEX sessions_single_live ON sessions (workflow_id) WHERE task_state IN ('active', 'waiting', 'blocked');
CREATE INDEX sessions_queue ON sessions (client, harness, queued_at) WHERE status = 'queued';
CREATE INDEX sessions_wake ON sessions (wake_at) WHERE wake_at IS NOT NULL;
CREATE INDEX sessions_idle ON sessions (idle_close_at) WHERE idle_close_at IS NOT NULL;
CREATE INDEX sessions_quota ON sessions (quota_retry_at) WHERE quota_retry_at IS NOT NULL;
CREATE INDEX sessions_parent ON sessions (parent_session_id) WHERE parent_session_id IS NOT NULL;

CREATE TRIGGER sessions_frozen BEFORE UPDATE OF owner, workflow_id, node_id, parent_session_id, goal_id, role, permissions, harness, model, thinking, client, machine_set, interactive, project ON sessions
WHEN NEW.owner IS NOT OLD.owner
  OR NEW.workflow_id IS NOT OLD.workflow_id
  OR NEW.node_id IS NOT OLD.node_id
  OR NEW.parent_session_id IS NOT OLD.parent_session_id
  OR NEW.goal_id IS NOT OLD.goal_id
  OR NEW.role IS NOT OLD.role
  OR NEW.permissions IS NOT OLD.permissions
  OR (OLD.owner NOT IN ('server', 'workflow') AND NEW.client IS NOT OLD.client)
  OR (OLD.owner = 'workflow' AND (NEW.process_alive <> 0 OR NEW.context_epoch <= 0) AND NEW.client IS NOT OLD.client)
  OR (OLD.owner NOT IN ('server', 'workflow') AND (NEW.harness IS NOT OLD.harness OR NEW.model IS NOT OLD.model OR NEW.thinking IS NOT OLD.thinking))
  OR (OLD.owner = 'workflow' AND NEW.context_epoch <= OLD.context_epoch AND (NEW.harness IS NOT OLD.harness OR NEW.model IS NOT OLD.model OR NEW.thinking IS NOT OLD.thinking))
  OR ((OLD.owner <> 'workflow' OR NEW.process_alive <> 0 OR NEW.context_epoch <= 0) AND (NEW.machine_set IS NOT OLD.machine_set OR NEW.project IS NOT OLD.project))
  OR NEW.interactive IS NOT OLD.interactive
BEGIN SELECT RAISE(ABORT, 'FROZEN_COLUMN'); END;

CREATE TABLE context_epochs (
  session_id TEXT NOT NULL REFERENCES sessions (id),
  epoch INTEGER NOT NULL CHECK (epoch >= 0),
  started_at INTEGER NOT NULL,
  handoff_note TEXT,
  PRIMARY KEY (session_id, epoch)
) STRICT, WITHOUT ROWID;

CREATE TABLE turns (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions (id),
  seq INTEGER NOT NULL CHECK (seq >= 1),
  context_epoch INTEGER NOT NULL,
  goal_id TEXT,
  workflow_id TEXT,
  trigger TEXT NOT NULL CHECK (trigger IN ('instruction', 'user_message', 'event_batch', 'report_reply', 'call_return', 'wake', 'resume')),
  is_postmortem INTEGER NOT NULL CHECK (is_postmortem IN (0, 1)),
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  outcome TEXT CHECK (outcome IN ('completed', 'cancelled', 'failed', 'interrupted_restart')),
  report TEXT,
  input_tokens INTEGER,
  cache_read_tokens INTEGER,
  cache_write_tokens INTEGER,
  output_tokens INTEGER,
  reasoning_tokens INTEGER,
  cost_microusd INTEGER,
  transcript_shard INTEGER REFERENCES shards (id),
  input TEXT CHECK (input IS NULL OR json_valid(input)),
  UNIQUE (session_id, seq),
  CHECK ((ended_at IS NULL) = (outcome IS NULL)),
  CHECK ((ended_at IS NULL) = (transcript_shard IS NULL)),
  CHECK (reasoning_tokens IS NULL OR (output_tokens IS NOT NULL AND reasoning_tokens <= output_tokens)),
  CHECK (ended_at IS NOT NULL OR input IS NOT NULL),
  CHECK (ended_at IS NULL OR outcome IN ('failed', 'interrupted_restart') OR input IS NULL)
) STRICT;
CREATE UNIQUE INDEX turns_single_open ON turns (session_id) WHERE ended_at IS NULL;
CREATE UNIQUE INDEX turns_input_kept ON turns (session_id) WHERE input IS NOT NULL;

CREATE TABLE session_inbox (
  id INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions (id),
  kind TEXT NOT NULL CHECK (kind IN ('instruction', 'user_message', 'report_reply', 'call_return', 'wake', 'resume')),
  origin_kind TEXT NOT NULL CHECK (origin_kind IN ('human', 'router', 'architect', 'module_owner', 'worker', 'engine', 'plugin')),
  body TEXT NOT NULL,
  interrupt INTEGER NOT NULL DEFAULT 0 CHECK (interrupt IN (0, 1)),
  created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX session_inbox_session ON session_inbox (session_id, id);

CREATE TABLE sub_session_calls (
  id TEXT PRIMARY KEY,
  parent_session_id TEXT NOT NULL REFERENCES sessions (id),
  child_session_id TEXT NOT NULL UNIQUE REFERENCES sessions (id),
  preset TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending', 'returned', 'failed', 'cancelled')),
  result TEXT,
  created_at INTEGER NOT NULL,
  ended_at INTEGER,
  CHECK ((state = 'pending') = (ended_at IS NULL))
) STRICT;
CREATE INDEX sub_session_calls_parent ON sub_session_calls (parent_session_id) WHERE state = 'pending';

CREATE TABLE background_jobs (
  id TEXT PRIMARY KEY,
  session_id TEXT REFERENCES sessions (id),
  client TEXT NOT NULL REFERENCES clients (name),
  call_id TEXT NOT NULL,
  command TEXT NOT NULL,
  resource TEXT,
  state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'exited', 'killed', 'lost')),
  exit_code INTEGER,
  log_path TEXT NOT NULL,
  log_bytes INTEGER NOT NULL DEFAULT 0 CHECK (log_bytes >= 0),
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  ended_at INTEGER,
  last_output_at INTEGER,
  silent_alert_at INTEGER,
  CHECK ((state IN ('exited', 'killed', 'lost')) = (ended_at IS NOT NULL)),
  CHECK (state <> 'exited' OR exit_code IS NOT NULL)
) STRICT;
CREATE INDEX background_jobs_session ON background_jobs (session_id) WHERE state IN ('queued', 'running');

CREATE TABLE open_waits (
  session_id TEXT NOT NULL REFERENCES sessions (id),
  kind TEXT NOT NULL CHECK (kind IN ('human_wait', 'blocked_wait', 'wake_wait', 'child_workflow_wait', 'sub_session_wait')),
  goal_id TEXT,
  workflow_id TEXT,
  started_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, kind)
) STRICT, WITHOUT ROWID;

CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  target_workflow_id TEXT REFERENCES workflows (id),
  source TEXT NOT NULL CHECK (source IN ('user', 'engine', 'session', 'plugin')),
  origin_kind TEXT NOT NULL CHECK (origin_kind IN ('human', 'router', 'architect', 'module_owner', 'worker', 'engine', 'plugin')),
  source_ref TEXT NOT NULL,
  kind TEXT NOT NULL,
  summary TEXT NOT NULL,
  payload TEXT,
  bytes INTEGER NOT NULL CHECK (bytes BETWEEN 1 AND 8192),
  dedup_key TEXT,
  goal_id TEXT REFERENCES goals (id),
  workflow_id TEXT REFERENCES workflows (id),
  state TEXT NOT NULL CHECK (state IN ('pending', 'delivered', 'dropped')),
  consumed_session_id TEXT REFERENCES sessions (id),
  consumed_turn_id TEXT REFERENCES turns (id),
  drop_reason TEXT,
  created_at INTEGER NOT NULL,
  resolved_at INTEGER,
  CHECK ((source = 'user') = (origin_kind = 'human')),
  CHECK ((source = 'plugin') = (origin_kind = 'plugin')),
  CHECK ((state = 'delivered') = (consumed_turn_id IS NOT NULL AND consumed_session_id IS NOT NULL)),
  CHECK ((state = 'dropped') = (drop_reason IS NOT NULL)),
  CHECK ((state = 'pending') = (resolved_at IS NULL))
) STRICT;
CREATE UNIQUE INDEX events_dedup ON events (COALESCE(target_workflow_id, ''), dedup_key) WHERE dedup_key IS NOT NULL;
CREATE INDEX events_queue ON events (COALESCE(target_workflow_id, ''), id) WHERE state = 'pending';
CREATE INDEX events_blocked ON events (target_workflow_id, kind, created_at) WHERE kind = 'workflow.blocked';

CREATE TABLE reports (
  id TEXT PRIMARY KEY,
  workflow_id TEXT REFERENCES workflows (id),
  session_id TEXT REFERENCES sessions (id),
  kind TEXT NOT NULL CHECK (kind IN ('R', 'P')),
  created_at INTEGER NOT NULL,
  CHECK ((workflow_id IS NULL) <> (session_id IS NULL))
) STRICT;
CREATE UNIQUE INDEX reports_workflow_kind ON reports (workflow_id, kind) WHERE workflow_id IS NOT NULL;
CREATE UNIQUE INDEX reports_session_kind ON reports (session_id, kind) WHERE session_id IS NOT NULL;

CREATE TABLE report_versions (
  report_id TEXT NOT NULL REFERENCES reports (id),
  version INTEGER NOT NULL CHECK (version >= 1),
  kind TEXT NOT NULL CHECK (kind IN ('R', 'P')),
  title TEXT NOT NULL,
  html_path TEXT,
  entry TEXT,
  question TEXT,
  pushed_by_session TEXT REFERENCES sessions (id),
  state TEXT CHECK (state IN ('waiting', 'answered', 'skipped', 'withdrawn')),
  answer TEXT,
  withdrawn_reason TEXT,
  feedback TEXT,
  share_token TEXT UNIQUE,
  created_at INTEGER NOT NULL,
  resolved_at INTEGER,
  PRIMARY KEY (report_id, version),
  CHECK ((html_path IS NULL) <> (question IS NULL)),
  CHECK ((kind = 'R') = (state IS NOT NULL)),
  CHECK (kind = 'R' OR question IS NULL),
  CHECK (kind = 'P' OR feedback IS NULL),
  CHECK (state IS NOT 'withdrawn' OR length(trim(withdrawn_reason)) > 0),
  CHECK ((state IN ('answered', 'skipped', 'withdrawn')) IS (resolved_at IS NOT NULL) OR kind = 'P'),
  CHECK (state IS NOT 'answered' OR answer IS NOT NULL)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX report_versions_single_waiting ON report_versions (report_id) WHERE state = 'waiting';

CREATE TRIGGER report_versions_kind_matches BEFORE INSERT ON report_versions
WHEN NEW.kind IS NOT (SELECT kind FROM reports WHERE id = NEW.report_id)
BEGIN SELECT RAISE(ABORT, 'REPORT_KIND_MISMATCH'); END;

CREATE TABLE journal (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  kind TEXT NOT NULL,
  goal_id TEXT,
  project TEXT,
  workflow_id TEXT,
  session_id TEXT,
  client TEXT,
  summary TEXT NOT NULL,
  detail TEXT
) STRICT;
CREATE INDEX journal_at ON journal (at);
CREATE INDEX journal_goal ON journal (goal_id, at) WHERE goal_id IS NOT NULL;
CREATE INDEX journal_project ON journal (project, at) WHERE project IS NOT NULL;
CREATE TRIGGER journal_append_only_update BEFORE UPDATE ON journal BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER journal_append_only_delete BEFORE DELETE ON journal BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;

CREATE TABLE shards (
  id INTEGER PRIMARY KEY,
  log TEXT NOT NULL CHECK (log IN ('transcripts', 'telemetry')),
  seq INTEGER NOT NULL CHECK (seq >= 1),
  state TEXT NOT NULL CHECK (state IN ('active', 'sealing', 'sealed', 'expired')),
  path TEXT NOT NULL UNIQUE,
  user_version INTEGER NOT NULL,
  opened_at INTEGER NOT NULL,
  first_at INTEGER,
  last_at INTEGER,
  sealed_at INTEGER,
  row_count INTEGER,
  byte_count INTEGER,
  expired_at INTEGER,
  UNIQUE (log, seq),
  CHECK ((state IN ('sealed', 'expired')) = (sealed_at IS NOT NULL AND row_count IS NOT NULL AND byte_count IS NOT NULL)),
  CHECK ((state = 'expired') = (expired_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX shards_single_active ON shards (log) WHERE state = 'active';

CREATE TABLE shard_sessions (
  session_id TEXT NOT NULL,
  shard_id INTEGER NOT NULL REFERENCES shards (id),
  PRIMARY KEY (session_id, shard_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE shard_goals (
  goal_id TEXT NOT NULL,
  shard_id INTEGER NOT NULL REFERENCES shards (id),
  PRIMARY KEY (goal_id, shard_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE idempotency_keys (
  scope TEXT NOT NULL,
  key TEXT NOT NULL,
  op TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  PRIMARY KEY (scope, key),
  CHECK (expires_at > created_at)
) STRICT, WITHOUT ROWID;
CREATE INDEX idempotency_keys_expiry ON idempotency_keys (expires_at);

CREATE TABLE config_snapshots (
  id INTEGER PRIMARY KEY,
  digest TEXT NOT NULL UNIQUE,
  content TEXT NOT NULL,
  received_at INTEGER NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('active', 'rejected', 'superseded')),
  errors TEXT,
  CHECK ((status = 'rejected') = (errors IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX config_snapshots_single_active ON config_snapshots (status) WHERE status = 'active';

CREATE TABLE ui_bundles (
  plugin TEXT NOT NULL,
  version TEXT NOT NULL,
  sha256 TEXT NOT NULL,
  host_api INTEGER NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('prebuilt', 'client_build')),
  stored_at INTEGER NOT NULL,
  active INTEGER NOT NULL CHECK (active IN (0, 1)),
  PRIMARY KEY (plugin, version)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX ui_bundles_single_active ON ui_bundles (plugin) WHERE active = 1;

CREATE TABLE shell_builds (
  build TEXT PRIMARY KEY,
  sha256 TEXT NOT NULL,
  source_commit TEXT NOT NULL,
  binary TEXT NOT NULL,
  stored_at INTEGER NOT NULL,
  active INTEGER NOT NULL CHECK (active IN (0, 1))
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX shell_builds_single_active ON shell_builds (active) WHERE active = 1;
