import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ReportsPanel } from "../../../src/views/reports/ReportsPanel.tsx";
import { mountView } from "../desk.tsx";
import { reportOf } from "../fixtures.ts";

const items = () => [
  reportOf("r_1", {
    seq: 3,
    kind: "review",
    workflow_id: "w_1-1",
    session_id: null,
    goal_id: "g_1-1",
    name: "Right panel data",
    waiting: true,
    version_count: 2,
    latest: { version: 2, title: "Plan v2", session: "s_9-1", role: "tools/coder", state: "waiting", at: 3_000 },
  }),
  reportOf("r_2", {
    seq: 2,
    kind: "presentation",
    name: "Baseline survey",
    latest: { version: 1, title: "Deck", session: "s_1-1", role: "user", state: null, at: 2_000 },
  }),
  reportOf("r_3", {
    seq: 1,
    name: "Fonts",
    latest: { version: 1, title: "Token reuse", session: "s_1-1", role: null, state: "withdrawn", at: 1_000 },
  }),
];

const routes = () => ({
  "GET /api/reports": (url: URL) =>
    url.searchParams.has("before_seq")
      ? { items: [reportOf("r_0", { seq: 0, name: "Oldest", latest: { version: 1, title: "Old", session: null, role: null, state: "answered", at: 500 } })], has_more: false }
      : { items: items(), has_more: url.searchParams.get("limit") === "50" },
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const press = (element: Element): void => {
  act(() => {
    fireEvent.click(element);
  });
};

describe("f_9_recall", () => {
  it("f_9_recall_groups_waiting_and_the_archive_marks_what_is_showing_and_jumps_to_the_session", async () => {
    const bench = await mountView(<ReportsPanel />, routes());
    await bench.find("[data-report-item='r_1']");
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    await bench.find("[data-report-item='r_1'] [data-mark='shown']");
    expect(need(bench.container, "[data-reports-panel]").textContent).toContain("3 个入口 · 1 个显示中");
    const section = (name: string) => [...bench.container.querySelectorAll(`[data-recall-section='${name}'] [data-report-item]`)].map((row) => row.getAttribute("data-report-item"));
    expect(section("waiting")).toEqual(["r_1"]);
    expect(section("presentations")).toEqual(["r_2"]);
    expect(section("reviews")).toEqual(["r_3"]);
    expect(need<HTMLDetailsElement>(bench.container, "details[data-recall-section='reviews']").open).toBe(false);
    expect([...bench.container.querySelectorAll("h3, h4, summary")].map((title) => title.textContent)).toEqual([
      "等回答（1）",
      "存档（2）",
      "展示报告（1）",
      "评审报告（1）",
    ]);
    const waiting = need(bench.container, "[data-report-item='r_1']");
    expect(waiting.textContent).toContain("评审Right panel data-R");
    expect(waiting.textContent).toContain("Plan v2");
    expect(waiting.textContent).toContain("第 2 版");
    expect(need(bench.container, "[data-report-item='r_3'] [data-mark='withdrawn']").textContent).toBe("已撤回");
    expect(need(bench.container, "[data-report-item='r_2']").textContent).toContain("展示Baseline survey-P");

    press(need(bench.container, "[data-report-item='r_3']"));
    expect(bench.fake.hash.writes().at(-1)).toContain("report_id=r_3");
    press(need(bench.container, "[data-recall-session='s_9-1']"));
    expect(bench.fake.hash.writes().at(-1)).toContain("session_id=s_9-1");
  });

  it("f_9_recall_filters_in_one_row_and_pages_back", async () => {
    const bench = await mountView(<ReportsPanel />, routes());
    await bench.find("[data-report-item='r_1']");
    act(() => {
      fireEvent.change(need(bench.container, "select[data-filter='kind']"), { target: { value: "presentation" } });
    });
    act(() => {
      fireEvent.click(need(bench.container, "input[data-filter='waiting']"));
    });
    act(() => {
      fireEvent.change(need(bench.container, "input[data-filter='workflow_id']"), { target: { value: "w_1-1" } });
    });
    await bench.settle();
    const asked = bench.fake.http.requests().map((request) => Object.fromEntries(new URL(request.path, "http://desk.test").searchParams));
    expect(asked).toContainEqual({ limit: "50", workflow_id: "w_1-1", kind: "presentation", waiting: "true", tail: "true" });
    act(() => {
      fireEvent.change(need(bench.container, "select[data-filter='kind']"), { target: { value: "" } });
    });
    act(() => {
      fireEvent.click(need(bench.container, "input[data-filter='waiting']"));
    });
    act(() => {
      fireEvent.change(need(bench.container, "input[data-filter='workflow_id']"), { target: { value: "" } });
    });
    press(await bench.find("button[data-page='older']"));
    await bench.find("[data-report-item='r_0']");
    expect(bench.fake.http.requests().some((request) => request.path.includes("before_seq="))).toBe(true);
  });
});
