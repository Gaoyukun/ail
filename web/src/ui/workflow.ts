import type { Session } from "@ail/ui-sdk";
import type { GoalDetail, Job, NodeSession, Workflow, WorkflowState } from "../runtime/reads.tsx";
import { workflowTone } from "./tone.ts";
import type { Tone } from "./tone.ts";

export const isFinished = (state: WorkflowState): boolean => state === "done" || state === "terminated";

const LIVE_TASK_STATES: readonly string[] = Object.freeze(["active", "waiting", "blocked"]);

export const liveSessions = (workflow: Pick<Workflow, "sessions">): readonly NodeSession[] =>
  workflow.sessions.filter(
    (session) => session.owner === "workflow" && session.task_state !== null && LIVE_TASK_STATES.includes(session.task_state),
  );

export const liveSession = (workflow: Pick<Workflow, "sessions">): NodeSession | null => liveSessions(workflow)[0] ?? null;

export const takenOver = (workflow: Pick<Workflow, "sessions" | "state">): boolean => {
  const live = liveSession(workflow);
  return live !== null && !isFinished(workflow.state) && !live.schedulable;
};

export const latestArchitect = (goal: Pick<GoalDetail, "workflows">): Workflow | null =>
  goal.workflows
    .filter((workflow) => workflow.role_class === "architect" && !workflow.replaced)
    .reduce<Workflow | null>((latest, workflow) => (latest === null || workflow.created_at >= latest.created_at ? workflow : latest), null);

export interface WorkflowControls {
  readonly verify: boolean;
  readonly send: boolean;
  readonly terminate: boolean;
  readonly retryClosing: boolean;
  readonly retryHandoff: boolean;
  readonly clearFault: boolean;
  readonly replace: boolean;
}

const replaceable = (goal: GoalDetail, workflow: Workflow): boolean => {
  if (goal.explicitly_terminated || workflow.replaced || workflow.closing_state === "done") {
    return false;
  }
  if (workflow.role_class === "architect") {
    return goal.kind === "Epic" && latestArchitect(goal)?.id === workflow.id;
  }
  if (goal.kind === "Playbook") {
    return false;
  }
  const parent = goal.workflows.find((candidate) => candidate.id === workflow.parent_workflow_id);
  if (parent === undefined) {
    return workflow.role_class === "worker" && workflow.parent_workflow_id === null && goal.kind === "Story";
  }
  return !isFinished(parent.state);
};

export const workflowControls = (goal: GoalDetail, workflow: Workflow): WorkflowControls => {
  const open = !goal.explicitly_terminated;
  const lives = liveSessions(workflow);
  const live = lives[0] ?? null;
  const fault = workflow.fault?.kind ?? null;
  return {
    verify: open && workflow.state !== "terminated" && !workflow.verified,
    send:
      open &&
      workflow.state !== "terminated" &&
      workflow.sessions.length > 0 &&
      lives.length <= 1 &&
      (live !== null || workflow.state === "done" || workflow.state === "failed"),
    terminate: workflow.state !== "terminated" && workflow.closing_state !== "done",
    retryClosing: fault === "closing_failed",
    retryHandoff: open && fault === "handoff_failed",
    clearFault:
      open &&
      !isFinished(workflow.state) &&
      fault !== "closing_failed" &&
      (fault !== null || live?.status === "failed"),
    replace: replaceable(goal, workflow),
  };
};

export type BodyResult<T, E extends string> = { readonly ok: true; readonly body: T } | { readonly ok: false; readonly error: E };

export const sendBody = (message: string): BodyResult<{ readonly message: string }, "message"> =>
  message.trim() === "" ? { ok: false, error: "message" } : { ok: true, body: { message: message.trim() } };

export type CardTone = Tone | "ok";

export const CARD_MARKS: Readonly<Record<CardTone, string>> = Object.freeze({
  danger: "✗",
  warn: "■",
  talk: "◆",
  info: "●",
  idle: "○",
  ok: "✓",
});

export const cardTone = (workflow: Workflow, running: ReadonlySet<string>): CardTone => workflowTone(workflow, running) ?? "ok";

export const TONE_RANK: Readonly<Record<CardTone, number>> = Object.freeze({ talk: 0, danger: 1, warn: 2, info: 3, idle: 4, ok: 5 });

export interface Trigger {
  readonly kind: "corrects" | "map";
  readonly from: Workflow;
}

export const triggerOf = (workflow: Workflow, workflows: readonly Workflow[]): Trigger | null => {
  const find = (id: string | null): Workflow | undefined => (id === null ? undefined : workflows.find((candidate) => candidate.id === id));
  const replaced = find(workflow.replaces_workflow_id);
  if (replaced !== undefined) {
    return { kind: "corrects", from: replaced };
  }
  const parent = find(workflow.parent_workflow_id);
  return parent === undefined ? null : { kind: "map", from: parent };
};

export type LineMark = "closing" | "queue" | "wake" | "background" | "quota";

export type LineHead =
  | { readonly kind: "done" | "stopped" | "corrected" | "failed" | "blocked" | "waiting" | "pending" | "closing" | "background" }
  | { readonly kind: "talking"; readonly role: string }
  | { readonly kind: "fault"; readonly fault: NonNullable<Workflow["fault"]>["kind"] }
  | { readonly kind: "quota" | "wake"; readonly at: number }
  | { readonly kind: "queue"; readonly harness: string }
  | { readonly kind: "running"; readonly roles: readonly string[] };

export interface StatusLine {
  readonly head: LineHead;
  readonly mark: LineMark | null;
  readonly rest: string | null;
}

const line = (head: LineHead, rest: string | null = null, mark: LineMark | null = null): StatusLine => ({ head, mark, rest });

export interface ErrorText {
  readonly code: string | null;
  readonly message: string;
}

const CODED = /^([A-Z][A-Z0-9_]*): ([\s\S]+)$/;

export const errorText = (text: string): ErrorText => {
  const [, code, message] = CODED.exec(text) ?? [];
  return code === undefined || message === undefined ? { code: null, message: text } : { code, message };
};

export const nodeSessions = (workflow: Pick<Workflow, "sessions">): readonly NodeSession[] =>
  workflow.sessions.filter((session) => session.owner === "workflow").sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));

export const statusLine = (
  workflow: Workflow,
  sessions: ReadonlyMap<string, Session>,
  running: ReadonlySet<string>,
): StatusLine | null => {
  if (workflow.state === "done") {
    return line({ kind: "done" });
  }
  if (workflow.state === "terminated") {
    return line({ kind: workflow.replaced ? "corrected" : "stopped" });
  }
  const live = liveSession(workflow);
  const errorOf = (): string | null => liveSessions(workflow).find((session) => session.error !== null)?.error ?? null;
  const talking = liveSessions(workflow).find((session) => !session.schedulable);
  if (talking !== undefined) {
    return line({ kind: "talking", role: talking.role }, talking.error);
  }
  if (workflow.fault !== null) {
    return line({ kind: "fault", fault: workflow.fault.kind }, workflow.fault.reason);
  }
  if (workflow.state === "failed") {
    return line({ kind: "failed" }, errorOf());
  }
  if (workflow.state === "blocked") {
    return line({ kind: "blocked" }, errorOf());
  }
  if (workflow.state === "waiting") {
    return line({ kind: "waiting" });
  }
  if (workflow.closing_state === "running") {
    return line({ kind: "closing" }, null, "closing");
  }
  const full = live === null ? undefined : sessions.get(live.id);
  const quota = full?.quota ?? null;
  if (quota !== null) {
    return line({ kind: "quota", at: quota.retry_at }, null, "quota");
  }
  const wake = full?.wake_at ?? null;
  if (wake !== null) {
    return line({ kind: "wake", at: wake }, null, "wake");
  }
  if (workflow.state === "queued" || live?.status === "queued") {
    return line({ kind: "queue", harness: live?.harness ?? "" }, null, "queue");
  }
  const inTurn = liveSessions(workflow).filter((session) => session.open_turn !== null);
  if (inTurn.length > 0) {
    return line({ kind: "running", roles: inTurn.map((session) => session.role) });
  }
  if (workflow.sessions.some((session) => running.has(session.id))) {
    return line({ kind: "background" }, null, "background");
  }
  if (workflow.state === "pending") {
    return line({ kind: "pending" });
  }
  return null;
};

export type StepState = "done" | "talk" | "running" | "danger" | "warn" | "idle" | "waiting" | "closing" | "dropped";

export interface FlowStep {
  readonly session: NodeSession;
  readonly current: boolean;
  readonly inTurn: boolean;
  readonly state: StepState;
}

const stepState = (workflow: Workflow, session: NodeSession, current: boolean, running: ReadonlySet<string>): StepState => {
  const live = session.task_state !== null && LIVE_TASK_STATES.includes(session.task_state);
  if (live && !session.schedulable && !isFinished(workflow.state)) {
    return "talk";
  }
  if (workflow.state === "terminated") {
    return session.task_state === "done" ? "done" : "dropped";
  }
  if (workflow.state === "done" || !live) {
    return "done";
  }
  if (current && workflow.closing_state === "running") {
    return "closing";
  }
  if (current) {
    if (session.open_turn !== null) {
      return "running";
    }
    if (workflow.state === "failed" || workflow.state === "blocked" || session.status === "failed") {
      return "danger";
    }
    if (workflow.state === "waiting") {
      return "warn";
    }
  }
  if (running.has(session.id)) {
    return "running";
  }
  return current ? "idle" : "waiting";
};

export const flowSteps = (workflow: Workflow, running: ReadonlySet<string>): readonly FlowStep[] => {
  const current = liveSession(workflow)?.id ?? null;
  return nodeSessions(workflow).map((session) => ({
    session,
    current: session.id === current,
    inTurn: session.open_turn !== null,
    state: stepState(workflow, session, session.id === current, running),
  }));
};

export type Background = { readonly kind: "job"; readonly job: Job } | { readonly kind: "session"; readonly session: Session };

export type BackgroundTone = "running" | "done" | "failed" | "stopped" | "waiting";

export const BACKGROUND_FOLD = 3;

export const backgroundOf = (sessionId: string, jobs: readonly Job[], sessions: readonly Session[]): readonly Background[] => [
  ...jobs.filter((job) => job.session_id === sessionId).map((job): Background => ({ kind: "job", job })),
  ...sessions
    .filter((session) => session.parent_session_id === sessionId)
    .map((session): Background => ({ kind: "session", session })),
];

export const backgroundId = (item: Background): string => (item.kind === "job" ? `job:${item.job.id}` : `session:${item.session.id}`);

export const backgroundTone = (item: Background): BackgroundTone => {
  if (item.kind === "job") {
    switch (item.job.state) {
      case "running":
        return "running";
      case "queued":
        return "waiting";
      case "exited":
        return item.job.exit_code === 0 ? "done" : "failed";
      case "killed":
      case "lost":
        return "stopped";
    }
  }
  switch (item.session.status) {
    case "running":
      return "running";
    case "queued":
      return "waiting";
    case "failed":
      return "failed";
    case "ready":
      return "done";
  }
};
