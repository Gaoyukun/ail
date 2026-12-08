import { describe, expect, it } from "vitest";
import type { ReportLatest } from "../../src/domain/model.ts";
import {
  groupReports,
  groupedCount,
  pendingArchive,
  presentations,
  runningJobSessions,
  toneCounts,
  waitingReviews,
  workflowTone,
  workflowsOfTone,
} from "../../src/ui/tone.ts";
import { goal, report, session, workflow } from "../views/goal/fixtures.ts";
import { jobOf } from "../views/jobs/fixtures.ts";

const latest = (at: number): ReportLatest => ({ version: 1, title: "t", session: null, role: null, state: null, at });

const none = (): ReadonlySet<string> => new Set<string>();

describe("f_9_tone", () => {
  it("f_9_tone_follows_the_workflow_and_its_sessions", () => {
    expect(workflowTone(workflow("w", { state: "done" }), none())).toBeNull();
    expect(workflowTone(workflow("w", { state: "terminated" }), none())).toBeNull();
    expect(workflowTone(workflow("w", { state: "failed", sessions: [session("s", { schedulable: false })] }), none())).toBe("talk");
    expect(workflowTone(workflow("w", { state: "failed" }), none())).toBe("danger");
    expect(workflowTone(workflow("w", { state: "blocked" }), none())).toBe("danger");
    expect(workflowTone(workflow("w", { state: "waiting" }), none())).toBe("warn");
    expect(workflowTone(workflow("w", { state: "running" }), none())).toBe("info");
    expect(workflowTone(workflow("w", { state: "running", closing_state: "running" }), none())).toBe("idle");
    expect(workflowTone(workflow("w", { state: "pending", sessions: [session("s1")] }), new Set(["s1"]))).toBe("info");
    expect(workflowTone(workflow("w", { state: "pending" }), none())).toBe("idle");
  });

  it("f_9_tone_five_counts_and_the_lists_behind_them", () => {
    const jobs = [jobOf("j1", { session_id: "s9" }), jobOf("j2", { session_id: "s8", state: "exited" })];
    expect([...runningJobSessions(jobs)]).toEqual(["s9"]);
    const workflows = [
      workflow("a", { state: "failed" }),
      workflow("b", { state: "blocked" }),
      workflow("c", { state: "running" }),
      workflow("d", { state: "pending", sessions: [session("s9")] }),
      workflow("e", { state: "waiting" }),
      workflow("f", { state: "waiting", sessions: [session("s7", { schedulable: false })] }),
      workflow("g", { state: "done" }),
      workflow("h", { state: "pending" }),
    ];
    const goals = [
      goal({ id: "g1", state: "completed", finished_at: 10 }),
      goal({ id: "g2", state: "terminated", finished_at: 20 }),
      goal({ id: "g3", state: "completed", finished_at: 30 }),
      goal({ id: "g4", state: "running" }),
    ];
    expect(toneCounts(workflows, jobs, goals, ["g3"])).toEqual({ danger: 2, info: 2, warn: 1, talk: 1, ok: 2 });
    expect(workflowsOfTone(workflows, jobs, "danger").map((item) => item.id)).toEqual(["a", "b"]);
    expect(workflowsOfTone(workflows, jobs, "info").map((item) => item.id)).toEqual(["c", "d"]);
    expect(workflowsOfTone(workflows, jobs, "talk").map((item) => item.id)).toEqual(["f"]);
  });

  it("f_9_tone_pending_archive_lists_ended_unarchived_goals_newest_first", () => {
    const goals = [
      goal({ id: "g1", state: "completed", finished_at: 10 }),
      goal({ id: "g2", state: "terminated", finished_at: null, created_at: 40 }),
      goal({ id: "g3", state: "completed", finished_at: 30 }),
      goal({ id: "g4", state: "failed" }),
    ];
    expect(pendingArchive(goals, ["g3"]).map((item) => item.id)).toEqual(["g2", "g1"]);
  });

  it("f_9_tone_reports_group_by_goal_waiting_first_then_newest", () => {
    const reports = [
      report("r1", { goal_id: "g1", latest: latest(10) }),
      report("r2", { goal_id: "g2", latest: latest(50) }),
      report("r3", { goal_id: "g1", waiting: true, latest: latest(5) }),
      report("r4", { goal_id: null, kind: "presentation", latest: latest(60) }),
      report("r5", { goal_id: "g2", kind: "presentation", latest: latest(70) }),
    ];
    const groups = groupReports(reports);
    expect(groups.map((group) => [group.goalId, group.waiting, group.reports.map((item) => item.id)])).toEqual([
      ["g1", 1, ["r3", "r1"]],
      ["g2", 0, ["r5", "r2"]],
      [null, 0, ["r4"]],
    ]);
    expect(groupedCount(groups)).toBe(5);
    expect(waitingReviews(reports).flatMap((group) => group.reports.map((item) => item.id))).toEqual(["r3"]);
    expect(presentations(reports).map((group) => group.goalId)).toEqual(["g2", null]);
  });
});
