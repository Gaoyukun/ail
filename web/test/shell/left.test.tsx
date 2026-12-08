import { fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { Goal, GoalDetail } from "../../src/domain/model.ts";
import { LeftRegion } from "../../src/shell/regions.tsx";
import { GOAL_ID, goal, report, session, workflow } from "../views/goal/fixtures.ts";
import { mountView } from "../views/desk.tsx";

const summaryOf = (detail: GoalDetail): Goal => ({
  seq: detail.seq,
  id: detail.id,
  kind: detail.kind,
  title: detail.title,
  state: detail.state,
  project: detail.project,
  template: detail.template,
  explicitly_terminated: detail.explicitly_terminated,
  pending_handoffs: detail.pending_handoffs,
  archived: detail.archived,
  created_at: detail.created_at,
  finished_at: detail.finished_at,
  nodes: detail.nodes,
});

const live = (): GoalDetail =>
  goal({
    workflows: [
      workflow("w-fail", { state: "failed" }),
      workflow("w-talk", { state: "running", sessions: [session("s-talk", { schedulable: false })] }),
      workflow("w-wait", { state: "waiting" }),
      workflow("w-run", { state: "running" }),
      workflow("w-done", { state: "done" }),
    ],
  });

const finished = (): GoalDetail => goal({ id: "g-2", title: "Done goal", state: "completed", finished_at: 2 });

const routes = () => ({
  "GET /api/goals": { items: [summaryOf(live()), summaryOf(finished())], has_more: false },
  [`GET /api/goals/${GOAL_ID}`]: live(),
  "GET /api/reports": {
    items: [
      report("r-wait", { waiting: true, latest: { version: 1, title: "r-wait", session: "s-talk", role: null, state: "waiting", at: 1 } }),
      report("r-old", { kind: "review" }),
      report("r-show", { kind: "presentation", goal_id: null }),
    ],
    has_more: false,
  },
});

const ids = (root: ParentNode, selector: string, attribute: string): string[] =>
  [...root.querySelectorAll(selector)].map((node) => node.getAttribute(attribute) ?? "");

describe("f_9_left", () => {
  it("f_9_left_counts_and_five_lists_follow_the_world", async () => {
    const bench = await mountView(<LeftRegion />, routes());
    await bench.find('[data-left-workflow="w-fail"]');
    const left = bench.container;
    expect(ids(left, "[data-count]", "data-count")).toEqual(["danger", "info", "warn", "talk", "ok"]);
    expect([...left.querySelectorAll("[data-count]")].map((node) => node.textContent)).toEqual(["1", "1", "1", "1", "1"]);
    expect(ids(left, "[data-left-list]", "data-left-list")).toEqual(["blocked", "talking", "reviews", "presentations", "done"]);
    expect(ids(left, "[data-left-list='blocked'] [data-left-workflow]", "data-left-workflow")).toEqual(["w-fail"]);
    expect(ids(left, "[data-left-list='talking'] [data-left-workflow]", "data-left-workflow")).toEqual(["w-talk"]);
    expect(ids(left, "[data-left-list='reviews'] [data-left-report]", "data-left-report")).toEqual(["r-wait"]);
    expect(ids(left, "[data-left-list='presentations'] [data-left-report]", "data-left-report")).toEqual(["r-show"]);
    expect(ids(left, "[data-left-list='done'] [data-left-goal]", "data-left-goal")).toEqual(["g-2"]);
    expect(left.querySelector("[data-link='online']")).not.toBeNull();

    fireEvent.click(left.querySelector('[data-left-workflow="w-fail"]') ?? left);
    expect(bench.fake.hash.read()).toBe(`#view=goal&goal_id=${GOAL_ID}&workflow_id=w-fail`);
    fireEvent.click(left.querySelector('[data-left-report-session="s-talk"]') ?? left);
    expect(bench.fake.hash.read()).toBe("#view=session&session_id=s-talk");
  });
});
