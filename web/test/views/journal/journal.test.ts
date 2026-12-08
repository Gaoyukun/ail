import { describe, expect, it } from "vitest";
import type { Goal } from "../../../src/domain/model.ts";
import {
  EMPTY_APPEND,
  NO_JOURNAL_FILTER,
  appendBody,
  canAppend,
  goalOptions,
  journalQuery,
  localInput,
  spanFilter,
  zonedMillis,
} from "../../../src/views/journal/derive.ts";

const goalOf = (id: string, title: string): Goal => ({
  seq: 1,
  id,
  kind: "Playbook",
  title,
  state: "completed",
  project: "main",
  template: "tools/two-step",
  explicitly_terminated: false,
  pending_handoffs: 0,
  archived: false,
  created_at: 1,
  finished_at: 2,
  nodes: { total: 2, by_state: { done: 2 } },
});

describe("f_9_journal_filters", () => {
  it("f_9_journal_time_window_inputs_read_in_the_preferred_zone_become_utc_millis", () => {
    expect(zonedMillis("2026-12-06T10:30", "UTC")).toBe(Date.UTC(2026, 11, 6, 10, 30));
    expect(zonedMillis("2026-12-06T10:30:15", "UTC")).toBe(Date.UTC(2026, 11, 6, 10, 30, 15));
    const local = zonedMillis("2026-12-06T10:30", null);
    expect(local - zonedMillis("2026-12-06T10:30", "UTC")).toBe(new Date(local).getTimezoneOffset() * 60_000);
    expect(() => zonedMillis("06/12/2026 10:30", "UTC")).toThrow(RangeError);
  });

  it("f_9_journal_query_sends_only_the_filters_that_are_set", () => {
    expect(journalQuery(NO_JOURNAL_FILTER, "UTC")).toEqual({ limit: 50 });
    expect(
      journalQuery({ goal_id: "g_1-1", project: "main", since: "2026-12-06T10:00", until: "2026-12-06T11:00" }, "UTC"),
    ).toEqual({
      limit: 50,
      goal_id: "g_1-1",
      project: "main",
      since: Date.UTC(2026, 11, 6, 10, 0),
      until: Date.UTC(2026, 11, 6, 11, 0),
    });
    expect(journalQuery({ ...NO_JOURNAL_FILTER, until: "2026-12-06T11:00" }, "UTC")).toEqual({
      limit: 50,
      until: Date.UTC(2026, 11, 6, 11, 0),
    });
  });

  it("f_9_journal_span_sets_the_start_from_now_in_the_zone_and_custom_keeps_the_inputs", () => {
    const now = Date.UTC(2026, 11, 7, 15, 30);
    const filter = { ...NO_JOURNAL_FILTER, goal_id: "g_1-1", until: "2026-12-07T10:00" };
    expect(localInput(now, "UTC")).toBe("2026-12-07T15:30");
    expect(spanFilter(filter, "7", now, "UTC")).toEqual({ ...filter, since: "2026-11-30T15:30", until: "" });
    expect(spanFilter(filter, "all", now, "UTC")).toEqual({ ...filter, since: "", until: "" });
    expect(spanFilter(filter, "custom", now, "UTC")).toBe(filter);
    expect(journalQuery(spanFilter(filter, "30", now, "UTC"), "UTC").since).toBe(now - 30 * 86_400_000);
  });

  it("f_9_journal_goal_choices_come_from_known_goals_and_keep_the_selected_one", () => {
    const goals = [goalOf("g_1-1", "first"), goalOf("g_2-1", "second")];
    expect(goalOptions(goals, "")).toEqual([
      { id: "g_1-1", title: "first" },
      { id: "g_2-1", title: "second" },
    ]);
    expect(goalOptions(goals, "g_2-1")).toHaveLength(2);
    expect(goalOptions(goals, "g_9-1").at(-1)).toEqual({ id: "g_9-1", title: "g_9-1" });
  });
});

describe("f_9_journal_append", () => {
  it("f_9_journal_append_body_carries_parsed_detail_and_optional_refs", () => {
    expect(canAppend(EMPTY_APPEND)).toBe(false);
    expect(canAppend({ ...EMPTY_APPEND, summary: "  " })).toBe(false);
    expect(appendBody({ ...EMPTY_APPEND, summary: " note " })).toEqual({ ok: true, body: { summary: "note" } });
    expect(appendBody({ summary: "note", detail: ' {"step": 1, "tags": ["a"]} ', goal_id: "g_1-1", project: "main" })).toEqual({
      ok: true,
      body: { summary: "note", detail: { step: 1, tags: ["a"] }, goal_id: "g_1-1", project: "main" },
    });
    expect(appendBody({ ...EMPTY_APPEND, summary: "note", detail: "null" })).toEqual({ ok: true, body: { summary: "note", detail: null } });
  });

  it("f_9_journal_append_refuses_detail_that_is_not_json", () => {
    const checked = appendBody({ ...EMPTY_APPEND, summary: "note", detail: "{step: 1}" });
    expect(checked.ok).toBe(false);
    expect(checked.ok ? "" : checked.error).not.toBe("");
  });
});
