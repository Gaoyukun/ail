import type { Job } from "../../runtime/views.tsx";

export const COMMAND_PREFIX = 80;

export const commandPrefix = (command: string): string => {
  const text = command.trim();
  const [line = ""] = text.split("\n", 1);
  if (line.length > COMMAND_PREFIX) {
    return `${line.slice(0, COMMAND_PREFIX - 1)}…`;
  }
  return line.length < text.length ? `${line}…` : line;
};

export const canKill = (job: Pick<Job, "state">): boolean => job.state === "queued" || job.state === "running";

export const jobTime = (job: Pick<Job, "started_at" | "created_at">): number => job.started_at ?? job.created_at;
