import type { Goal, Job, ReportSummary, Workflow } from "../runtime/reads.tsx";

export type Tone = "danger" | "info" | "warn" | "talk" | "idle";

export type CountTone = "danger" | "info" | "warn" | "talk" | "ok";

export const COUNT_TONES: readonly CountTone[] = Object.freeze(["danger", "info", "warn", "talk", "ok"]);

export type ToneCounts = Readonly<Record<CountTone, number>>;

const ENDED_WORKFLOW: readonly Workflow["state"][] = Object.freeze(["done", "terminated"]);

const ENDED_GOAL: readonly Goal["state"][] = Object.freeze(["completed", "terminated"]);

export const workflowEnded = (workflow: Workflow): boolean => ENDED_WORKFLOW.includes(workflow.state);

export const runningJobSessions = (jobs: readonly Job[]): ReadonlySet<string> =>
  new Set(jobs.flatMap((job) => (job.state === "running" && job.session_id !== null ? [job.session_id] : [])));

export const workflowTone = (workflow: Workflow, running: ReadonlySet<string>): Tone | null => {
  if (workflowEnded(workflow)) {
    return null;
  }
  if (workflow.sessions.some((session) => !session.schedulable)) {
    return "talk";
  }
  if (workflow.state === "failed" || workflow.state === "blocked") {
    return "danger";
  }
  if (workflow.state === "waiting") {
    return "warn";
  }
  if (
    (workflow.state === "running" && workflow.closing_state !== "running") ||
    workflow.sessions.some((session) => running.has(session.id))
  ) {
    return "info";
  }
  return "idle";
};

export const workflowsOfTone = (workflows: readonly Workflow[], jobs: readonly Job[], tone: Tone): readonly Workflow[] => {
  const running = runningJobSessions(jobs);
  return workflows.filter((workflow) => workflowTone(workflow, running) === tone);
};

export const pendingArchive = (goals: readonly Goal[], archived: readonly string[]): readonly Goal[] =>
  goals
    .filter((goal) => ENDED_GOAL.includes(goal.state) && !archived.includes(goal.id))
    .sort((a, b) => (b.finished_at ?? b.created_at) - (a.finished_at ?? a.created_at));

export const toneCounts = (
  workflows: readonly Workflow[],
  jobs: readonly Job[],
  goals: readonly Goal[],
  archived: readonly string[],
): ToneCounts => {
  const running = runningJobSessions(jobs);
  const counts = { danger: 0, info: 0, warn: 0, talk: 0, ok: pendingArchive(goals, archived).length };
  for (const workflow of workflows) {
    const tone = workflowTone(workflow, running);
    if (tone !== null && tone !== "idle") {
      counts[tone] += 1;
    }
  }
  return counts;
};

export interface ReportGroup {
  readonly goalId: string | null;
  readonly waiting: number;
  readonly reports: readonly ReportSummary[];
}

const reportAt = (report: ReportSummary): number => report.latest?.at ?? 0;

const waitingFirst = (a: ReportSummary, b: ReportSummary): number =>
  Number(b.waiting) - Number(a.waiting) || reportAt(b) - reportAt(a);

export const groupReports = (reports: readonly ReportSummary[]): readonly ReportGroup[] => {
  const groups = new Map<string | null, ReportSummary[]>();
  for (const report of reports) {
    const list = groups.get(report.goal_id) ?? [];
    list.push(report);
    groups.set(report.goal_id, list);
  }
  const newest = (group: ReportGroup): number => Math.max(0, ...group.reports.map(reportAt));
  return [...groups]
    .map(([goalId, list]): ReportGroup => {
      const sorted = [...list].sort(waitingFirst);
      return { goalId, waiting: sorted.filter((report) => report.waiting).length, reports: sorted };
    })
    .sort((a, b) => Number(b.waiting > 0) - Number(a.waiting > 0) || newest(b) - newest(a));
};

export const waitingReviews = (reports: readonly ReportSummary[]): readonly ReportGroup[] =>
  groupReports(reports.filter((report) => report.kind === "review" && report.waiting));

export const presentations = (reports: readonly ReportSummary[]): readonly ReportGroup[] =>
  groupReports(reports.filter((report) => report.kind === "presentation"));

export const groupedCount = (groups: readonly ReportGroup[]): number =>
  groups.reduce((sum, group) => sum + group.reports.length, 0);
