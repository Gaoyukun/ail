import { z } from "zod";
import { NoQuery, defineRoute } from "./desk-client.ts";
import type { AccessMode, Route } from "./desk-client.ts";
import { ChatBlockSchema } from "./live-frames.ts";
import type {
  Artifact,
  Client,
  Goal,
  GoalDetail,
  Job,
  JobDetail,
  JournalEntry,
  NodeSession,
  Project,
  QueueEvent,
  ReportDetail,
  ReportSummary,
  ScopeBudget,
  Session,
  SessionDetail,
  Terminal,
  VersionSwitch,
  Workflow,
  WorkflowDetail,
  WorkflowEdge,
} from "./model.ts";

const BOTH: readonly AccessMode[] = Object.freeze(["control", "readonly"]);

const CONTROL: readonly AccessMode[] = Object.freeze(["control"]);

const defineRead = <P extends string, Q extends z.ZodType, R extends z.ZodType>(
  planes: readonly AccessMode[],
  path: P,
  query: Q,
  response: R,
): Route<P, Q, null, R> => defineRoute({ method: "GET", path, planes, write: false, query, body: null, response, status: 200 });

const defineWrite = <P extends string, B extends z.ZodType | null, R extends z.ZodType>(
  method: "POST" | "PUT" | "DELETE",
  path: P,
  body: B,
  response: R,
): Route<P, typeof NoQuery, B, R> =>
  defineRoute({ method, path, planes: CONTROL, write: true, query: NoQuery, body, response, status: 200 });

const Count = z.number().int().nonnegative();

const Millis = z.number().int();

const Micros = z.number().int();

const Version = z.number().int().nonnegative();

const Limit = z.number().int().min(1).max(200);

const SeqCursor = Object.freeze({
  tail: z.boolean().optional(),
  before_seq: Count.optional(),
  after_seq: Count.optional(),
  limit: Limit.optional(),
});

const LimitOnly = z.strictObject({ limit: Limit.optional() });

const Permission = z.enum([
  "workspace_read",
  "workspace_write",
  "goal_manage",
  "workflow_dispatch",
  "module_dispatch",
  "workflow_control",
  "event_emit",
  "assistant_call",
  "report_review",
  "report_present",
  "worktree_manage",
  "observe_board",
  "observe_detail",
  "observe_catalog",
  "spec_write",
  "workflow_verify",
]);

export const GoalKind = z.enum(["Story", "Epic", "Playbook"]);

export const GoalState = z.enum(["running", "waiting", "failed", "completed", "terminated"]);

export const WorkflowState = z.enum(["pending", "queued", "running", "waiting", "blocked", "failed", "done", "terminated"]);

const SessionOwner = z.enum(["workflow", "session", "server", "user"]);

const SessionStatus = z.enum(["queued", "running", "ready", "failed"]);

const TaskState = z.enum(["active", "waiting", "blocked", "done", "terminated"]);

const OriginKind = z.enum(["human", "router", "architect", "module_owner", "worker", "engine", "plugin"]);

const JobState = z.enum(["queued", "running", "exited", "killed", "lost"]);

const EventState = z.enum(["pending", "delivered", "dropped"]);

const ReportKind = z.enum(["review", "presentation"]);

const SpanKind = z.enum([
  "harness_boot",
  "llm_call",
  "tool_call",
  "script_exec",
  "closing",
  "background_job",
  "resource_queue",
  "event_debounce",
  "wake_wait",
  "blocked_wait",
  "human_wait",
  "sub_session_wait",
  "child_workflow_wait",
]);

const Precision = z.enum(["exact", "acp_event", "derived"]);

const SpanOutcome = z.enum(["ok", "error", "cancelled", "timeout", "backgrounded", "interrupted_restart"]);

const PointKind = z.enum([
  "revise",
  "reopen",
  "gate_reject",
  "reassign",
  "blocked",
  "engine_fault",
  "session_failed",
  "close_failed",
  "restart",
  "epoch_rotate",
]);

const StateEntry = z.strictObject({
  object: z.string(),
  key: z.string(),
  value: z.json(),
  version: Version,
  updated_us: Micros,
});

const ClientSchema: z.ZodType<Client> = z.strictObject({
  name: z.string(),
  online: z.boolean(),
  state: z.enum(["online", "offline", "switching", "left"]),
  is_main: z.boolean(),
  os: z.string(),
  arch: z.string(),
  version: z.string(),
  capabilities: z.array(z.string()),
  harnesses: z.array(z.strictObject({ name: z.string(), version: z.string() })),
  home: z.string().nullable(),
  joined_at: Millis,
  last_seen_at: Millis,
  active_switch: z
    .strictObject({
      id: Count,
      from_version: z.string(),
      to_version: z.string(),
      phase: z.enum(["preflight", "draining", "swapping", "handshake"]),
      started_at: Millis,
    })
    .nullable(),
});

const VersionSwitchSchema: z.ZodType<VersionSwitch> = z.strictObject({
  id: Count,
  client: z.string(),
  from_version: z.string(),
  to_version: z.string(),
  artifact_sha256: z.string(),
  phase: z.enum(["preflight", "draining", "swapping", "handshake", "done", "rolled_back", "failed"]),
  error: z.string().nullable(),
  started_at: Millis,
  ended_at: Millis.nullable(),
});

const ArtifactSchema: z.ZodType<Artifact> = z.strictObject({
  sha256: z.string(),
  size: Count,
  uploaded_at: Millis,
  version: z.string(),
  os: z.string(),
  arch: z.string(),
});

const BindingScope = z.enum(["project_role", "role", "tier"]);

export const PERMISSIONS = Permission.options;

export const BINDING_SCOPES = BindingScope.options;

const HarnessBinding = z.strictObject({
  scope: BindingScope,
  key: z.string(),
  harness: z.string(),
  model: z.string().nullable(),
  thinking: z.string().nullable(),
  client_name: z.string().nullable(),
});

const HarnessBindingInput = z.strictObject({
  scope: BindingScope,
  key: z.string(),
  harness: z.string(),
  model: z.string().nullable().optional(),
  thinking: z.string().nullable().optional(),
  client_name: z.string().nullable().optional(),
});

const CapacityOverride = z.strictObject({ resource: z.string(), client_name: z.string(), capacity: Count });

const PluginEnvelope = z.strictObject({ project: z.string(), permissions: z.array(Permission) });

const ConfigIssue = z.strictObject({ file: z.string(), key: z.string(), code: z.string(), message: z.string() });

const Commits = z.record(z.string(), z.string());

const GoalShape = z.strictObject({
  seq: Count,
  id: z.string(),
  kind: GoalKind,
  title: z.string(),
  state: GoalState,
  project: z.string().nullable(),
  template: z.string().nullable(),
  explicitly_terminated: z.boolean(),
  pending_handoffs: Count,
  archived: z.boolean(),
  created_at: Millis,
  finished_at: Millis.nullable(),
  nodes: z.strictObject({ total: Count, by_state: z.partialRecord(WorkflowState, Count) }),
});

const GoalSchema: z.ZodType<Goal> = GoalShape;

const NodeSessionSchema: z.ZodType<NodeSession> = z.strictObject({
  id: z.string(),
  owner: SessionOwner,
  node_id: z.string().nullable(),
  role: z.string(),
  harness: z.string(),
  client: z.string(),
  status: SessionStatus,
  task_state: TaskState.nullable(),
  process_alive: z.boolean(),
  error: z.string().nullable(),
  rounds: Count,
  created_at: Millis,
  open_turn: z.string().nullable(),
  schedulable: z.boolean(),
});

const WorkflowShape = z.strictObject({
  id: z.string(),
  goal_id: z.string(),
  project: z.string(),
  parent_workflow_id: z.string().nullable(),
  replaces_workflow_id: z.string().nullable(),
  replaced: z.boolean(),
  role_class: z.enum(["worker", "module_owner", "architect"]),
  module_name: z.string().nullable(),
  graph: z.enum(["explore", "execute"]),
  intent: z.string(),
  template: z.string(),
  closing_mode: z.enum(["git_archive", "none"]),
  closing_state: z.enum(["none", "running", "done"]),
  budget_exempt: z.boolean(),
  task_id: z.string().nullable(),
  title: z.string(),
  request: z.string(),
  state: WorkflowState,
  fault: z
    .strictObject({
      kind: z.enum(["closing_failed", "orphan_blocked", "driver_lost", "handoff_failed"]),
      reason: z.string().nullable(),
      at: Millis.nullable(),
    })
    .nullable(),
  verified_commit: z.string().nullable(),
  created_at: Millis,
  finished_at: Millis.nullable(),
  verified: z.boolean(),
});

const WorkflowWithSessions = WorkflowShape.extend({ sessions: z.array(NodeSessionSchema) });

const WorkflowSchema: z.ZodType<Workflow> = WorkflowWithSessions;

const WorkflowEdgeSchema: z.ZodType<WorkflowEdge> = z.strictObject({
  from: z.string(),
  to: z.string(),
  kind: z.enum(["depends_on", "basis"]),
});

const WorkflowDetailSchema: z.ZodType<WorkflowDetail> = WorkflowWithSessions.extend({
  edges: z.array(WorkflowEdgeSchema),
});

const BudgetUse = z.strictObject({ used: Count, limit: Count, remaining: Count });

const ScopeBudgetSchema: z.ZodType<ScopeBudget> = z.strictObject({
  scope_id: z.string(),
  goal_id: z.string(),
  module_name: z.string().nullable(),
  explore: BudgetUse,
  execute: BudgetUse,
});

const GoalDetailSchema: z.ZodType<GoalDetail> = GoalShape.extend({
  inputs: z.json(),
  workflows: z.array(WorkflowSchema),
  edges: z.array(WorkflowEdgeSchema),
  scope_budgets: z.array(ScopeBudgetSchema),
  escalation: z
    .strictObject({
      by_module: z.record(
        z.string(),
        z.strictObject({
          worker_count: Count,
          child_blocked_count: Count,
          escalated_blocked_count: Count,
          blocked_escalation_ratio: z.number().nullable(),
          escalations_per_worker: z.number().nullable(),
          reasons: z.array(z.string()),
        }),
      ),
    })
    .optional(),
});

const DispatchReceipt = z.strictObject({
  workflow_id: z.string(),
  state: WorkflowState,
  session_id: z.string().nullable(),
  budget_exempt: z.boolean(),
  scope_budget: z.nullable(ScopeBudgetSchema),
});

const QueueEventSchema: z.ZodType<QueueEvent> = z.strictObject({
  id: Count,
  target_workflow_id: z.string().nullable(),
  source: z.enum(["user", "engine", "session", "plugin"]),
  origin_kind: OriginKind,
  source_ref: z.string(),
  kind: z.string(),
  summary: z.string(),
  payload: z.json(),
  bytes: Count,
  dedup_key: z.string().nullable(),
  goal_id: z.string().nullable(),
  workflow_id: z.string().nullable(),
  state: EventState,
  consumed_session_id: z.string().nullable(),
  consumed_turn_id: z.string().nullable(),
  drop_reason: z.string().nullable(),
  created_at: Millis,
  resolved_at: Millis.nullable(),
});

const SessionShape = z.strictObject({
  id: z.string(),
  owner: SessionOwner,
  workflow_id: z.string().nullable(),
  node_id: z.string().nullable(),
  parent_session_id: z.string().nullable(),
  goal_id: z.string().nullable(),
  role: z.string(),
  permissions: z.array(Permission),
  harness: z.string(),
  model: z.string().nullable(),
  thinking: z.string().nullable(),
  configs: z.array(
    z.strictObject({
      id: z.string(),
      name: z.string(),
      category: z.enum(["mode", "model", "thought_level"]),
      current: z.string(),
      options: z.array(z.strictObject({ id: z.string(), name: z.string() })),
    }),
  ),
  config_change: z
    .strictObject({
      id: z.string(),
      config_id: z.string(),
      value: z.string(),
      status: z.enum(["queued", "applying", "applied", "failed"]),
      error: z.strictObject({ code: z.string(), message: z.string() }).nullable(),
    })
    .nullable(),
  client: z.string(),
  machines: z.array(z.strictObject({ name: z.string(), cwd: z.string() })),
  interactive: z.boolean(),
  project: z.string().nullable(),
  cwd: z.string(),
  status: SessionStatus,
  queued_at: Millis.nullable(),
  wake_at: Millis.nullable(),
  schedulable: z.boolean(),
  talking: z.boolean(),
  paused: z.boolean(),
  process_alive: z.boolean(),
  close_failed: z.boolean(),
  idle_close_at: Millis.nullable(),
  close_sent_at: Millis.nullable(),
  quota: z.strictObject({ retry_at: Millis, retries: Count }).nullable(),
  error: z.string().nullable(),
  task_state: TaskState.nullable(),
  rounds: Count,
  context_epoch: Count,
  created_at: Millis,
  open_turn: z.string().nullable(),
});

const SessionSchema: z.ZodType<Session> = SessionShape;

const TurnInputBlockSchema = z.strictObject({
  kind: z.enum(["user_message", "assistant_message", "context_injection", "event_envelope", "system_info"]),
  origin_kind: OriginKind,
  summary: z.string(),
  content: z.json(),
});

const SessionDetailSchema: z.ZodType<SessionDetail> = SessionShape.extend({
  turns: z.array(
    z.strictObject({
      id: z.string(),
      seq: Count,
      trigger: z.enum(["instruction", "user_message", "event_batch", "report_reply", "call_return", "wake", "resume"]),
      started_at: Millis,
      ended_at: Millis.nullable(),
      outcome: z.enum(["completed", "cancelled", "failed", "interrupted_restart"]).nullable(),
      report: z.json(),
      input_blocks: z.array(TurnInputBlockSchema),
    }),
  ),
  inbox: z.array(
    z.strictObject({
      id: Count,
      kind: z.enum(["instruction", "user_message", "report_reply", "call_return", "wake", "resume"]),
      origin_kind: OriginKind,
      body: z.json(),
      interrupt: z.boolean(),
      created_at: Millis,
    }),
  ),
  sub_calls: z.array(
    z.strictObject({
      id: z.string(),
      child_session_id: z.string(),
      preset: z.string(),
      state: z.enum(["pending", "returned", "failed", "cancelled"]),
      created_at: Millis,
      ended_at: Millis.nullable(),
    }),
  ),
});

const SessionReceipt = z.strictObject({ session_id: z.string(), turn_id: z.string().nullable() });

const ReportHeadShape = z.strictObject({
  seq: Count,
  id: z.string(),
  kind: ReportKind,
  workflow_id: z.string().nullable(),
  session_id: z.string().nullable(),
  goal_id: z.string().nullable(),
  name: z.string(),
  waiting: z.boolean(),
  version_count: Count,
});

const ReportLatestShape = z.strictObject({
  version: Count,
  title: z.string(),
  session: z.string().nullable(),
  role: z.string().nullable(),
  state: z.enum(["waiting", "answered", "skipped", "withdrawn"]).nullable(),
  at: Millis,
});

const ReportSummarySchema: z.ZodType<ReportSummary> = ReportHeadShape.extend({ latest: ReportLatestShape.nullable() });

const ReportDetailSchema: z.ZodType<ReportDetail> = ReportHeadShape.extend({
  versions: z.array(
    ReportLatestShape.extend({
      answer: z.json(),
      withdrawn_reason: z.string().nullable(),
      resolved_at: Millis.nullable(),
      feedback: z.array(z.strictObject({ text: z.string(), at: Millis })),
      entry: z.string(),
      page: z.string(),
      question: z.boolean(),
      share: z.strictObject({ shared: z.boolean(), url: z.string().nullable() }),
    }),
  ),
  has_more: z.boolean(),
});

const ReportReply = z.strictObject({
  report_id: z.string(),
  version: Count,
  session_id: z.string(),
  turn_id: z.string().nullable(),
});

const JobShape = z.strictObject({
  id: z.string(),
  session_id: z.string().nullable(),
  client: z.string(),
  command: z.string(),
  resource: z.string().nullable(),
  state: JobState,
  exit_code: z.number().int().nullable(),
  log_bytes: Count,
  created_at: Millis,
  started_at: Millis.nullable(),
  ended_at: Millis.nullable(),
});

const JobSchema: z.ZodType<Job> = JobShape;

const JobDetailSchema: z.ZodType<JobDetail> = JobShape.extend({ call_id: z.string().nullable(), log_path: z.string() });

const TerminalSchema: z.ZodType<Terminal> = z.strictObject({
  id: z.string(),
  client: z.string(),
  shell: z.string(),
  cwd: z.string(),
  cols: Count,
  rows: Count,
  attached: z.boolean(),
  created_at: Millis,
  last_activity_at: Millis,
});

const ProjectSchema: z.ZodType<Project> = z.strictObject({
  name: z.string(),
  kind: z.enum(["main", "repo", "plugin"]),
  client: z.string(),
  remote: z.string().nullable(),
  branch: z.string(),
  meta: z.string().nullable(),
  archived: z.boolean(),
  main_locked: z.boolean(),
  checkout: z
    .discriminatedUnion("state", [
      z.strictObject({ state: z.literal("pending"), client: z.string(), effect_id: z.string() }),
      z.strictObject({ state: z.literal("ok"), client: z.string() }),
      z.strictObject({ state: z.literal("failed"), client: z.string(), code: z.string(), message: z.string() }),
    ])
    .nullable(),
});

const JournalEntrySchema: z.ZodType<JournalEntry> = z.strictObject({
  seq: Count,
  at: Millis,
  kind: z.string(),
  goal_id: z.string().nullable(),
  project: z.string().nullable(),
  workflow_id: z.string().nullable(),
  session_id: z.string().nullable(),
  client: z.string().nullable(),
  summary: z.string(),
  detail: z.json(),
});

const Window = z.strictObject({ from_ms: Millis, to_ms: Millis });

const Effort = z.strictObject({
  leaves: z.strictObject({
    active_compute_ms: Count,
    async_background_ms: Count,
    system_queue_wait_ms: Count,
    human_wait_ms: Count,
  }),
  delegated: z.strictObject({ sub_session_wait_ms: Count, child_workflow_wait_ms: Count }),
  kinds: z.partialRecord(SpanKind, Count),
});

const PointEvent = z.strictObject({
  at_ms: Millis,
  kind: PointKind,
  goal_id: z.string().nullable(),
  workflow_id: z.string().nullable(),
  session_id: z.string().nullable(),
  detail: z.string().nullable(),
});

const SlowSpan = z.strictObject({
  session_id: z.string(),
  seq: Count,
  goal_id: z.string().nullable(),
  call_id: z.string().nullable(),
  kind: SpanKind,
  name: z.string().nullable(),
  precision: Precision,
  outcome: SpanOutcome,
  started_at_ms: Millis,
  duration_ms: Count,
});

const SpikeBucket = z.strictObject({
  from_ms: Millis,
  to_ms: Millis,
  kind: SpanKind,
  effort_ms: z.number(),
  baseline_ms: z.number(),
});

const StageTally = z.strictObject({
  stages: Count,
  total_ms: Count,
  succeeded: Count,
  failed: Count,
  cancelled: Count,
  backgrounded: Count,
  interrupted: Count,
});

const TelemetryWindowQuery = Object.freeze({ from: Millis, to: Millis });

const PluginSource = z.enum(["prebuilt", "client_build"]);

export const Health = defineRead(
  BOTH,
  "/api/health",
  NoQuery,
  z.strictObject({
    status: z.enum(["ok", "degraded"]),
    version: z.string(),
    instance: z.string(),
    planes: z.strictObject({
      control: z.array(z.string()).optional(),
      readonly: z.array(z.string()).optional(),
      share: z.array(z.string()).optional(),
      join: z.array(z.string()).optional(),
    }),
    telemetry_degraded: z.boolean(),
  }),
);

export const Capabilities = defineRead(
  BOTH,
  "/api/capabilities",
  NoQuery,
  z.strictObject({ access_mode: z.enum(["control", "readonly"]) }),
);

export const UiPlugins = defineRead(
  BOTH,
  "/api/ui/plugins",
  NoQuery,
  z.strictObject({
    plugins: z.array(
      z.strictObject({
        id: z.string(),
        build: z.string(),
        base_url: z.string(),
        source: PluginSource,
        stored_at: Millis,
        manifest: z.record(z.string(), z.json()),
      }),
    ),
    shell_build: z.string().nullable(),
  }),
);

const ShellSource = z.enum(["embedded", "uploaded"]);

const ShellBuild = z.strictObject({ build: z.string(), commit: z.string(), host_api_version: z.string() });

export const UiShell = defineRead(
  BOTH,
  "/api/ui/shell",
  NoQuery,
  z.strictObject({
    api_contract: z.string(),
    binary: z.string(),
    active: z.strictObject({ ...ShellBuild.shape, source: ShellSource }).nullable(),
    embedded: ShellBuild.nullable(),
    uploaded: z.array(
      z.strictObject({ build: z.string(), commit: z.string(), binary: z.string(), stored_at: Millis, active: z.boolean() }),
    ),
    rejected: z.strictObject({ build: z.string(), reason: z.string() }).nullable(),
  }),
);

export const ClientList = defineRead(BOTH, "/api/clients", LimitOnly, z.strictObject({ items: z.array(ClientSchema) }));

export const ClientSwitches = defineRead(
  BOTH,
  "/api/clients/{name}/switches",
  z.strictObject({ limit: Limit.optional(), before: Count.optional() }),
  z.strictObject({ items: z.array(VersionSwitchSchema), has_more: z.boolean() }),
);

export const ArtifactList = defineRead(
  CONTROL,
  "/api/artifacts",
  LimitOnly,
  z.strictObject({ items: z.array(ArtifactSchema) }),
);

export const HarnessBindings = defineRead(
  CONTROL,
  "/api/cfg/harness-bindings",
  NoQuery,
  z.strictObject({ items: z.array(HarnessBinding) }),
);

export const ResourceCapacity = defineRead(
  CONTROL,
  "/api/cfg/resource-capacity",
  NoQuery,
  z.strictObject({ items: z.array(CapacityOverride) }),
);

export const PluginEnvelopes = defineRead(
  CONTROL,
  "/api/cfg/plugin-envelopes",
  NoQuery,
  z.strictObject({ items: z.array(PluginEnvelope) }),
);

export const StateNamespace = defineRead(
  CONTROL,
  "/api/state/{namespace}",
  z.strictObject({ objects: z.string().optional() }),
  z.strictObject({ entries: z.array(StateEntry) }),
);

export const StateKey = defineRead(
  CONTROL,
  "/api/state/{namespace}/{object}/{key}",
  NoQuery,
  z.strictObject({ value: z.json().nullable(), version: Version, updated_us: Micros.nullable() }),
);

export const MainRepo = defineRead(
  BOTH,
  "/api/main-repo",
  NoQuery,
  z.strictObject({
    name: z.string().nullable(),
    client: z.string().nullable(),
    remote: z.string().nullable(),
    snapshot: z
      .strictObject({ id: Count, received_at: Millis, commits: Commits, files: z.array(z.string()) })
      .nullable(),
    rejected: z
      .strictObject({ id: Count, received_at: Millis, commits: Commits, errors: z.array(ConfigIssue) })
      .nullable(),
  }),
);

const Binding = z.strictObject({
  harness: z.string(),
  model: z.string().nullable(),
  thinking: z.string().nullable(),
  client_name: z.string().nullable(),
});

export const Catalog = defineRead(
  BOTH,
  "/api/catalog",
  NoQuery,
  z.strictObject({
    main_project: z.string(),
    main_client: z.string(),
    commits: Commits,
    roles: z.array(
      z.strictObject({
        ref: z.string(),
        permissions: z.array(Permission),
        executor: z.enum(["llm", "script", "http"]),
        tier: z.string().nullable(),
        binding: Binding.nullable(),
        unbound: z.string().optional(),
      }),
    ),
    workflows: z.array(
      z.strictObject({
        ref: z.string(),
        role_class: z.enum(["worker", "module_owner", "architect"]),
        graph: z.enum(["explore", "execute"]),
        closing_mode: z.enum(["git_archive", "none"]),
        budget_exempt: z.boolean(),
        chain: z.array(
          z.strictObject({
            node: z.string(),
            role: z.string(),
            rollback_to: z.string().nullable(),
            max_rounds: Count.nullable(),
          }),
        ),
      }),
    ),
    goals: z.array(
      z.strictObject({
        ref: z.string(),
        input_schema: z.json(),
        nodes: z.array(z.strictObject({ id: z.string(), workflow: z.string(), depends_on: z.array(z.string()) })),
      }),
    ),
    intents: z.record(z.string(), z.string()),
    harnesses: z.array(
      z.strictObject({ name: z.string(), default_mode: z.string().nullable(), capacity: Count.nullable() }),
    ),
    ui: z.array(z.string()),
  }),
);

export const ShortcutList = defineRead(
  CONTROL,
  "/api/shortcuts",
  NoQuery,
  z.strictObject({
    items: z.array(
      z.strictObject({ name: z.string(), project: z.string(), argv: z.array(z.string()), timeout_s: Count }),
    ),
  }),
);

export const ProjectList = defineRead(BOTH, "/api/projects", NoQuery, z.strictObject({ items: z.array(ProjectSchema) }));

export const GoalList = defineRead(
  BOTH,
  "/api/goals",
  z.strictObject({ ...SeqCursor, project: z.string().optional(), state: GoalState.optional() }),
  z.strictObject({ items: z.array(GoalSchema), has_more: z.boolean() }),
);

export const GoalGet = defineRead(BOTH, "/api/goals/{id}", NoQuery, GoalDetailSchema);

export const WorkflowGet = defineRead(BOTH, "/api/workflows/{id}", NoQuery, WorkflowDetailSchema);

export const EventList = defineRead(
  BOTH,
  "/api/events",
  z.strictObject({
    limit: Limit.optional(),
    before: Count.optional(),
    state: EventState.optional(),
    target: z.string().optional(),
  }),
  z.strictObject({ items: z.array(QueueEventSchema), has_more: z.boolean() }),
);

export const SessionList = defineRead(
  BOTH,
  "/api/sessions",
  z.strictObject({
    limit: Limit.optional(),
    owner: SessionOwner.optional(),
    goal_id: z.string().optional(),
    workflow_id: z.string().optional(),
    status: SessionStatus.optional(),
    before: z.string().optional(),
  }),
  z.strictObject({ items: z.array(SessionSchema), has_more: z.boolean() }),
);

export const SessionGet = defineRead(BOTH, "/api/sessions/{id}", NoQuery, SessionDetailSchema);

export const SessionBlocks = defineRead(
  BOTH,
  "/api/sessions/{id}/blocks",
  z.strictObject(SeqCursor),
  z.strictObject({ items: z.array(ChatBlockSchema), has_more: z.boolean() }),
);

export const TurnRaw = defineRead(
  BOTH,
  "/api/sessions/{id}/turns/{turn}/raw",
  NoQuery,
  z.strictObject({
    session_id: z.string(),
    turn_id: z.string(),
    at: Millis,
    bytes: Count,
    truncated: z.boolean(),
    raw: z.string(),
  }),
);

export const ReportList = defineRead(
  BOTH,
  "/api/reports",
  z.strictObject({
    ...SeqCursor,
    workflow_id: z.string().optional(),
    goal_id: z.string().optional(),
    session_id: z.string().optional(),
    kind: ReportKind.optional(),
    waiting: z.boolean().optional(),
  }),
  z.strictObject({ items: z.array(ReportSummarySchema), has_more: z.boolean() }),
);

export const ReportGet = defineRead(BOTH, "/api/reports/{id}", z.strictObject(SeqCursor), ReportDetailSchema);

export const JobList = defineRead(
  BOTH,
  "/api/jobs",
  z.strictObject({
    session_id: z.string().optional(),
    state: JobState.optional(),
    active: z.boolean().optional(),
    before: z.string().optional(),
    limit: Limit.optional(),
  }),
  z.strictObject({ items: z.array(JobSchema), has_more: z.boolean() }),
);

export const JobGet = defineRead(BOTH, "/api/jobs/{id}", NoQuery, JobDetailSchema);

export const JobLog = defineRead(
  BOTH,
  "/api/jobs/{id}/log",
  z.strictObject({ offset: Count.optional(), limit: Limit.optional() }),
  z.strictObject({
    id: z.string(),
    state: JobState,
    log_path: z.string(),
    log_bytes: Count,
    offset: Count,
    next_offset: Count,
    has_more: z.boolean(),
    text: z.string(),
  }),
);

export const TerminalList = defineRead(
  CONTROL,
  "/api/terminals",
  LimitOnly,
  z.strictObject({ items: z.array(TerminalSchema) }),
);

export const TelemetryPanel = defineRead(
  BOTH,
  "/api/telemetry/panel",
  z.strictObject({
    ...TelemetryWindowQuery,
    bucket_ms: z.number().int().positive().optional(),
    goal_id: z.string().optional(),
    include_postmortem: z.boolean().optional(),
  }),
  z.strictObject({
    window: Window,
    bucket_ms: Count,
    goal_id: z.string().nullable(),
    include_postmortem: z.boolean(),
    as_of_ms: Millis,
    buckets: z.array(
      z.strictObject({
        from_ms: Millis,
        to_ms: Millis,
        effort: Effort,
        inflight: Effort,
        wall_ms: Count,
        tokens: z.strictObject({
          input: Count,
          cache_read: Count,
          cache_write: Count,
          output: Count,
          reasoning: Count.nullable(),
          cost_microusd: Count.nullable(),
        }),
        tpm: z.strictObject({ total: z.number(), uncached: z.number(), output: z.number() }),
      }),
    ),
    points: z.array(PointEvent),
    points_truncated: z.boolean(),
  }),
);

export const TelemetryWaterfall = defineRead(
  BOTH,
  "/api/telemetry/goals/{id}/waterfall",
  NoQuery,
  z.strictObject({
    goal_id: z.string(),
    as_of_ms: Millis,
    sessions: z.array(
      z.strictObject({
        session_id: z.string(),
        workflow_id: z.string().nullable(),
        effort: Effort,
        bars: z.array(
          z.strictObject({ kind: SpanKind, started_at_ms: Millis, ended_at_ms: Millis, inflight: z.boolean() }),
        ),
      }),
    ),
    truncated: z.boolean(),
  }),
);

export const TelemetryCalls = defineRead(
  BOTH,
  "/api/telemetry/sessions/{id}/calls",
  z.strictObject({ after_seq: Count.optional(), limit: Limit.optional() }),
  z.strictObject({
    session_id: z.string(),
    items: z.array(
      z.strictObject({
        seq: Count,
        turn_id: z.string().nullable(),
        turn_seq: Count.nullable(),
        batch_id: z.string().nullable(),
        call_id: z.string().nullable(),
        kind: SpanKind,
        name: z.string().nullable(),
        precision: Precision,
        outcome: SpanOutcome,
        started_at_ms: Millis,
        duration_ms: Count,
        ended_at_ms: Millis,
        is_postmortem: z.boolean(),
        input_tokens: Count.nullable(),
        cache_read_tokens: Count.nullable(),
        cache_write_tokens: Count.nullable(),
        output_tokens: Count.nullable(),
        reasoning_tokens: Count.nullable(),
        ttft_ms: Count.nullable(),
        cost_microusd: Count.nullable(),
      }),
    ),
    next_cursor: Count.nullable(),
  }),
);

export const TelemetryTopSlow = defineRead(
  BOTH,
  "/api/telemetry/top-slow",
  z.strictObject({ ...TelemetryWindowQuery, limit: Limit.optional() }),
  z.strictObject({
    window: Window,
    limit: Count,
    tools: z.array(SlowSpan),
    scripts: z.array(SlowSpan),
    jobs: z.array(SlowSpan),
    queues: z.array(SlowSpan),
    tallies: z.partialRecord(z.enum(["tool_call", "script_exec", "background_job", "resource_queue"]), StageTally),
  }),
);

export const TelemetryAnomalies = defineRead(
  BOTH,
  "/api/telemetry/anomalies",
  z.strictObject(TelemetryWindowQuery),
  z.strictObject({
    window: Window,
    bucket_ms: Count,
    points: z.array(PointEvent),
    points_truncated: z.boolean(),
    spikes: z.array(SpikeBucket),
    outcomes: z.partialRecord(
      SpanKind,
      z.partialRecord(z.enum(["error", "cancelled", "timeout", "interrupted_restart"]), Count),
    ),
  }),
);

export const TelemetryDiagnose = defineRead(
  BOTH,
  "/api/telemetry/diagnose/{target}",
  NoQuery,
  z.strictObject({
    target: z.strictObject({ kind: z.enum(["goal", "workflow", "session"]), id: z.string() }),
    as_of_ms: Millis,
    effort: Effort,
    leaf_share: z
      .strictObject({
        active_compute: z.number(),
        async_background: z.number(),
        system_queue_wait: z.number(),
        human_wait: z.number(),
      })
      .nullable(),
    bottlenecks: z.array(
      z.strictObject({ kind: SpanKind, name: z.string().nullable(), count: Count, total_ms: Count, max_ms: Count }),
    ),
    spikes: z.array(SpikeBucket),
    events: z.partialRecord(PointKind, Count),
  }),
);

export const JournalList = defineRead(
  BOTH,
  "/api/journal",
  z.strictObject({
    ...SeqCursor,
    goal_id: z.string().optional(),
    project: z.string().optional(),
    since: Millis.optional(),
    until: Millis.optional(),
  }),
  z.strictObject({ items: z.array(JournalEntrySchema), has_more: z.boolean() }),
);

export const DocList = defineRead(
  BOTH,
  "/api/docs",
  z.strictObject({ query: z.string().optional(), since: Count.optional(), limit: Limit.optional() }),
  z.strictObject({
    items: z.array(z.strictObject({ name: z.string(), bytes: Count })),
    next_since: Count.nullable(),
  }),
);

export const DocRead = defineRead(
  BOTH,
  "/api/docs",
  z.strictObject({ name: z.string().min(1), since: Count.optional(), limit: Limit.optional() }),
  z.strictObject({
    name: z.string(),
    bytes: Count,
    since: Count,
    content: z.string(),
    next_since: Count.nullable(),
  }),
);

export const StatePut = defineWrite(
  "PUT",
  "/api/state/{namespace}/{object}/{key}",
  z.strictObject({ value: z.json(), if_version: Version.optional() }),
  z.strictObject({ version: Version, updated_us: Micros }),
);

export const StateDelete = defineRoute({
  method: "DELETE",
  path: "/api/state/{namespace}/{object}/{key}",
  planes: CONTROL,
  write: true,
  query: z.strictObject({ if_version: Version.optional() }),
  body: null,
  response: z.strictObject({ deleted: z.boolean() }),
  status: 200,
});

export const JoinCodeCreate = defineWrite(
  "POST",
  "/api/join-codes",
  null,
  z.strictObject({ code: z.string(), expires_at: Millis }),
);

export const ClientRemove = defineWrite(
  "DELETE",
  "/api/clients/{name}",
  null,
  z.strictObject({ name: z.string(), state: z.literal("left") }),
);

export const ArtifactUpload = defineRoute({
  method: "POST",
  path: "/api/artifacts",
  planes: CONTROL,
  write: true,
  query: z.strictObject({ version: z.string().min(1), os: z.string().min(1), arch: z.string().min(1) }),
  body: z.instanceof(Blob),
  response: ArtifactSchema,
  status: 200,
});

export const UiShellUpload = defineRoute({
  method: "PUT",
  path: "/api/ui/shell",
  planes: CONTROL,
  write: true,
  query: z.strictObject({ sha256: z.string().regex(/^[0-9a-f]{64}$/) }),
  body: z.instanceof(Blob),
  response: z.strictObject({ build: z.string(), commit: z.string(), source: z.literal("uploaded") }),
  status: 200,
});

export const UiShellActivate = defineWrite(
  "POST",
  "/api/ui/shell/activate",
  z.strictObject({ build: z.string().min(1) }),
  z.strictObject({ build: z.string().nullable(), source: ShellSource }),
);

export const ClientSwitchVersion = defineWrite(
  "POST",
  "/api/clients/{name}/switch-version",
  z.strictObject({ sha256: z.string() }),
  VersionSwitchSchema,
);

export const HarnessBindingsPut = defineWrite(
  "PUT",
  "/api/cfg/harness-bindings",
  z.strictObject({ items: z.array(HarnessBindingInput).max(1000) }),
  z.strictObject({ items: z.array(HarnessBinding) }),
);

export const ResourceCapacityPut = defineWrite(
  "PUT",
  "/api/cfg/resource-capacity",
  z.strictObject({ items: z.array(CapacityOverride).max(1000) }),
  z.strictObject({ items: z.array(CapacityOverride) }),
);

export const PluginEnvelopesPut = defineWrite(
  "PUT",
  "/api/cfg/plugin-envelopes",
  z.strictObject({ items: z.array(PluginEnvelope).max(1000) }),
  z.strictObject({ items: z.array(PluginEnvelope) }),
);

export const MainRepoPut = defineWrite(
  "PUT",
  "/api/main-repo",
  z.strictObject({ client: z.string(), name: z.string(), remote: z.string().nullable().optional() }),
  z.strictObject({ client: z.string(), name: z.string(), remote: z.string().nullable() }),
);

export const ShortcutRun = defineWrite(
  "POST",
  "/api/shortcuts/{name}/run",
  null,
  z.strictObject({ session_id: z.string() }),
);

export const GoalCreate = defineWrite(
  "POST",
  "/api/goals",
  z.strictObject({
    kind: GoalKind,
    project: z.string(),
    title: z.string(),
    request: z.string().nullable().optional(),
    template: z.string().nullable().optional(),
    inputs: z.json().optional(),
    idempotency_key: z.string().nullable().optional(),
  }),
  z.strictObject({ goal_id: z.string(), workflow_ids: z.array(z.string()), session_ids: z.array(z.string()) }),
);

export const GoalTerminate = defineWrite(
  "POST",
  "/api/goals/{id}/terminate",
  z.strictObject({ reason: z.string() }),
  z.strictObject({ goal_id: z.string(), workflow_id: z.null(), terminated: Count }),
);

export const GoalArchitectReplace = defineWrite(
  "POST",
  "/api/goals/{id}/architect-replace",
  z.strictObject({
    request: z.string(),
    project: z.string().nullable().optional(),
    template: z.string().nullable().optional(),
    adopt_children: z.boolean().nullable().optional(),
    idempotency_key: z.string().nullable().optional(),
  }),
  DispatchReceipt,
);

export const GoalBudget = defineWrite(
  "POST",
  "/api/goals/{id}/budget",
  z.strictObject({
    module_name: z.string().nullable().optional(),
    explore_limit: Count.optional(),
    execute_limit: Count.optional(),
  }),
  ScopeBudgetSchema,
);

export const WorkflowSend = defineWrite(
  "POST",
  "/api/workflows/{id}/send",
  z.strictObject({
    message: z.string(),
    node_id: z.string().nullable().optional(),
    interrupt: z.boolean().nullable().optional(),
    images: z.array(z.string()).optional(),
    idempotency_key: z.string().nullable().optional(),
  }),
  z.strictObject({ workflow_id: z.string(), target_node_id: z.string(), target_session_id: z.string() }),
);

export const WorkflowTerminate = defineWrite(
  "POST",
  "/api/workflows/{id}/terminate",
  z.strictObject({ reason: z.string() }),
  z.strictObject({ goal_id: z.string(), workflow_id: z.string(), terminated: Count }),
);

const WorkflowAck = z.strictObject({ workflow_id: z.string() });

export const WorkflowRetryClosing = defineWrite("POST", "/api/workflows/{id}/retry-closing", null, WorkflowAck);

export const WorkflowRetryHandoff = defineWrite("POST", "/api/workflows/{id}/retry-handoff", null, WorkflowAck);

export const WorkflowClearFault = defineWrite("POST", "/api/workflows/{id}/clear-fault", null, WorkflowAck);

export const WorkflowReplace = defineWrite(
  "POST",
  "/api/workflows/{id}/replace",
  z.strictObject({
    request: z.string().nullable().optional(),
    template: z.string().nullable().optional(),
    adopt_children: z.boolean().nullable().optional(),
  }),
  DispatchReceipt,
);

export const WorkflowVerify = defineWrite(
  "POST",
  "/api/workflows/{id}/verify",
  null,
  z.strictObject({
    workflow_id: z.string(),
    state: WorkflowState,
    verified: z.literal(true),
    session_id: z.string().nullable(),
  }),
);

export const EventEmit = defineWrite(
  "POST",
  "/api/events",
  z.strictObject({
    plugin: z.string(),
    kind: z.string(),
    summary: z.string(),
    payload: z.json().optional(),
    idempotency_key: z.string().nullable().optional(),
  }),
  z.strictObject({ id: Count, dedup_hit: z.boolean() }),
);

export const EventDrop = defineWrite(
  "POST",
  "/api/events/{id}/drop",
  z.strictObject({ reason: z.string() }),
  z.strictObject({ id: Count, state: z.literal("dropped") }),
);

export const RouterMessage = defineWrite(
  "POST",
  "/api/router/messages",
  z.strictObject({ text: z.string() }),
  z.strictObject({ id: Count }),
);

export const RouterRebuild = defineWrite(
  "POST",
  "/api/router/rebuild",
  z.null(),
  z.strictObject({
    session_id: z.string(),
    harness: z.string(),
    model: z.string().nullable(),
    thinking: z.string().nullable(),
    client: z.string(),
    context_epoch: Count,
  }),
);

export const SessionCreate = defineWrite(
  "POST",
  "/api/sessions",
  z.strictObject({
    client: z.string(),
    harness: z.string(),
    permissions: z.array(Permission),
    project: z.string().nullable().optional(),
    settings: z
      .strictObject({
        mode: z.string().nullable().optional(),
        model: z.string().nullable().optional(),
        thinking: z.string().nullable().optional(),
      })
      .nullable()
      .optional(),
    cwd: z.string().nullable().optional(),
    machines: z
      .array(z.strictObject({ name: z.string(), cwd: z.string() }))
      .nullable()
      .optional(),
  }),
  z.strictObject({ session_id: z.string() }),
);

export const SessionMessage = defineWrite(
  "POST",
  "/api/sessions/{id}/messages",
  z.strictObject({ text: z.string() }),
  SessionReceipt,
);

export const SessionCancel = defineWrite("POST", "/api/sessions/{id}/cancel", null, SessionReceipt);

export const SessionClose = defineWrite("POST", "/api/sessions/{id}/close", null, SessionReceipt);

export const SessionConfigure = defineWrite(
  "POST",
  "/api/sessions/{id}/config",
  z.strictObject({ config_id: z.string(), value: z.string() }),
  z.strictObject({ id: z.string() }),
);

export const SessionTakeover = defineWrite("POST", "/api/sessions/{id}/takeover", null, SessionReceipt);

export const SessionHandback = defineWrite("POST", "/api/sessions/{id}/handback", null, SessionReceipt);

export const SessionRetry = defineWrite("POST", "/api/sessions/{id}/retry", null, SessionReceipt);

export const SessionConfirmCloseFailed = defineWrite(
  "POST",
  "/api/sessions/{id}/confirm-close-failed",
  null,
  SessionReceipt,
);

export const ReportAnswer = defineWrite(
  "POST",
  "/api/reports/{id}/answer",
  z.strictObject({ version: Count, answer: z.json() }),
  ReportReply,
);

export const ReportSkip = defineWrite(
  "POST",
  "/api/reports/{id}/skip",
  z.strictObject({ version: Count, reason: z.string().nullable().optional() }),
  ReportReply,
);

export const ReportFeedback = defineWrite(
  "POST",
  "/api/reports/{id}/feedback",
  z.strictObject({ version: Count, text: z.string() }),
  ReportReply,
);

export const ReportShare = defineWrite(
  "PUT",
  "/api/reports/{id}/versions/{v}/share",
  z.strictObject({ shared: z.boolean() }),
  z.strictObject({ report_id: z.string(), version: Count, shared: z.boolean(), path: z.string().nullable() }),
);

export const JobKill = defineRoute({
  method: "POST",
  path: "/api/jobs/{id}/kill",
  planes: CONTROL,
  write: true,
  query: NoQuery,
  body: null,
  response: z.strictObject({ id: z.string(), state: z.enum(["killed", "running"]) }),
  status: 202,
});

export const TerminalCreate = defineWrite(
  "POST",
  "/api/terminals",
  z.strictObject({
    client: z.string(),
    shell: z.string().optional(),
    cwd: z.string().optional(),
    cols: z.number().int().positive(),
    rows: z.number().int().positive(),
  }),
  TerminalSchema,
);

export const TerminalDelete = defineRoute({
  method: "DELETE",
  path: "/api/terminals/{id}",
  planes: CONTROL,
  write: true,
  query: NoQuery,
  body: null,
  response: z.null(),
  status: 204,
});

export const ToolCall = defineWrite(
  "POST",
  "/api/tools/call",
  z.strictObject({ host: z.string(), tool: z.literal("view"), arguments: z.record(z.string(), z.json()) }),
  z.strictObject({
    content: z.array(
      z.discriminatedUnion("type", [
        z.strictObject({ type: z.literal("text"), text: z.string() }),
        z.strictObject({ type: z.literal("image"), data: z.string(), mimeType: z.string() }),
      ]),
    ),
    is_error: z.boolean(),
  }),
);

export const JournalAppend = defineWrite(
  "POST",
  "/api/journal",
  z.strictObject({
    summary: z.string(),
    detail: z.json().optional(),
    goal_id: z.string().nullable().optional(),
    project: z.string().nullable().optional(),
  }),
  z.strictObject({ journal_id: Count }),
);

export const READ_ROUTES = Object.freeze({
  Health,
  Capabilities,
  UiPlugins,
  UiShell,
  ClientList,
  ClientSwitches,
  ArtifactList,
  HarnessBindings,
  ResourceCapacity,
  PluginEnvelopes,
  StateNamespace,
  StateKey,
  MainRepo,
  Catalog,
  ShortcutList,
  ProjectList,
  GoalList,
  GoalGet,
  WorkflowGet,
  EventList,
  SessionList,
  SessionGet,
  SessionBlocks,
  TurnRaw,
  ReportList,
  ReportGet,
  JobList,
  JobGet,
  JobLog,
  TerminalList,
  TelemetryPanel,
  TelemetryWaterfall,
  TelemetryCalls,
  TelemetryTopSlow,
  TelemetryAnomalies,
  TelemetryDiagnose,
  JournalList,
  DocList,
  DocRead,
});

export const WRITE_ROUTES = Object.freeze({
  createJoinCode: JoinCodeCreate,
  removeClient: ClientRemove,
  uploadArtifact: ArtifactUpload,
  uploadShell: UiShellUpload,
  activateShell: UiShellActivate,
  switchVersion: ClientSwitchVersion,
  saveHarnessBindings: HarnessBindingsPut,
  saveResourceCapacity: ResourceCapacityPut,
  savePluginEnvelopes: PluginEnvelopesPut,
  registerMainRepo: MainRepoPut,
  runShortcut: ShortcutRun,
  createGoal: GoalCreate,
  terminateGoal: GoalTerminate,
  replaceArchitect: GoalArchitectReplace,
  raiseBudget: GoalBudget,
  sendToWorkflow: WorkflowSend,
  terminateWorkflow: WorkflowTerminate,
  retryClosing: WorkflowRetryClosing,
  retryHandoff: WorkflowRetryHandoff,
  clearFault: WorkflowClearFault,
  replaceWorkflow: WorkflowReplace,
  verifyWorkflow: WorkflowVerify,
  emitEvent: EventEmit,
  dropEvent: EventDrop,
  messageRouter: RouterMessage,
  rebuildRouter: RouterRebuild,
  createSession: SessionCreate,
  sendMessage: SessionMessage,
  cancelSession: SessionCancel,
  closeSession: SessionClose,
  configureSession: SessionConfigure,
  takeoverSession: SessionTakeover,
  handbackSession: SessionHandback,
  retrySession: SessionRetry,
  confirmCloseFailed: SessionConfirmCloseFailed,
  answerReport: ReportAnswer,
  skipReport: ReportSkip,
  sendFeedback: ReportFeedback,
  shareReportVersion: ReportShare,
  killJob: JobKill,
  createTerminal: TerminalCreate,
  closeTerminal: TerminalDelete,
  callTool: ToolCall,
  appendJournal: JournalAppend,
});
