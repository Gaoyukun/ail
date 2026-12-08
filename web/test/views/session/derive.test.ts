import { describe, expect, it } from "vitest";
import type { Session, SubCall } from "../../../src/domain/model.ts";
import {
  NO_FILTER,
  isLive,
  isTakenOver,
  sessionEnablement,
  sessionListQuery,
  wakeCountdown,
} from "../../../src/views/session/derive.ts";
import type { SessionCommand } from "../../../src/views/session/derive.ts";
import { sessionOf } from "../fixtures.ts";

const enabled = (session: Session): SessionCommand[] =>
  Object.entries(sessionEnablement(session, null))
    .filter(([, on]) => on)
    .map(([command]) => command as SessionCommand)
    .sort();

const CONFIG = { id: "mode", name: "Mode", category: "mode", current: "plan", options: [{ id: "plan", name: "Plan" }] } as const;

const workflowSession = (overrides: Partial<Session> = {}): Session =>
  sessionOf({ owner: "workflow", workflow_id: "w_1-1", role: "official/implement", task_state: "active", ...overrides });

const call = (state: SubCall["state"]): SubCall["state"] => state;

describe("f_9_session_enablement", () => {
  it("f_9_free_session_commands_follow_status_and_process", () => {
    expect(enabled(sessionOf({ status: "running", open_turn: "t_1" }))).toEqual(["cancel", "close", "messages"]);
    expect(enabled(sessionOf({ status: "ready", configs: [CONFIG] }))).toEqual(["close", "config", "messages"]);
    expect(enabled(sessionOf({ status: "ready", process_alive: false }))).toEqual(["messages"]);
    expect(enabled(sessionOf({ status: "failed", process_alive: false }))).toEqual(["messages", "retry"]);
    expect(enabled(sessionOf({ status: "queued", process_alive: false }))).toEqual(["cancel", "close", "messages"]);
    expect(enabled(sessionOf({ status: "running", open_turn: null }))).toEqual(["messages"]);
  });

  it("f_9_close_failed_leaves_only_the_confirmation", () => {
    const failed = sessionOf({ status: "failed", close_failed: true, process_alive: true, configs: [CONFIG] });
    expect(enabled(failed)).toEqual(["confirm-close-failed"]);
    expect(enabled({ ...failed, close_sent_at: 2_000 })).toEqual([]);
    expect(enabled(sessionOf({ close_sent_at: 2_000 }))).toEqual(["messages"]);
  });

  it("f_9_config_waits_for_a_change_in_flight_and_skips_workflow_sessions", () => {
    const change = (status: "queued" | "applying" | "applied" | "failed") =>
      sessionOf({ configs: [CONFIG], config_change: { id: "c1", config_id: "mode", value: "plan", status, error: null } });
    expect(sessionEnablement(change("queued"), null).config).toBe(false);
    expect(sessionEnablement(change("applying"), null).config).toBe(false);
    expect(sessionEnablement(change("applied"), null).config).toBe(true);
    expect(sessionEnablement(workflowSession({ configs: [CONFIG] }), null).config).toBe(false);
    expect(sessionEnablement(sessionOf({ configs: [CONFIG], interactive: false }), null).config).toBe(false);
  });

  it("f_9_router_session_takes_messages_through_the_router_route_only", () => {
    const router = sessionOf({ owner: "server", role: "official/router", configs: [CONFIG] });
    const result = sessionEnablement(router, null);
    expect(result.messages).toBe(false);
    expect(result.config).toBe(true);
    expect(result.takeover).toBe(true);
    expect(sessionEnablement({ ...router, schedulable: false }, null).handback).toBe(true);
  });

  it("f_9_takeover_needs_a_scheduled_schedulable_session", () => {
    expect(sessionEnablement(workflowSession(), null).takeover).toBe(true);
    expect(sessionEnablement(workflowSession({ task_state: "done" }), null).takeover).toBe(false);
    expect(sessionEnablement(workflowSession({ schedulable: false }), null).takeover).toBe(false);
    expect(sessionEnablement(sessionOf(), null).takeover).toBe(false);
    const child = sessionOf({ owner: "session", parent_session_id: "s_1-0" });
    expect(sessionEnablement(child, call("pending")).takeover).toBe(true);
    expect(sessionEnablement(child, call("returned")).takeover).toBe(false);
    expect(sessionEnablement(child, null).takeover).toBe(true);
  });

  it("f_9_handback_mirrors_only_owner_and_schedulable", () => {
    expect(sessionEnablement(sessionOf({ schedulable: false }), null).handback).toBe(false);
    expect(sessionEnablement(workflowSession({ schedulable: false }), null).handback).toBe(true);
    expect(sessionEnablement(workflowSession({ schedulable: false, task_state: "done" }), null).handback).toBe(true);
    expect(sessionEnablement(workflowSession(), null).handback).toBe(false);
  });
});

describe("f_9_session_live", () => {
  it("f_9_live_and_taken_over_follow_task_state_and_schedulable", () => {
    expect(isLive(workflowSession())).toBe(true);
    expect(isLive(workflowSession({ task_state: "blocked" }))).toBe(true);
    expect(isLive(workflowSession({ task_state: "done" }))).toBe(false);
    expect(isLive(sessionOf())).toBe(false);
    expect(isTakenOver(workflowSession({ schedulable: false }), null)).toBe(true);
    expect(isTakenOver(workflowSession(), null)).toBe(false);
    expect(isTakenOver(workflowSession({ schedulable: false, task_state: "done" }), null)).toBe(false);
    expect(isTakenOver(sessionOf({ schedulable: false }), null)).toBe(false);
    expect(isTakenOver(sessionOf({ owner: "server", schedulable: false }), null)).toBe(true);
    expect(isTakenOver(sessionOf({ owner: "session", schedulable: false }), "returned")).toBe(false);
  });

  it("f_9_wake_countdown", () => {
    expect(wakeCountdown(null, 5_000)).toBeNull();
    expect(wakeCountdown(10_500, 5_000)).toBe(6);
    expect(wakeCountdown(1_000, 5_000)).toBe(0);
  });
});

describe("f_9_session_list_query", () => {
  it("f_9_session_list_query_drops_empty_filters_and_carries_the_cursor", () => {
    expect(sessionListQuery(NO_FILTER, null)).toEqual({ limit: 50 });
    const query = sessionListQuery({ status: "running", owner: "workflow", goal_id: " g_1-1 ", workflow_id: "" }, "s_9-9");
    expect(query).toEqual({ limit: 50, status: "running", owner: "workflow", goal_id: "g_1-1", before: "s_9-9" });
    expect(sessionListQuery({ ...NO_FILTER, status: "bogus", owner: "nobody" }, null)).toEqual({ limit: 50 });
  });
});
