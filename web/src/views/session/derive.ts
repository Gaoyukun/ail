import type { Job, Session, SubCall } from "../../runtime/views.tsx";
import { jobTone } from "../../ui/session-state.ts";
import type { TrackTone } from "../../ui/session-state.ts";

export const SESSION_COMMANDS = Object.freeze([
  "messages",
  "cancel",
  "takeover",
  "handback",
  "retry",
  "close",
  "confirm-close-failed",
  "config",
] as const);

export type SessionCommand = (typeof SESSION_COMMANDS)[number];

export type SessionEnablement = Readonly<Record<SessionCommand, boolean>>;

const LIVE_TASK_STATES: readonly string[] = Object.freeze(["active", "waiting", "blocked"]);

export const isLive = (session: Pick<Session, "owner" | "task_state">): boolean =>
  session.owner === "workflow" && session.task_state !== null && LIVE_TASK_STATES.includes(session.task_state);

export const isScheduled = (session: Pick<Session, "owner" | "task_state">, parentCall: SubCall["state"] | null): boolean | null => {
  switch (session.owner) {
    case "workflow":
      return isLive(session);
    case "session":
      return parentCall === null ? null : parentCall === "pending";
    case "server":
      return true;
    case "user":
      return false;
  }
};

export const isTakenOver = (session: Pick<Session, "owner" | "task_state" | "schedulable">, parentCall: SubCall["state"] | null): boolean =>
  session.owner !== "user" && !session.schedulable && isScheduled(session, parentCall) !== false;

const CONFIG_OWNERS: readonly string[] = Object.freeze(["user", "server"]);

export const sessionEnablement = (session: Session, parentCall: SubCall["state"] | null): SessionEnablement => {
  const intact = !session.close_failed;
  const openTurn = session.open_turn !== null;
  const scheduled = isScheduled(session, parentCall);
  const changing = session.config_change !== null && (session.config_change.status === "queued" || session.config_change.status === "applying");
  return {
    messages: session.interactive && intact && session.owner !== "server",
    cancel: openTurn || session.status === "queued",
    takeover: session.owner !== "user" && session.schedulable && scheduled !== false,
    handback: session.owner !== "user" && !session.schedulable,
    retry: intact && session.status === "failed",
    close:
      intact &&
      session.close_sent_at === null &&
      !(session.status === "running" && !openTurn) &&
      (session.process_alive || openTurn || session.status === "queued"),
    "confirm-close-failed": session.close_failed && session.close_sent_at === null,
    config: session.interactive && intact && CONFIG_OWNERS.includes(session.owner) && !changing && session.configs.length > 0,
  };
};

export const SESSION_PAGE = 50;

export interface SessionFilter {
  readonly status: string;
  readonly owner: string;
  readonly goal_id: string;
  readonly workflow_id: string;
}

export const NO_FILTER: SessionFilter = Object.freeze({ status: "", owner: "", goal_id: "", workflow_id: "" });

export interface SessionListQuery {
  readonly limit: number;
  readonly status?: Session["status"];
  readonly owner?: Session["owner"];
  readonly goal_id?: string;
  readonly workflow_id?: string;
  readonly before?: string;
}

const STATUSES: readonly string[] = Object.freeze(["queued", "running", "ready", "failed"]);

const OWNERS: readonly string[] = Object.freeze(["workflow", "session", "server", "user"]);

const isStatus = (value: string): value is Session["status"] => STATUSES.includes(value);

const isOwner = (value: string): value is Session["owner"] => OWNERS.includes(value);

export const sessionListQuery = (filter: SessionFilter, before: string | null): SessionListQuery => {
  const goal = filter.goal_id.trim();
  const workflow = filter.workflow_id.trim();
  return {
    limit: SESSION_PAGE,
    ...(isStatus(filter.status) ? { status: filter.status } : {}),
    ...(isOwner(filter.owner) ? { owner: filter.owner } : {}),
    ...(goal === "" ? {} : { goal_id: goal }),
    ...(workflow === "" ? {} : { workflow_id: workflow }),
    ...(before === null ? {} : { before }),
  };
};

export const aliasOf = (aliases: Readonly<Record<string, string>>, name: string | null): string | null =>
  name === null ? null : (aliases[name] ?? name);

export const wakeCountdown = (wakeAt: number | null, now: number): number | null =>
  wakeAt === null ? null : Math.max(0, Math.ceil((wakeAt - now) / 1000));

export interface TrackCounts {
  readonly total: number;
  readonly running: number;
  readonly done: number;
  readonly failed: number;
  readonly stopped: number;
}

const countTrack = (tones: readonly TrackTone[]): TrackCounts => ({
  total: tones.length,
  running: tones.filter((tone) => tone === "running").length,
  done: tones.filter((tone) => tone === "done").length,
  failed: tones.filter((tone) => tone === "failed").length,
  stopped: tones.filter((tone) => tone === "stopped").length,
});

export const callTone = (call: Pick<SubCall, "state">): TrackTone => {
  switch (call.state) {
    case "pending":
      return "running";
    case "returned":
      return "done";
    case "failed":
      return "failed";
    case "cancelled":
      return "stopped";
  }
};

export const jobTrack = (jobs: readonly Pick<Job, "state" | "exit_code">[]): TrackCounts => countTrack(jobs.map(jobTone));

export const callTrack = (calls: readonly Pick<SubCall, "state">[]): TrackCounts => countTrack(calls.map(callTone));
