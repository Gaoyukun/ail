import type { Job, Session } from "../runtime/views.tsx";

export type TrackTone = "running" | "done" | "failed" | "stopped";

export const jobTone = (job: Pick<Job, "state" | "exit_code">): TrackTone => {
  switch (job.state) {
    case "queued":
    case "running":
      return "running";
    case "exited":
      return job.exit_code === 0 ? "done" : "failed";
    case "lost":
      return "failed";
    case "killed":
      return "stopped";
  }
};

export const jobSessions = (jobs: readonly Pick<Job, "session_id" | "state" | "exit_code">[]): ReadonlySet<string> =>
  new Set(jobs.filter((job) => jobTone(job) === "running").flatMap((job) => (job.session_id === null ? [] : [job.session_id])));

export const sessionBusy = (session: Pick<Session, "id" | "open_turn" | "status">, working: ReadonlySet<string>): boolean =>
  session.open_turn !== null || session.status === "running" || (session.status === "ready" && working.has(session.id));

export type SessionDot = "error" | "running" | "complete";

export const sessionDot = (session: Pick<Session, "id" | "open_turn" | "status" | "close_failed">, working: ReadonlySet<string>): SessionDot => {
  if (session.status === "failed" || session.close_failed) {
    return "error";
  }
  return session.status === "queued" || sessionBusy(session, working) ? "running" : "complete";
};
