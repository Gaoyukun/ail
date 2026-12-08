PRAGMA user_version = 1;

CREATE TABLE spans (
  session_id TEXT NOT NULL,
  seq INTEGER NOT NULL CHECK (seq >= 1),
  goal_id TEXT,
  workflow_id TEXT,
  turn_id TEXT,
  turn_seq INTEGER,
  batch_id TEXT,
  call_id TEXT,
  kind TEXT NOT NULL CHECK (kind IN (
    'harness_boot', 'llm_call', 'tool_call', 'script_exec', 'closing', 'background_job',
    'resource_queue', 'event_debounce', 'wake_wait', 'blocked_wait', 'human_wait',
    'sub_session_wait', 'child_workflow_wait')),
  name TEXT,
  precision TEXT NOT NULL CHECK (precision IN ('exact', 'acp_event', 'derived')),
  started_at_ms INTEGER NOT NULL,
  duration_ms INTEGER NOT NULL CHECK (duration_ms >= 0),
  ended_at_ms INTEGER NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('ok', 'error', 'cancelled', 'timeout', 'backgrounded', 'interrupted_restart')),
  is_postmortem INTEGER NOT NULL CHECK (is_postmortem IN (0, 1)),
  input_tokens INTEGER CHECK (input_tokens >= 0),
  cache_read_tokens INTEGER CHECK (cache_read_tokens >= 0),
  cache_write_tokens INTEGER CHECK (cache_write_tokens >= 0),
  output_tokens INTEGER CHECK (output_tokens >= 0),
  reasoning_tokens INTEGER CHECK (reasoning_tokens >= 0),
  ttft_ms INTEGER CHECK (ttft_ms >= 0),
  cost_microusd INTEGER CHECK (cost_microusd >= 0),
  PRIMARY KEY (session_id, seq),
  CHECK (ended_at_ms = started_at_ms + duration_ms),
  CHECK (kind = 'llm_call' OR (input_tokens IS NULL AND cache_read_tokens IS NULL AND cache_write_tokens IS NULL
    AND output_tokens IS NULL AND reasoning_tokens IS NULL AND ttft_ms IS NULL)),
  CHECK (reasoning_tokens IS NULL OR (output_tokens IS NOT NULL AND reasoning_tokens <= output_tokens))
) STRICT, WITHOUT ROWID;
CREATE INDEX spans_window ON spans (ended_at_ms, started_at_ms, kind, is_postmortem, input_tokens, cache_read_tokens, cache_write_tokens, output_tokens, reasoning_tokens, cost_microusd);
CREATE INDEX spans_goal_window ON spans (goal_id, ended_at_ms, started_at_ms) WHERE goal_id IS NOT NULL;
CREATE INDEX spans_call ON spans (call_id) WHERE call_id IS NOT NULL;

CREATE TABLE point_events (
  id INTEGER PRIMARY KEY,
  at_ms INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN (
    'revise', 'reopen', 'gate_reject', 'reassign', 'blocked', 'engine_fault',
    'session_failed', 'close_failed', 'restart', 'epoch_rotate')),
  goal_id TEXT,
  workflow_id TEXT,
  session_id TEXT,
  detail TEXT
) STRICT;
CREATE INDEX point_events_window ON point_events (at_ms);
CREATE INDEX point_events_goal ON point_events (goal_id, at_ms) WHERE goal_id IS NOT NULL;

CREATE TRIGGER spans_append_only_update BEFORE UPDATE ON spans BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER spans_append_only_delete BEFORE DELETE ON spans BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER point_events_append_only_update BEFORE UPDATE ON point_events BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
CREATE TRIGGER point_events_append_only_delete BEFORE DELETE ON point_events BEGIN SELECT RAISE(ABORT, 'APPEND_ONLY'); END;
