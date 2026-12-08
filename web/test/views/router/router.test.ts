import { describe, expect, it } from "vitest";
import type { Turn } from "../../../src/domain/model.ts";
import {
  canSend,
  canTake,
  dropBody,
  lastTurnFailed,
  noticeAbout,
  queueGroups,
  routerMessageBody,
  takeable,
  takenDraft,
} from "../../../src/views/router/derive.ts";
import { eventOf } from "../fixtures.ts";

const turnOf = (seq: number, outcome: Turn["outcome"]): Turn => ({
  id: `t_${seq}`,
  seq,
  trigger: "user_message",
  started_at: 1_000 + seq,
  ended_at: outcome === null ? null : 2_000 + seq,
  outcome,
  report: null,
  input_blocks: [],
});

describe("f_9_router_queue", () => {
  it("f_9_router_queue_groups_by_state_in_window_order", () => {
    const events = [
      eventOf(9, "pending"),
      eventOf(8, "delivered", { consumed_session_id: "s_9-1", consumed_turn_id: "t_3" }),
      eventOf(7, "dropped", { drop_reason: "duplicate" }),
      eventOf(6, "pending"),
    ];
    const groups = queueGroups(events);
    expect(groups.pending.map((event) => event.id)).toEqual([9, 6]);
    expect(groups.delivered.map((event) => [event.id, event.consumed_turn_id])).toEqual([[8, "t_3"]]);
    expect(groups.dropped.map((event) => [event.id, event.drop_reason])).toEqual([[7, "duplicate"]]);
    expect(queueGroups([])).toEqual({ pending: [], delivered: [], dropped: [] });
  });

  it("f_9_router_bodies", () => {
    expect(routerMessageBody("route this")).toEqual({ text: "route this" });
    expect(dropBody("  stale  ")).toEqual({ reason: "stale" });
    expect(() => dropBody("   ")).toThrow(/reason/);
  });

  it("f_9_router_take_back_and_send_exclude_each_other", () => {
    const mine = eventOf(7, "pending");
    const notice = eventOf(6, "pending", { source: "engine", kind: "workflow.done" });
    expect(takeable(mine)).toBe(true);
    expect(takeable(notice)).toBe(false);
    expect(takeable(eventOf(5, "delivered"))).toBe(false);
    expect([canTake(null, mine), canSend(null)]).toEqual([true, true]);
    expect([canTake({ kind: "send" }, mine), canSend({ kind: "send" })]).toEqual([false, false]);
    expect([canTake({ kind: "take", event: 7 }, eventOf(8, "pending")), canSend({ kind: "take", event: 7 })]).toEqual([false, false]);
  });

  it("f_9_router_take_back_puts_the_text_before_the_draft", () => {
    expect(takenDraft("route this", "  ")).toBe("route this");
    expect(takenDraft("route this", "and that")).toBe("route this\n\nand that");
  });

  it("f_9_router_notice_names_the_run_and_its_source_as_v0_1_1_rc", () => {
    expect(noticeAbout(eventOf(9, "pending", { source: "engine", workflow_id: "w_1", source_ref: "w_1" }))).toBe("w_1 · w_1");
    expect(noticeAbout(eventOf(9, "pending", { source: "engine", workflow_id: "w_1", source_ref: "" }))).toBe("w_1");
    expect(noticeAbout(eventOf(9, "pending", { source: "engine", workflow_id: null, source_ref: "w_1" }))).toBeNull();
  });

  it("f_9_router_banner_follows_the_latest_turn_or_a_failed_session", () => {
    expect(lastTurnFailed({ status: "ready", turns: [] })).toBe(false);
    expect(lastTurnFailed({ status: "ready", turns: [turnOf(2, "completed"), turnOf(1, "failed")] })).toBe(false);
    expect(lastTurnFailed({ status: "ready", turns: [turnOf(1, "completed"), turnOf(2, "failed")] })).toBe(true);
    expect(lastTurnFailed({ status: "failed", turns: [turnOf(1, "completed")] })).toBe(true);
  });
});
