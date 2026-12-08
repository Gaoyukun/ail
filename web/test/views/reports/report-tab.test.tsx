import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { itemKeyOf } from "../../../src/domain/navigation.ts";
import { Framed } from "../../../src/shell/Center.tsx";
import { RegistryContext } from "../../../src/shell/registry.tsx";
import { createRegistry } from "../../../src/ui/contributions.ts";
import { area as reports } from "../../../src/views/reports/index.ts";
import { mountView } from "../desk.tsx";
import type { Routes } from "../desk.tsx";
import { reportOf, versionOf } from "../fixtures.ts";

const SHARE_URL = "http://192.0.2.10:8043/s/token-2";

const review = () => ({
  seq: 1,
  id: "r_1",
  kind: "review" as const,
  workflow_id: "w_1-1",
  session_id: null,
  goal_id: "g_1-1",
  name: "Right panel data",
  waiting: true,
  version_count: 2,
});

const reviewDetail = (shared: boolean) => ({
  ...review(),
  versions: [
    versionOf(1, { state: "withdrawn", withdrawn_reason: "superseded", role: "tools/coder" }),
    versionOf(2, { role: "tools/coder", session: "s_9-1", share: shared ? { shared: true, url: SHARE_URL } : { shared: false, url: null } }),
  ],
  has_more: false,
});

const presentation = () => ({
  seq: 2,
  id: "r_2",
  kind: "presentation" as const,
  workflow_id: null,
  session_id: "s_1-1",
  goal_id: null,
  name: "s_1-1",
  waiting: false,
  version_count: 1,
});

const presentationDetail = () => ({
  ...presentation(),
  versions: [
    versionOf(1, {
      state: null,
      page: "/api/reports/r_2/versions/1/files/index.html",
      feedback: [{ text: "tighten slide 2", at: 8_000 }],
    }),
  ],
  has_more: false,
});

const world = () => ({
  items: [
    reportOf("r_1", { ...review(), latest: { version: 2, title: "Plan v2", session: "s_9-1", role: "tools/coder", state: "waiting", at: 2_000 } }),
    reportOf("r_3", { goal_id: "g_1-1", name: "Answered plan", latest: { version: 1, title: "Fonts", session: "s_1-1", role: null, state: "answered", at: 1_500 } }),
    reportOf("r_2", { ...presentation(), latest: { version: 1, title: "Deck", session: "s_1-1", role: "user", state: null, at: 1_000 } }),
  ],
  has_more: false,
});

const workflow = () => ({
  id: "w_1-1",
  goal_id: "g_1-1",
  project: "main",
  parent_workflow_id: null,
  replaces_workflow_id: null,
  replaced: false,
  role_class: "worker",
  module_name: null,
  graph: "execute",
  intent: "implement",
  template: "tools/exec-chain",
  closing_mode: "none",
  closing_state: "none",
  budget_exempt: false,
  task_id: null,
  title: "Right panel data",
  request: "aggregate the board data",
  state: "running",
  fault: null,
  verified_commit: null,
  created_at: 1_000,
  finished_at: null,
  verified: false,
  sessions: [],
  edges: [],
});

const routes = (extra: Routes = {}): Routes => ({
  "GET /api/reports": world(),
  "GET /api/workflows/w_1-1": workflow(),
  "GET /api/reports/r_1": reviewDetail(false),
  "GET /api/reports/r_2": presentationDetail(),
  "GET /api/reports/r_3": {
    ...review(),
    id: "r_3",
    session_id: "s_1-1",
    workflow_id: null,
    name: "Answered plan",
    waiting: false,
    version_count: 1,
    versions: [versionOf(1, { state: "answered", page: "/api/reports/r_3/versions/1/files/index.html" })],
    has_more: false,
  },
  ...extra,
});

const frames = (classId: "review" | "presentation") => (
  <RegistryContext value={createRegistry([reports])}>
    <Framed classId={classId} alone={false} />
  </RegistryContext>
);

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

describe("f_9_report_tab", () => {
  it("f_9_report_tab_row_two_has_the_entry_menu_version_menu_share_replies_role_and_after_open_alone_the_session", async () => {
    const bench = await mountView(frames("review"), routes());
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    const frame = await bench.find<HTMLIFrameElement>("iframe[data-report-frame='2']");
    await bench.find("[data-pusher]");
    expect(frame.getAttribute("src")).toBe("/api/reports/r_1/versions/2/files/index.html?lang=zh");
    expect(frame.getAttribute("title")).toBe("Right panel data-R 第 2 版");
    const row = need(bench.container, "[data-control-bar='review']").parentElement;
    if (row === null) {
      throw new Error("the control bar has no row");
    }
    const marks = ["data-entry-menu", "data-version-menu", "data-share-menu", "data-reply-toggle", "data-pusher", "data-open-alone", "data-to-session"];
    const order = [...row.querySelectorAll(marks.map((mark) => `[${mark}]`).join(", "))].map((element) =>
      marks.find((mark) => element.hasAttribute(mark)),
    );
    expect(order).toEqual(marks);
    expect(row.querySelectorAll("[data-entry-menu]")).toHaveLength(1);
    expect(need(bench.container, "[data-control-bar='review'] > [data-entry-menu='review']").textContent).toBe("Right panel data-R1");
    expect(need(bench.container, "[data-version-menu='2']").textContent).toBe("第 2 版▾");
    expect(need(bench.container, "[data-reply-toggle]").textContent).toBe("回复·0");
    expect(need(bench.container, "[data-pusher]").textContent).toBe("Tools/exec-chain");
    expect(need(bench.container, "[data-control-bar-end='review'] [data-to-session='s_9-1']")).not.toBeNull();

    press(need(bench.container, "[data-pusher]"));
    const written = bench.fake.hash.writes().at(-1) ?? "";
    expect(written).toContain("view=goal");
    expect(written).toContain("goal_id=g_1-1");
    expect(written).toContain("workflow_id=w_1-1");
  });

  it("f_9_report_tab_version_menu_lists_the_timeline_and_switches_the_deep_link", async () => {
    const bench = await mountView(frames("review"), routes());
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    await bench.find("iframe[data-report-frame='2']");
    press(need(bench.container, "[data-version-menu='2']"));
    const options = [...bench.container.ownerDocument.querySelectorAll("[data-versions] [data-version]")];
    expect(options.map((option) => option.getAttribute("data-version"))).toEqual(["2", "1"]);
    expect(options[0]?.getAttribute("aria-current")).toBe("true");
    expect(options[1]?.textContent).toContain("第 1 版:");
    press(need(bench.container.ownerDocument, "[data-versions] [data-version='1']"));
    expect(bench.fake.hash.writes().at(-1)).toContain("version=1");
    await bench.find("iframe[data-report-frame='1']");
    expect(need(bench.container, "[data-report-tab]").getAttribute("data-report-state")).toBe("withdrawn");
  });

  it("f_9_report_tab_share_turns_sharing_on_then_copies_and_stops_from_its_panel", async () => {
    const shares: boolean[] = [];
    const bench = await mountView(
      frames("review"),
      routes({
        "GET /api/reports/r_1": () => reviewDetail(shares.at(-1) ?? false),
        "PUT /api/reports/r_1/versions/2/share": () => {
          shares.push(!(shares.at(-1) ?? false));
          return { report_id: "r_1", version: 2, shared: shares.at(-1), path: null };
        },
      }),
    );
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    await bench.find("iframe[data-report-frame='2']");
    press(need(bench.container, "[data-share-menu='2']"));
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "PUT", path: "/api/reports/r_1/versions/2/share", body: { shared: true } }]);
    await act(async () => {
      await bench.runtime.queryClient.invalidateQueries();
    });
    await bench.settle();
    press(need(bench.container.ownerDocument, `[data-share-panel] button[data-copy-share='${SHARE_URL}']`));
    await bench.settle();
    expect(bench.fake.copied()).toEqual([SHARE_URL]);
    press(need(bench.container.ownerDocument, "[data-share-panel] button[data-unshare='2']"));
    await bench.settle();
    expect(bench.writes().at(-1)).toEqual({ method: "PUT", path: "/api/reports/r_1/versions/2/share", body: { shared: false } });
  });

  it("f_9_report_tab_presentation_reply_drawer_lists_feedback_and_sends_new_feedback_from_its_draft", async () => {
    const bench = await mountView(frames("presentation"), routes({ "POST /api/reports/r_2/feedback": { report_id: "r_2", version: 1, session_id: "s_1-1", turn_id: "t_1" } }));
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_2"));
    await bench.find("iframe[data-report-frame='1']");
    expect(bench.container.querySelector("[data-pusher]")).toBeNull();
    const toggle = need(bench.container, "[data-reply-toggle]");
    expect(toggle.textContent).toBe("回复·1");
    press(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(need(bench.container, "[data-replies='1'] [data-reply='feedback']").textContent).toContain("tighten slide 2");
    const box = need<HTMLTextAreaElement>(bench.container, "textarea[data-feedback-box='1']");
    act(() => {
      fireEvent.change(box, { target: { value: "  the chart is clear now  " } });
    });
    expect(bench.fake.storage.get("ail.drafts.v1")).toContain("report:r_2:1");
    act(() => {
      fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/reports/r_2/feedback", body: { version: 1, text: "the chart is clear now" } }]);
    expect(bench.fake.storage.get("ail.drafts.v1")).toBeNull();
  });

  it("f_9_report_tab_readonly_has_no_share_no_feedback_box_and_no_write_controls", async () => {
    const bench = await mountView(frames("presentation"), routes(), "readonly");
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_2"));
    await bench.find("iframe[data-report-frame='1']");
    press(need(bench.container, "[data-reply-toggle]"));
    expect(bench.container.querySelector("[data-replies='1']")).not.toBeNull();
    expect(bench.container.querySelector("textarea")).toBeNull();
    expect(bench.container.querySelector("[data-share-menu]")).toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });
});

describe("f_9_report_entry_menu", () => {
  it("f_9_report_entry_menu_shows_the_waiting_count_before_anything_is_shown_and_lists_every_entry_of_its_kind", async () => {
    const bench = await mountView(frames("review"), routes());
    const trigger = await bench.find("[data-entry-menu='review']");
    await bench.settle();
    expect(trigger.textContent).toBe("还没有显示过报告1");
    expect(need(bench.container, "p").textContent).toBe("这个页签还没有显示过报告。从上面的下拉栏、左栏或召回选一个。");
    press(trigger);
    expect(bench.container.ownerDocument.querySelector("[data-entry-list='review'] [data-recent-item]")).toBeNull();
    const rows = [...bench.container.ownerDocument.querySelectorAll("[data-entry-list='review'] [data-entry-report]")];
    expect(rows.map((row) => row.getAttribute("data-entry-report"))).toEqual(["r_1", "r_3"]);
    expect(rows[0]?.textContent).toBe("Right panel data-RPlan v21");
    press(need(bench.container.ownerDocument, "[data-entry-report='r_3']"));
    await bench.find("[data-report-tab='r_3']");
    expect(bench.fake.hash.writes().at(-1)).toContain("report_id=r_3");
  });

  it("f_9_report_entry_menu_puts_what_was_shown_lately_above_and_marks_a_version_pushed_in_the_background", async () => {
    const bench = await mountView(frames("review"), routes());
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_3"));
    await bench.find("iframe[data-report-frame='1']");
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    await bench.find("iframe[data-report-frame='2']");
    bench.step(() => bench.runtime.workspace.arrive({ view: "report", report_id: "r_3", version: 2 }, "review", { holdIfFront: true }));
    press(need(bench.container, "[data-entry-menu='review']"));
    const recent = [...bench.container.ownerDocument.querySelectorAll("[data-entry-list='review'] [data-recent-item]")];
    expect(recent.map((item) => item.getAttribute("data-recent-item"))).toEqual([
      itemKeyOf({ view: "report", report_id: "r_3" }),
      itemKeyOf({ view: "report", report_id: "r_1" }),
    ]);
    expect(recent[0]?.textContent).toBe("Answered plan-R新");
    expect(recent[1]?.textContent).toBe("Right panel data-R1");
  });
});
