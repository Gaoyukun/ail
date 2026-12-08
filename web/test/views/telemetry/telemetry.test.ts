import { describe, expect, it } from "vitest";
import {
  DEFAULT_PANEL,
  HOUR_MS,
  MINUTE_MS,
  callsQuery,
  countEntries,
  formatDuration,
  formatSpan,
  keyed,
  leafTotal,
  panelQuery,
  percent,
  place,
  rangeOf,
  slowQuery,
  stack,
  windowOf,
} from "../../../src/views/telemetry/derive.ts";
import type { Effort } from "../../../src/views/telemetry/derive.ts";

const effortOf = (active: number, background: number, queue: number, human: number): Effort => ({
  leaves: { active_compute_ms: active, async_background_ms: background, system_queue_wait_ms: queue, human_wait_ms: human },
  delegated: { sub_session_wait_ms: 0, child_workflow_wait_ms: 0 },
  kinds: {},
});

describe("f_9_telemetry_queries", () => {
  it("f_9_telemetry_windows_end_at_the_anchor_and_carry_each_section_parameters", () => {
    expect(windowOf(10_000_000, HOUR_MS)).toEqual({ from: 10_000_000 - HOUR_MS, to: 10_000_000 });
    expect(panelQuery(10_000_000, DEFAULT_PANEL)).toEqual({ from: 10_000_000 - HOUR_MS, to: 10_000_000, bucket_ms: 5 * MINUTE_MS });
    expect(panelQuery(10_000_000, { span: 15 * MINUTE_MS, bucket: MINUTE_MS, goal_id: "g_1-1" })).toEqual({
      from: 10_000_000 - 15 * MINUTE_MS,
      to: 10_000_000,
      bucket_ms: MINUTE_MS,
      goal_id: "g_1-1",
    });
    expect(slowQuery(10_000_000, HOUR_MS)).toEqual({ from: 10_000_000 - HOUR_MS, to: 10_000_000, limit: 10 });
    expect(callsQuery(null)).toEqual({ limit: 50 });
    expect(callsQuery(42)).toEqual({ after_seq: 42, limit: 50 });
  });
});

describe("f_9_telemetry_bars", () => {
  it("f_9_telemetry_bar_widths_are_shares_of_the_largest_value", () => {
    expect(percent(5, 20)).toBe(25);
    expect(percent(20, 20)).toBe(100);
    expect(percent(30, 20)).toBe(100);
    expect(percent(-1, 20)).toBe(0);
    expect(percent(5, 0)).toBe(0);
    const effort = effortOf(30, 10, 0, 10);
    expect(leafTotal(effort)).toBe(50);
    expect(stack(effort, 100)).toEqual([
      { leaf: "active_compute_ms", width: 30 },
      { leaf: "async_background_ms", width: 10 },
      { leaf: "system_queue_wait_ms", width: 0 },
      { leaf: "human_wait_ms", width: 10 },
    ]);
  });

  it("f_9_telemetry_waterfall_bars_sit_at_their_share_of_the_goal_range", () => {
    expect(rangeOf([])).toBeNull();
    const spans = [
      { started_at_ms: 1_000, ended_at_ms: 1_500 },
      { started_at_ms: 1_250, ended_at_ms: 2_000 },
    ];
    const range = rangeOf(spans);
    expect(range).toEqual({ start: 1_000, end: 2_000 });
    if (range === null) {
      throw new Error("a range of two spans is not null");
    }
    expect(place({ started_at_ms: 1_000, ended_at_ms: 1_500 }, range)).toEqual({ left: 0, width: 50 });
    expect(place({ started_at_ms: 1_250, ended_at_ms: 2_000 }, range)).toEqual({ left: 25, width: 75 });
    expect(place({ started_at_ms: 1_900, ended_at_ms: 2_400 }, range)).toEqual({ left: 90, width: 10 });
    expect(place({ started_at_ms: 1_000, ended_at_ms: 1_000 }, { start: 1_000, end: 1_000 })).toEqual({ left: 0, width: 100 });
  });

  it("f_9_telemetry_labels_and_keys", () => {
    expect(formatDuration(250)).toBe("250 ms");
    expect(formatDuration(12_340)).toBe("12.3 s");
    expect(formatDuration(90 * 1_000)).toBe("1.5 min");
    expect(formatDuration(3 * HOUR_MS)).toBe("3.0 h");
    expect(formatSpan(15 * MINUTE_MS)).toBe("15 min");
    expect(formatSpan(6 * HOUR_MS)).toBe("6 h");
    expect(formatSpan(7 * 24 * HOUR_MS)).toBe("7 d");
    expect(keyed(["a", "b", "a"], (item) => item).map((entry) => entry.key)).toEqual(["a", "b", "a#1"]);
    expect(countEntries({ revise: 2, blocked: 0, reopen: undefined })).toEqual([["revise", 2]]);
  });
});
