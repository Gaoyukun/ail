import { describe, expect, it } from "vitest";
import { jobSessions, sessionBusy, sessionDot } from "../../src/ui/session-state.ts";
import { sessionOf } from "../views/fixtures.ts";
import { jobOf } from "../views/jobs/fixtures.ts";

describe("f_9_session_state", () => {
  it("f_9_session_state_busy_counts_turns_runs_and_running_jobs", () => {
    const working = jobSessions([
      jobOf("j_1", { session_id: "s_job", state: "running" }),
      jobOf("j_2", { session_id: "s_queued_job", state: "queued" }),
      jobOf("j_3", { session_id: "s_done_job", state: "exited", exit_code: 0 }),
      jobOf("j_4", { session_id: null, state: "running" }),
    ]);
    expect([...working].sort()).toEqual(["s_job", "s_queued_job"]);
    expect(sessionBusy(sessionOf({ id: "s_job" }), working)).toBe(true);
    expect(sessionBusy(sessionOf({ id: "s_done_job" }), working)).toBe(false);
    expect(sessionBusy(sessionOf({ id: "s_idle", open_turn: "t_1" }), working)).toBe(true);
    expect(sessionBusy(sessionOf({ id: "s_idle", status: "running" }), working)).toBe(true);
    expect(sessionBusy(sessionOf({ id: "s_job", status: "failed" }), working)).toBe(false);
  });

  it("f_9_session_tab_dot_follows_v0_1_1_rc", () => {
    const working = jobSessions([jobOf("j_1", { session_id: "s_job", state: "running" })]);
    expect(sessionDot(sessionOf({ id: "s_job", status: "ready" }), working)).toBe("running");
    expect(sessionDot(sessionOf({ id: "s_idle", status: "ready" }), working)).toBe("complete");
    expect(sessionDot(sessionOf({ id: "s_idle", status: "ready", open_turn: "t_1" }), working)).toBe("running");
    expect(sessionDot(sessionOf({ id: "s_idle", status: "running" }), working)).toBe("running");
    expect(sessionDot(sessionOf({ id: "s_idle", status: "queued" }), working)).toBe("running");
    expect(sessionDot(sessionOf({ id: "s_job", status: "failed" }), working)).toBe("error");
    expect(sessionDot(sessionOf({ id: "s_idle", status: "ready", close_failed: true }), working)).toBe("error");
  });
});
