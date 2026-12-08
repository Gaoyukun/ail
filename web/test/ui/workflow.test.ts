import { describe, expect, it } from "vitest";
import type { Session } from "../../src/domain/model.ts";
import {
  backgroundOf,
  backgroundTone,
  flowSteps,
  liveSession,
  sendBody,
  statusLine,
  takenOver,
  triggerOf,
  workflowControls,
} from "../../src/ui/workflow.ts";
import { goal, session, workflow } from "../views/goal/fixtures.ts";
import { jobOf } from "../views/jobs/fixtures.ts";

const none = (): ReadonlySet<string> => new Set<string>();

const noSessions = (): ReadonlyMap<string, Session> => new Map();

describe("f_9_workflow_live_and_takeover", () => {
  it("f_9_the_live_session_is_the_workflow_owned_session_with_an_open_task", () => {
    const live = session("s-live");
    const subject = workflow("w1", {
      state: "running",
      sessions: [session("s-user", { owner: "user" }), session("s-old", { task_state: "done" }), live],
    });
    expect(liveSession(subject)).toBe(live);
    expect(liveSession(workflow("w2", { sessions: [session("s-ended", { task_state: "terminated" })] }))).toBeNull();
  });

  it("f_9_takeover_is_a_live_session_the_engine_cannot_schedule", () => {
    const held = session("s1", { schedulable: false });
    expect(takenOver(workflow("w1", { state: "running", sessions: [session("s1")] }))).toBe(false);
    expect(takenOver(workflow("w1", { state: "running", sessions: [held] }))).toBe(true);
    expect(takenOver(workflow("w1", { state: "done", sessions: [held] }))).toBe(false);
    expect(takenOver(workflow("w1", { state: "running" }))).toBe(false);
  });
});

describe("f_9_workflow_card_buttons", () => {
  it("f_9_card_verify_terminate_and_fault_buttons_follow_the_workflow", () => {
    const story = goal();
    expect(workflowControls(story, workflow("w1", { state: "pending" }))).toMatchObject({
      verify: true,
      terminate: true,
      retryClosing: false,
      retryHandoff: false,
      clearFault: false,
    });
    expect(workflowControls(story, workflow("w1", { verified: true })).verify).toBe(false);
    expect(workflowControls(story, workflow("w1", { state: "terminated" }))).toMatchObject({ verify: false, terminate: false });
    expect(workflowControls(story, workflow("w1", { state: "done", closing_state: "done" })).terminate).toBe(false);
    const closing = workflow("w1", { state: "done", fault: { kind: "closing_failed", reason: null, at: null } });
    expect(workflowControls(story, closing)).toMatchObject({ retryClosing: true, clearFault: false });
    const handoff = workflow("w1", { state: "running", fault: { kind: "handoff_failed", reason: null, at: null } });
    expect(workflowControls(story, handoff)).toMatchObject({ retryHandoff: true, clearFault: true });
    expect(workflowControls(goal({ explicitly_terminated: true }), handoff).retryHandoff).toBe(false);
    const crashed = workflow("w1", { state: "running", sessions: [session("s1", { status: "failed" })] });
    expect(workflowControls(story, crashed).clearFault).toBe(true);
    expect(workflowControls(story, { ...crashed, state: "done" }).clearFault).toBe(false);
  });

  it("f_9_card_reply_needs_one_live_session_or_a_finished_workflow_with_sessions", () => {
    const story = goal();
    expect(workflowControls(story, workflow("w1", { state: "running" })).send).toBe(false);
    expect(workflowControls(story, workflow("w1", { state: "running", sessions: [session("s1")] })).send).toBe(true);
    expect(workflowControls(story, workflow("w1", { state: "done", sessions: [session("s1", { task_state: "done" })] })).send).toBe(true);
    expect(workflowControls(story, workflow("w1", { state: "pending", sessions: [session("s1", { task_state: "done" })] })).send).toBe(false);
    expect(workflowControls(story, workflow("w1", { state: "running", sessions: [session("s1"), session("s2")] })).send).toBe(false);
    expect(workflowControls(story, workflow("w1", { state: "terminated", sessions: [session("s1")] })).send).toBe(false);
  });

  it("f_9_card_replace_follows_the_goal_kind_and_the_parent", () => {
    const top = workflow("w1", { state: "running" });
    expect(workflowControls(goal({ workflows: [top] }), top).replace).toBe(true);
    expect(workflowControls(goal({ kind: "Playbook", workflows: [top] }), top).replace).toBe(false);
    expect(workflowControls(goal({ workflows: [{ ...top, replaced: true }] }), { ...top, replaced: true }).replace).toBe(false);
    const architect = workflow("arch", { role_class: "architect", state: "running", created_at: 1 });
    const child = workflow("c1", { parent_workflow_id: "arch", state: "running", created_at: 2 });
    const epic = goal({ kind: "Epic", workflows: [architect, child] });
    expect(workflowControls(epic, architect).replace).toBe(true);
    expect(workflowControls(epic, child).replace).toBe(true);
    const finishedParent = { ...architect, state: "done" as const };
    expect(workflowControls(goal({ kind: "Epic", workflows: [finishedParent, child] }), child).replace).toBe(false);
    const older = workflow("arch-0", { role_class: "architect", state: "terminated", replaced: true, created_at: 0 });
    expect(workflowControls(goal({ kind: "Epic", workflows: [older, architect] }), older).replace).toBe(false);
  });

  it("f_9_card_reply_body_needs_a_message", () => {
    expect(sendBody("  ")).toEqual({ ok: false, error: "message" });
    expect(sendBody(" hi ")).toEqual({ ok: true, body: { message: "hi" } });
  });
});

describe("f_9_workflow_card_lines", () => {
  it("f_9_card_status_line_puts_talk_and_faults_before_the_state", () => {
    const talk = workflow("w", { state: "failed", sessions: [session("s", { schedulable: false, role: "tools/coder" })] });
    expect(statusLine(talk, noSessions(), none())?.head).toEqual({ kind: "talking", role: "tools/coder" });
    const fault = workflow("w", { state: "running", fault: { kind: "driver_lost", reason: "gone", at: null } });
    expect(statusLine(fault, noSessions(), none())).toEqual({ head: { kind: "fault", fault: "driver_lost" }, mark: null, rest: "gone" });
    expect(statusLine(workflow("w", { state: "blocked", sessions: [session("s", { error: "stuck" })] }), noSessions(), none())).toEqual({
      head: { kind: "blocked" },
      mark: null,
      rest: "stuck",
    });
    expect(statusLine(workflow("w", { state: "done" }), noSessions(), none())?.head.kind).toBe("done");
    expect(statusLine(workflow("w", { state: "terminated", replaced: true }), noSessions(), none())?.head.kind).toBe("corrected");
    expect(statusLine(workflow("w", { state: "running", closing_state: "running" }), noSessions(), none())?.mark).toBe("closing");
    const turning = workflow("w", { state: "running", sessions: [session("s", { open_turn: "t1", role: "tools/coder" })] });
    expect(statusLine(turning, noSessions(), none())?.head).toEqual({ kind: "running", roles: ["tools/coder"] });
    expect(statusLine(workflow("w", { state: "running", sessions: [session("s")] }), noSessions(), new Set(["s"]))?.mark).toBe("background");
    expect(statusLine(workflow("w", { state: "running", sessions: [session("s")] }), noSessions(), none())).toBeNull();
  });

  it("f_9_card_flow_marks_the_current_step_and_drops_the_rest_of_a_stopped_run", () => {
    const sessions = [
      session("s1", { task_state: "done", created_at: 1, role: "tools/coder" }),
      session("s2", { created_at: 2, open_turn: "t", role: "tools/reviewer" }),
    ];
    expect(flowSteps(workflow("w", { state: "running", sessions }), none()).map((step) => [step.session.id, step.state, step.current])).toEqual([
      ["s1", "done", false],
      ["s2", "running", true],
    ]);
    expect(flowSteps(workflow("w", { state: "terminated", sessions }), none()).map((step) => step.state)).toEqual(["done", "dropped"]);
    expect(flowSteps(workflow("w", { state: "waiting", sessions: [session("s3")] }), none()).map((step) => step.state)).toEqual(["warn"]);
  });

  it("f_9_card_trigger_names_the_corrected_run_before_the_map_parent", () => {
    const parent = workflow("p");
    const old = workflow("old");
    const subject = workflow("w", { parent_workflow_id: "p", replaces_workflow_id: "old" });
    expect(triggerOf(subject, [parent, old, subject])).toEqual({ kind: "corrects", from: old });
    expect(triggerOf({ ...subject, replaces_workflow_id: null }, [parent, subject])).toEqual({ kind: "map", from: parent });
    expect(triggerOf(workflow("root"), [parent])).toBeNull();
  });

  it("f_9_card_background_lists_jobs_of_the_session_with_their_tone", () => {
    const jobs = [
      jobOf("j1", { session_id: "s1" }),
      jobOf("j2", { session_id: "s1", state: "exited", exit_code: 2 }),
      jobOf("j3", { session_id: "s9" }),
    ];
    const items = backgroundOf("s1", jobs, []);
    expect(items.map((item) => (item.kind === "job" ? item.job.id : item.session.id))).toEqual(["j1", "j2"]);
    expect(items.map(backgroundTone)).toEqual(["running", "failed"]);
  });
});
