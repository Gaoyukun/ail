import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { Goal } from "../../../src/domain/model.ts";
import { TelemetryPanel } from "../../../src/views/telemetry/TelemetryPanel.tsx";
import { mountView } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";
import { sessionOf } from "../fixtures.ts";

const NOW = 1_000_000;
const HOUR = 3_600_000;

const effort = Object.freeze({
  leaves: { active_compute_ms: 300, async_background_ms: 100, system_queue_wait_ms: 0, human_wait_ms: 100 },
  delegated: { sub_session_wait_ms: 0, child_workflow_wait_ms: 0 },
  kinds: { llm_call: 300 },
});

const goal: Goal = Object.freeze({
  seq: 1,
  id: "g_1-1",
  kind: "Playbook",
  title: "walk goal",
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

const callOf = (seq: number) => ({
  seq,
  turn_id: null,
  turn_seq: null,
  batch_id: null,
  call_id: null,
  kind: "tool_call",
  name: "view",
  precision: "exact",
  outcome: "ok",
  started_at_ms: 1_000 * seq,
  duration_ms: 100 * seq,
  ended_at_ms: 1_000 * seq + 100 * seq,
  is_postmortem: false,
  input_tokens: null,
  cache_read_tokens: null,
  cache_write_tokens: null,
  output_tokens: null,
  reasoning_tokens: null,
  ttft_ms: null,
  cost_microusd: null,
});

const windowOf = (url: URL) => ({ from_ms: Number(url.searchParams.get("from")), to_ms: Number(url.searchParams.get("to")) });

const routes = () => ({
  "GET /api/goals": { items: [goal], has_more: false },
  "GET /api/sessions": { items: [sessionOf({ id: "s_1-1", goal_id: "g_1-1" })], has_more: false },
  "GET /api/telemetry/panel": (url: URL) => ({
    window: windowOf(url),
    bucket_ms: Number(url.searchParams.get("bucket_ms")),
    goal_id: url.searchParams.get("goal_id"),
    include_postmortem: false,
    as_of_ms: NOW,
    buckets: [
      {
        from_ms: NOW - HOUR,
        to_ms: NOW - HOUR + 300_000,
        effort,
        inflight: effort,
        wall_ms: 500,
        tokens: { input: 10, cache_read: 0, cache_write: 0, output: 5, reasoning: null, cost_microusd: null },
        tpm: { total: 3, uncached: 2, output: 1 },
      },
    ],
    points: [{ at_ms: NOW - 10, kind: "revise", goal_id: "g_1-1", workflow_id: null, session_id: null, detail: null }],
    points_truncated: true,
  }),
  "GET /api/telemetry/goals/g_1-1/waterfall": {
    goal_id: "g_1-1",
    as_of_ms: NOW,
    sessions: [
      {
        session_id: "s_1-1",
        workflow_id: "w_1-1",
        effort,
        bars: [
          { kind: "llm_call", started_at_ms: 1_000, ended_at_ms: 1_500, inflight: false },
          { kind: "tool_call", started_at_ms: 1_250, ended_at_ms: 2_000, inflight: true },
        ],
      },
    ],
    truncated: false,
  },
  "GET /api/telemetry/sessions/s_1-1/calls": (url: URL) =>
    url.searchParams.has("after_seq")
      ? { session_id: "s_1-1", items: [callOf(3)], next_cursor: null }
      : { session_id: "s_1-1", items: [callOf(1), callOf(2)], next_cursor: 2 },
  "GET /api/telemetry/top-slow": (url: URL) => ({ window: windowOf(url), limit: 10, tools: [], scripts: [], jobs: [], queues: [], tallies: {} }),
  "GET /api/telemetry/anomalies": (url: URL) => ({
    window: windowOf(url),
    bucket_ms: 60_000,
    points: [],
    points_truncated: false,
    spikes: [],
    outcomes: {},
  }),
  "GET /api/telemetry/diagnose/g_1-1": {
    target: { kind: "goal", id: "g_1-1" },
    as_of_ms: NOW,
    effort,
    leaf_share: { active_compute: 0.6, async_background: 0.2, system_queue_wait: 0, human_wait: 0.2 },
    bottlenecks: [{ kind: "llm_call", name: null, count: 2, total_ms: 300, max_ms: 200 }],
    spikes: [],
    events: { revise: 1 },
  },
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const sent = (bench: ViewBench): URL[] => {
  const aborted = [...bench.fake.http.aborted()];
  return bench.fake.http.requests().flatMap((request) => {
    const at = aborted.indexOf(request.path);
    if (at >= 0) {
      aborted.splice(at, 1);
      return [];
    }
    return [new URL(request.path, "http://desk.test")];
  });
};

const telemetry = (bench: ViewBench, path: string): URLSearchParams[] =>
  sent(bench)
    .filter((url) => url.pathname === path)
    .map((url) => url.searchParams);

const telemetryPaths = (bench: ViewBench): string[] =>
  bench.fake.http.paths().filter((path) => path.startsWith("/api/telemetry"));

const click = (bench: ViewBench, selector: string): void => {
  act(() => {
    fireEvent.click(need(bench.container, selector));
  });
};

const change = (bench: ViewBench, selector: string, value: string): void => {
  act(() => {
    fireEvent.change(need(bench.container, selector), { target: { value } });
  });
};

describe("f_9_telemetry_panel", () => {
  it("f_9_telemetry_panel_queries_only_when_opened_and_refresh_queries_again", async () => {
    const bench = await mountView(<TelemetryPanel />, routes());
    await bench.find("[data-toggle='diagnose']");
    expect(telemetryPaths(bench)).toEqual([]);
    click(bench, "[data-toggle='panel']");
    await bench.find("[data-telemetry-result='panel']");
    expect(telemetry(bench, "/api/telemetry/panel").map((query) => Object.fromEntries(query))).toEqual([
      { from: String(NOW - HOUR), to: String(NOW), bucket_ms: "300000" },
    ]);
    expect(need(bench.container, "[data-telemetry-result='panel'] [data-points]").textContent).toContain("1");
    expect(bench.container.querySelector("[data-telemetry-result='panel'] [data-leaf='active_compute_ms'][data-width='60.0']")).not.toBeNull();
    click(bench, "[data-refresh='panel']");
    await bench.settle();
    expect(telemetry(bench, "/api/telemetry/panel")).toHaveLength(2);
    act(() => {
      bench.fake.clock.advance(5_000);
    });
    click(bench, "[data-refresh='panel']");
    await bench.settle();
    expect(telemetry(bench, "/api/telemetry/panel").map((query) => query.get("to"))).toEqual([String(NOW), String(NOW), String(NOW + 5_000)]);
    change(bench, "select[data-field='panel.goal_id']", "g_1-1");
    change(bench, "select[data-field='panel.span']", String(6 * HOUR));
    await bench.settle();
    expect(Object.fromEntries(telemetry(bench, "/api/telemetry/panel").at(-1) ?? [])).toEqual({
      from: String(NOW + 5_000 - 6 * HOUR),
      to: String(NOW + 5_000),
      bucket_ms: "300000",
      goal_id: "g_1-1",
    });
    click(bench, "[data-toggle='panel']");
    expect(bench.container.querySelector("[data-telemetry-result='panel']")).toBeNull();
    expect(telemetryPaths(bench).every((path) => path.startsWith("/api/telemetry/panel"))).toBe(true);
  });

  it("f_9_telemetry_waterfall_and_diagnose_wait_for_their_target", async () => {
    const bench = await mountView(<TelemetryPanel />, routes());
    await bench.find("[data-toggle='waterfall']");
    click(bench, "[data-toggle='waterfall']");
    click(bench, "[data-toggle='diagnose']");
    await bench.find("select[data-field='waterfall.goal_id'] option[value='g_1-1']");
    expect(telemetryPaths(bench)).toEqual([]);
    change(bench, "select[data-field='waterfall.goal_id']", "g_1-1");
    await bench.find("[data-lane='s_1-1']");
    const bars = [...bench.container.querySelectorAll<HTMLElement>("[data-lane='s_1-1'] [data-kind]")];
    expect(bars.map((bar) => [bar.style.getPropertyValue("--bar-left"), bar.style.getPropertyValue("--bar-width")])).toEqual([
      ["0%", "50%"],
      ["25%", "75%"],
    ]);
    click(bench, "[data-refresh='waterfall']");
    await bench.settle();
    expect(telemetry(bench, "/api/telemetry/goals/g_1-1/waterfall")).toHaveLength(2);
    change(bench, "input[data-field='diagnose.target']", " g_1-1 ");
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-diagnose-form]"));
    });
    await bench.find("[data-telemetry-result='diagnose'][data-target='g_1-1']");
    expect(need(bench.container, "[data-counts='events']").textContent).toContain("revise");
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-diagnose-form]"));
    });
    await bench.settle();
    expect(telemetry(bench, "/api/telemetry/diagnose/g_1-1")).toHaveLength(2);
  });

  it("f_9_telemetry_session_calls_page_forward_until_the_cursor_ends", async () => {
    const bench = await mountView(<TelemetryPanel />, routes());
    await bench.find("[data-toggle='calls']");
    click(bench, "[data-toggle='calls']");
    await bench.find("select[data-field='calls.session_id'] option[value='s_1-1']");
    change(bench, "select[data-field='calls.session_id']", "s_1-1");
    await bench.find("[data-call='2']");
    click(bench, "button[data-page='more-calls']");
    await bench.find("[data-calls-end]");
    expect([...bench.container.querySelectorAll("[data-call]")].map((row) => row.getAttribute("data-call"))).toEqual(["1", "2", "3"]);
    expect(telemetry(bench, "/api/telemetry/sessions/s_1-1/calls").map((query) => Object.fromEntries(query))).toEqual([
      { limit: "50" },
      { after_seq: "2", limit: "50" },
    ]);
    click(bench, "[data-refresh='calls']");
    await bench.settle();
    expect([...bench.container.querySelectorAll("[data-call]")].map((row) => row.getAttribute("data-call"))).toEqual(["1", "2"]);
    expect(telemetry(bench, "/api/telemetry/sessions/s_1-1/calls")).toHaveLength(3);
  });

  it("f_9_telemetry_slow_calls_and_anomalies_query_the_window_on_the_readonly_plane", async () => {
    const bench = await mountView(<TelemetryPanel />, routes(), "readonly");
    await bench.find("[data-toggle='slow']");
    click(bench, "[data-toggle='slow']");
    click(bench, "[data-toggle='anomalies']");
    await bench.find("[data-telemetry-result='slow']");
    await bench.find("[data-telemetry-result='anomalies']");
    expect(Object.fromEntries(telemetry(bench, "/api/telemetry/top-slow")[0] ?? [])).toEqual({ from: String(NOW - HOUR), to: String(NOW), limit: "10" });
    expect(Object.fromEntries(telemetry(bench, "/api/telemetry/anomalies")[0] ?? [])).toEqual({ from: String(NOW - HOUR), to: String(NOW) });
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });
});
