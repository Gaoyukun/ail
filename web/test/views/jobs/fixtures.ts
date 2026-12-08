import type { Job, JobDetail } from "../../../src/domain/model.ts";

export const jobOf = (id: string, overrides: Partial<Job> = {}): Job => ({
  id,
  session_id: "s_1-1",
  client: "workstation",
  command: "cargo test --workspace",
  resource: null,
  state: "running",
  exit_code: null,
  log_bytes: 0,
  created_at: 1_000,
  started_at: 1_500,
  ended_at: null,
  ...overrides,
});

export const jobDetailOf = (id: string, overrides: Partial<Job> = {}): JobDetail => ({
  ...jobOf(id, overrides),
  call_id: "c_1",
  log_path: `job-logs/${id}.log`,
});
