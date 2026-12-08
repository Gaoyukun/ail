export const INTERACTION_KINDS = Object.freeze([
  "event.enqueued",
  "event.dropped",
  "event.delivered",
  "session.message",
  "session.cancel",
  "session.takeover",
  "session.handback",
  "workflow.dispatched",
  "workflow.replaced",
  "workflow.sent",
  "workflow.terminated",
  "workflow.verified",
  "workflow.unlocked",
  "chain.moved",
  "workflow.closing",
  "report.pushed",
  "report.withdrawn",
  "report.replied",
  "subcall.started",
  "subcall.ended",
  "job.started",
  "job.ended",
  "resource.queued",
  "resource.granted",
  "resource.released",
  "resource.cancelled",
  "client.online",
  "client.offline",
  "client.switch",
] as const);

export type InteractionKind = (typeof INTERACTION_KINDS)[number];

export type AccessMode = "control" | "readonly";

export type Viewport = "desktop" | "narrow";

export type Json = string | number | boolean | null | readonly Json[] | { readonly [key: string]: Json };

export type Permission =
  | "workspace_read"
  | "workspace_write"
  | "goal_manage"
  | "workflow_dispatch"
  | "module_dispatch"
  | "workflow_control"
  | "event_emit"
  | "assistant_call"
  | "report_review"
  | "report_present"
  | "worktree_manage"
  | "observe_board"
  | "observe_detail"
  | "observe_catalog"
  | "spec_write"
  | "workflow_verify";

export type GoalKind = "Story" | "Epic" | "Playbook";
export type GoalState = "running" | "waiting" | "failed" | "completed" | "terminated";
export type WorkflowState = "pending" | "queued" | "running" | "waiting" | "blocked" | "failed" | "done" | "terminated";
export type RoleClass = "worker" | "module_owner" | "architect";
export type Graph = "explore" | "execute";
export type ClosingMode = "git_archive" | "none";
export type ClosingState = "none" | "running" | "done";
export type FaultKind = "closing_failed" | "orphan_blocked" | "driver_lost" | "handoff_failed";
export type SessionOwner = "workflow" | "session" | "server" | "user";
export type SessionStatus = "queued" | "running" | "ready" | "failed";
export type TaskState = "active" | "waiting" | "blocked" | "done" | "terminated";
export type OriginKind = "human" | "router" | "architect" | "module_owner" | "worker" | "engine" | "plugin";
export type TurnTrigger = "instruction" | "user_message" | "event_batch" | "report_reply" | "call_return" | "wake" | "resume";
export type TurnOutcome = "completed" | "cancelled" | "failed" | "interrupted_restart";
export type JobState = "queued" | "running" | "exited" | "killed" | "lost";
export type ClientState = "online" | "offline" | "switching" | "left";
export type SwitchPhase = "preflight" | "draining" | "swapping" | "handshake";
export type SwitchOutcomePhase = SwitchPhase | "done" | "rolled_back" | "failed";
export type EventSource = "user" | "engine" | "session" | "plugin";
export type EventState = "pending" | "delivered" | "dropped";
export type ReportKind = "review" | "presentation";
export type ReportState = "waiting" | "answered" | "skipped" | "withdrawn";
export type ChatBlockKind = "user_message" | "assistant_message" | "context_injection" | "event_envelope" | "system_info";

export interface ClientSwitch {
  readonly id: number;
  readonly from_version: string;
  readonly to_version: string;
  readonly phase: SwitchPhase;
  readonly started_at: number;
}

export interface Client {
  readonly name: string;
  readonly online: boolean;
  readonly state: ClientState;
  readonly is_main: boolean;
  readonly os: string;
  readonly arch: string;
  readonly version: string;
  readonly capabilities: readonly string[];
  readonly harnesses: readonly { readonly name: string; readonly version: string }[];
  readonly home: string | null;
  readonly joined_at: number;
  readonly last_seen_at: number;
  readonly active_switch: ClientSwitch | null;
}

export interface VersionSwitch {
  readonly id: number;
  readonly client: string;
  readonly from_version: string;
  readonly to_version: string;
  readonly artifact_sha256: string;
  readonly phase: SwitchOutcomePhase;
  readonly error: string | null;
  readonly started_at: number;
  readonly ended_at: number | null;
}

export interface Artifact {
  readonly sha256: string;
  readonly size: number;
  readonly uploaded_at: number;
  readonly version: string;
  readonly os: string;
  readonly arch: string;
}

export interface Goal {
  readonly seq: number;
  readonly id: string;
  readonly kind: GoalKind;
  readonly title: string;
  readonly state: GoalState;
  readonly project: string | null;
  readonly template: string | null;
  readonly explicitly_terminated: boolean;
  readonly pending_handoffs: number;
  readonly archived: boolean;
  readonly created_at: number;
  readonly finished_at: number | null;
  readonly nodes: { readonly total: number; readonly by_state: Readonly<Partial<Record<WorkflowState, number>>> };
}

export interface WorkflowFault {
  readonly kind: FaultKind;
  readonly reason: string | null;
  readonly at: number | null;
}

export interface NodeSession {
  readonly id: string;
  readonly owner: SessionOwner;
  readonly node_id: string | null;
  readonly role: string;
  readonly harness: string;
  readonly client: string;
  readonly status: SessionStatus;
  readonly task_state: TaskState | null;
  readonly process_alive: boolean;
  readonly error: string | null;
  readonly rounds: number;
  readonly created_at: number;
  readonly open_turn: string | null;
  readonly schedulable: boolean;
}

export interface WorkflowSummary {
  readonly id: string;
  readonly goal_id: string;
  readonly project: string;
  readonly parent_workflow_id: string | null;
  readonly replaces_workflow_id: string | null;
  readonly replaced: boolean;
  readonly role_class: RoleClass;
  readonly module_name: string | null;
  readonly graph: Graph;
  readonly intent: string;
  readonly template: string;
  readonly closing_mode: ClosingMode;
  readonly closing_state: ClosingState;
  readonly budget_exempt: boolean;
  readonly task_id: string | null;
  readonly title: string;
  readonly request: string;
  readonly state: WorkflowState;
  readonly fault: WorkflowFault | null;
  readonly verified_commit: string | null;
  readonly created_at: number;
  readonly finished_at: number | null;
  readonly verified: boolean;
}

export interface Workflow extends WorkflowSummary {
  readonly sessions: readonly NodeSession[];
}

export interface WorkflowEdge {
  readonly from: string;
  readonly to: string;
  readonly kind: "depends_on" | "basis";
}

export interface WorkflowDetail extends Workflow {
  readonly edges: readonly WorkflowEdge[];
}

export interface BudgetUse {
  readonly used: number;
  readonly limit: number;
  readonly remaining: number;
}

export interface ScopeBudget {
  readonly scope_id: string;
  readonly goal_id: string;
  readonly module_name: string | null;
  readonly explore: BudgetUse;
  readonly execute: BudgetUse;
}

export interface ModuleEscalation {
  readonly worker_count: number;
  readonly child_blocked_count: number;
  readonly escalated_blocked_count: number;
  readonly blocked_escalation_ratio: number | null;
  readonly escalations_per_worker: number | null;
  readonly reasons: readonly string[];
}

export interface GoalDetail extends Goal {
  readonly inputs: Json;
  readonly workflows: readonly Workflow[];
  readonly edges: readonly WorkflowEdge[];
  readonly scope_budgets: readonly ScopeBudget[];
  readonly escalation?: { readonly by_module: Readonly<Record<string, ModuleEscalation>> };
}

export interface QueueEvent {
  readonly id: number;
  readonly target_workflow_id: string | null;
  readonly source: EventSource;
  readonly origin_kind: OriginKind;
  readonly source_ref: string;
  readonly kind: string;
  readonly summary: string;
  readonly payload: Json;
  readonly bytes: number;
  readonly dedup_key: string | null;
  readonly goal_id: string | null;
  readonly workflow_id: string | null;
  readonly state: EventState;
  readonly consumed_session_id: string | null;
  readonly consumed_turn_id: string | null;
  readonly drop_reason: string | null;
  readonly created_at: number;
  readonly resolved_at: number | null;
}

export interface SessionConfig {
  readonly id: string;
  readonly name: string;
  readonly category: "mode" | "model" | "thought_level";
  readonly current: string;
  readonly options: readonly { readonly id: string; readonly name: string }[];
}

export interface SessionConfigChange {
  readonly id: string;
  readonly config_id: string;
  readonly value: string;
  readonly status: "queued" | "applying" | "applied" | "failed";
  readonly error: { readonly code: string; readonly message: string } | null;
}

export interface Machine {
  readonly name: string;
  readonly cwd: string;
}

export interface Session {
  readonly id: string;
  readonly owner: SessionOwner;
  readonly workflow_id: string | null;
  readonly node_id: string | null;
  readonly parent_session_id: string | null;
  readonly goal_id: string | null;
  readonly role: string;
  readonly permissions: readonly Permission[];
  readonly harness: string;
  readonly model: string | null;
  readonly thinking: string | null;
  readonly configs: readonly SessionConfig[];
  readonly config_change: SessionConfigChange | null;
  readonly client: string;
  readonly machines: readonly Machine[];
  readonly interactive: boolean;
  readonly project: string | null;
  readonly cwd: string;
  readonly status: SessionStatus;
  readonly queued_at: number | null;
  readonly wake_at: number | null;
  readonly schedulable: boolean;
  readonly talking: boolean;
  readonly paused: boolean;
  readonly process_alive: boolean;
  readonly close_failed: boolean;
  readonly idle_close_at: number | null;
  readonly close_sent_at: number | null;
  readonly quota: { readonly retry_at: number; readonly retries: number } | null;
  readonly error: string | null;
  readonly task_state: TaskState | null;
  readonly rounds: number;
  readonly context_epoch: number;
  readonly created_at: number;
  readonly open_turn: string | null;
}

export interface TurnInputBlock {
  readonly kind: ChatBlockKind;
  readonly origin_kind: OriginKind;
  readonly summary: string;
  readonly content: Json;
}

export interface Turn {
  readonly id: string;
  readonly seq: number;
  readonly trigger: TurnTrigger;
  readonly started_at: number;
  readonly ended_at: number | null;
  readonly outcome: TurnOutcome | null;
  readonly report: Json;
  readonly input_blocks: readonly TurnInputBlock[];
}

export interface InboxItem {
  readonly id: number;
  readonly kind: "instruction" | "user_message" | "report_reply" | "call_return" | "wake" | "resume";
  readonly origin_kind: OriginKind;
  readonly body: Json;
  readonly interrupt: boolean;
  readonly created_at: number;
}

export interface SubCall {
  readonly id: string;
  readonly child_session_id: string;
  readonly preset: string;
  readonly state: "pending" | "returned" | "failed" | "cancelled";
  readonly created_at: number;
  readonly ended_at: number | null;
}

export interface SessionDetail extends Session {
  readonly turns: readonly Turn[];
  readonly inbox: readonly InboxItem[];
  readonly sub_calls: readonly SubCall[];
}

export interface ChatBlock {
  readonly seq: number;
  readonly turn_id: string;
  readonly context_epoch: number;
  readonly kind: ChatBlockKind;
  readonly origin_kind: OriginKind | null;
  readonly summary: string;
  readonly content: Json;
  readonly at: number;
}

export interface ReportHead {
  readonly seq: number;
  readonly id: string;
  readonly kind: ReportKind;
  readonly workflow_id: string | null;
  readonly session_id: string | null;
  readonly goal_id: string | null;
  readonly name: string;
  readonly waiting: boolean;
  readonly version_count: number;
}

export interface ReportLatest {
  readonly version: number;
  readonly title: string;
  readonly session: string | null;
  readonly role: string | null;
  readonly state: ReportState | null;
  readonly at: number;
}

export interface ReportSummary extends ReportHead {
  readonly latest: ReportLatest | null;
}

export interface ReportVersion extends ReportLatest {
  readonly answer: Json;
  readonly withdrawn_reason: string | null;
  readonly resolved_at: number | null;
  readonly feedback: readonly { readonly text: string; readonly at: number }[];
  readonly entry: string;
  readonly page: string;
  readonly question: boolean;
  readonly share: { readonly shared: boolean; readonly url: string | null };
}

export interface ReportDetail extends ReportHead {
  readonly versions: readonly ReportVersion[];
  readonly has_more: boolean;
}

export interface Job {
  readonly id: string;
  readonly session_id: string | null;
  readonly client: string;
  readonly command: string;
  readonly resource: string | null;
  readonly state: JobState;
  readonly exit_code: number | null;
  readonly log_bytes: number;
  readonly created_at: number;
  readonly started_at: number | null;
  readonly ended_at: number | null;
}

export interface JobDetail extends Job {
  readonly call_id: string | null;
  readonly log_path: string;
}

export interface Terminal {
  readonly id: string;
  readonly client: string;
  readonly shell: string;
  readonly cwd: string;
  readonly cols: number;
  readonly rows: number;
  readonly attached: boolean;
  readonly created_at: number;
  readonly last_activity_at: number;
}

export interface Project {
  readonly name: string;
  readonly kind: "main" | "repo" | "plugin";
  readonly client: string;
  readonly remote: string | null;
  readonly branch: string;
  readonly meta: string | null;
  readonly archived: boolean;
  readonly main_locked: boolean;
  readonly checkout:
    | { readonly state: "pending"; readonly client: string; readonly effect_id: string }
    | { readonly state: "ok"; readonly client: string }
    | { readonly state: "failed"; readonly client: string; readonly code: string; readonly message: string }
    | null;
}

export interface JournalEntry {
  readonly seq: number;
  readonly at: number;
  readonly kind: string;
  readonly goal_id: string | null;
  readonly project: string | null;
  readonly workflow_id: string | null;
  readonly session_id: string | null;
  readonly client: string | null;
  readonly summary: string;
  readonly detail: Json;
}

export type EntityRef =
  | { readonly kind: "human" }
  | { readonly kind: "desk" }
  | { readonly kind: "router"; readonly session_id: string }
  | { readonly kind: "workflow"; readonly id: string }
  | { readonly kind: "session"; readonly id: string }
  | { readonly kind: "job"; readonly id: string }
  | { readonly kind: "resource"; readonly key: string; readonly client: string }
  | { readonly kind: "client"; readonly name: string }
  | { readonly kind: "project"; readonly name: string }
  | { readonly kind: "plugin"; readonly id: string };

export interface DomainInteraction {
  readonly seq: number;
  readonly at: number;
  readonly kind: InteractionKind;
  readonly from: EntityRef;
  readonly to: EntityRef;
  readonly goal_id: string | null;
  readonly detail: Readonly<Record<string, string | number | boolean | null>>;
}

export interface ResyncMark {
  readonly kind: "resync";
  readonly epoch: number;
}

export type InteractionWindow = readonly (DomainInteraction | ResyncMark)[];

export interface Connection {
  readonly status: "connecting" | "open" | "closed";
  readonly accessMode: AccessMode | null;
  readonly shellBuild: string | null;
  readonly epoch: number;
}

export interface WorldSnapshot {
  readonly connection: Connection;
  readonly clients: readonly Client[];
  readonly goals: readonly Goal[];
  readonly goalDetails: Readonly<Record<string, GoalDetail>>;
  readonly workflows: readonly Workflow[];
  readonly edges: readonly WorkflowEdge[];
  readonly sessions: readonly Session[];
  readonly events: readonly QueueEvent[];
  readonly reports: readonly ReportSummary[];
  readonly jobs: readonly Job[];
}

export type ViewTarget =
  | { readonly view: "goal"; readonly goal_id: string; readonly workflow_id?: string }
  | { readonly view: "session"; readonly session_id: string }
  | { readonly view: "report"; readonly report_id: string; readonly version?: number }
  | { readonly view: "job"; readonly job_id: string }
  | { readonly view: "terminal"; readonly terminal_id: string }
  | { readonly view: "config" }
  | { readonly view: "journal" }
  | { readonly view: "telemetry" }
  | { readonly view: "plugin"; readonly plugin_id: string; readonly view_id: string };

export interface Navigation {
  readonly openView: (target: ViewTarget) => void;
}
