import type { GoalDetail, NodeSession, ReportSummary, ScopeBudget, Workflow } from "../../../src/domain/model.ts";

export const GOAL_ID = "g-1";

const AT = 1_765_000_000_000;

export const session = (id: string, patch: Partial<NodeSession> = {}): NodeSession => ({
  id,
  owner: "workflow",
  node_id: "n1",
  role: "test/worker",
  harness: "mock",
  client: "c1",
  status: "running",
  task_state: "active",
  process_alive: true,
  error: null,
  rounds: 1,
  created_at: AT,
  open_turn: null,
  schedulable: true,
  ...patch,
});

export const workflow = (id: string, patch: Partial<Workflow> = {}): Workflow => ({
  id,
  goal_id: GOAL_ID,
  project: "main",
  parent_workflow_id: null,
  replaces_workflow_id: null,
  replaced: false,
  role_class: "worker",
  module_name: null,
  graph: "execute",
  intent: "implement",
  template: "tools/step",
  closing_mode: "none",
  closing_state: "none",
  budget_exempt: false,
  task_id: null,
  title: `Workflow ${id}`,
  request: "do the work",
  state: "pending",
  fault: null,
  verified_commit: null,
  created_at: AT,
  finished_at: null,
  verified: false,
  sessions: [],
  ...patch,
});

export const scope = (patch: Partial<ScopeBudget> = {}): ScopeBudget => ({
  scope_id: "scope-top",
  goal_id: GOAL_ID,
  module_name: null,
  explore: { used: 1, limit: 3, remaining: 2 },
  execute: { used: 2, limit: 5, remaining: 3 },
  ...patch,
});

export const goal = (patch: Partial<GoalDetail> = {}): GoalDetail => ({
  seq: 1,
  id: GOAL_ID,
  kind: "Story",
  title: "A goal",
  state: "running",
  project: "main",
  template: null,
  explicitly_terminated: false,
  pending_handoffs: 0,
  archived: false,
  created_at: AT,
  finished_at: null,
  nodes: { total: 0, by_state: {} },
  inputs: {},
  workflows: [],
  edges: [],
  scope_budgets: [],
  ...patch,
});

export const report = (id: string, patch: Partial<ReportSummary> = {}): ReportSummary => ({
  seq: 1,
  id,
  kind: "review",
  workflow_id: null,
  session_id: null,
  goal_id: GOAL_ID,
  name: `report-${id}`,
  waiting: false,
  version_count: 1,
  latest: null,
  ...patch,
});
