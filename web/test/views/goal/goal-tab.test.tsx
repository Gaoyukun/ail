import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { AccessMode, Goal, GoalDetail } from "../../../src/domain/model.ts";
import type { HttpRequest, HttpResponse } from "../../../src/domain/ports.ts";
import { area as boardArea } from "../../../src/views/board/index.ts";
import { area as goalArea } from "../../../src/views/goal/index.ts";
import { json } from "../../support/http.ts";
import { settle } from "../../support/platform.ts";
import { renderShell, renderClassFrames } from "../../support/shell.tsx";
import { GOAL_ID, goal, scope, session, workflow } from "./fixtures.ts";

const LISTS: readonly string[] = Object.freeze(["/api/reports", "/api/sessions", "/api/clients", "/api/events", "/api/jobs"]);

const detail = (): GoalDetail =>
  goal({
    workflows: [
      workflow("w-a", { state: "done", created_at: 1 }),
      workflow("w-b", { state: "terminated", created_at: 2 }),
      workflow("w-live", { state: "running", created_at: 3, sessions: [session("s-1", { harness: "claude" })] }),
    ],
    edges: [{ kind: "depends_on", from: "w-a", to: "w-live" }],
    scope_budgets: [scope()],
  });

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

const serve =
  (detail: GoalDetail, archived: readonly string[] = []) =>
  (request: HttpRequest): HttpResponse => {
    const path = new URL(request.path, "http://desk.test").pathname;
    if (request.method === "GET" && path === "/api/state/shell") {
      return json(200, {
        entries: archived.length === 0 ? [] : [{ object: "board", key: "archived_goals", value: [...archived], version: 3, updated_us: 1 }],
      });
    }
    if (request.method === "PUT" && path === "/api/state/shell/board/archived_goals") {
      return json(200, { version: 4, updated_us: 2 });
    }
    if (request.method === "GET" && path === `/api/goals/${GOAL_ID}`) {
      return json(200, detail);
    }
    if (request.method === "GET" && path === "/api/goals") {
      return json(200, { items: [summaryOf(detail)], has_more: false });
    }
    const found = detail.workflows.find((item) => path === `/api/workflows/${item.id}`);
    if (request.method === "GET" && found !== undefined) {
      return json(200, { ...found, edges: [] });
    }
    if (request.method === "POST" && path === "/api/workflows/w-live/verify") {
      return json(200, { workflow_id: "w-live", state: "running", verified: true, session_id: "s-1" });
    }
    if (request.method === "GET" && path === "/api/projects") {
      return json(200, { items: [] });
    }
    if (request.method === "GET" && LISTS.includes(path)) {
      return json(200, { items: [], has_more: false });
    }
    return json(404, { code: "NOT_FOUND", message: `no ${request.method} ${request.path}` });
  };

const GOAL_TAB = "goal";

const open = async (
  accessMode: AccessMode,
  ui: "tab" | "shell" = "tab",
  hash = `#view=goal&goal_id=${GOAL_ID}&workflow_id=w-live`,
  target: GoalDetail = detail(),
  archived: readonly string[] = [],
) => {
  const options = {
    hash,
    accessMode,
    narrow: true,
    areas: [boardArea, goalArea],
  };
  const harness = ui === "tab" ? renderClassFrames(options, [GOAL_TAB]) : renderShell(options);
  harness.fake.http.handle(serve(target, archived));
  harness.step(() => {
    harness.fake.sockets.last().open();
    harness.fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: accessMode });
  });
  await act(settle);
  await act(settle);
  return harness;
};

const writes = (root: ParentNode): string[] => [...root.querySelectorAll("[data-write]")].map((node) => node.getAttribute("data-write") ?? "");

const shown = async (root: ParentNode, selector: string): Promise<Element> => {
  for (let round = 0; round < 20; round += 1) {
    const found = root.querySelector(selector);
    if (found !== null) {
      return found;
    }
    await act(settle);
  }
  throw new Error(`nothing matches ${selector} after 20 rounds`);
};

const runCard = (root: ParentNode, id: string): Element => {
  const card = root.querySelector(`[data-goal-runs] [data-workflow-card="${id}"]`);
  if (card === null) {
    throw new Error(`no run card ${id}`);
  }
  return card;
};

describe("f_9_goal_tab", () => {
  it("f_9_readonly_renders_the_goal_every_run_and_the_board_without_write_controls", async () => {
    const harness = await open("readonly");
    const tab = harness.container;
    expect(tab.querySelector("[data-goal-header]")).not.toBeNull();
    expect([...tab.querySelectorAll("[data-goal-runs] [data-workflow-card]")].map((card) => card.getAttribute("data-workflow-card"))).toEqual([
      "w-a",
      "w-b",
      "w-live",
    ]);
    expect(runCard(tab, "w-live").getAttribute("data-selected")).toBe("true");
    expect(tab.querySelector("[data-budgets]")?.hasAttribute("open")).toBe(false);
    expect(tab.querySelector('[data-workflow-detail="w-live"] [data-closing-state]')).not.toBeNull();
    expect(tab.querySelector('[data-workflow-detail="w-a"]')).toBeNull();
    harness.step(() => {
      fireEvent.click(runCard(tab, "w-a").querySelector("button[aria-expanded]") ?? tab);
    });
    expect(tab.querySelector('[data-workflow-detail="w-a"]')).not.toBeNull();
    expect(writes(tab)).toEqual([]);
    const worker = runCard(tab, "w-live").querySelector('[data-flow-role="s-1"]');
    expect(worker?.querySelector('[data-harness="claude"]')?.textContent).toBe("cc");
    expect(worker?.getAttribute("title")).toMatch(/claude.*c1/);
    const shell = (await open("readonly", "shell")).container;
    await shown(shell, '[data-board] [data-board-tree] [data-workflow-card="w-live"]');
    expect(shell.querySelector('[data-board] [data-workflow-card="w-a"]')).toBeNull();
    expect(shell.querySelector("[data-left-list='done']")).not.toBeNull();
    expect(writes(shell)).toEqual([]);
  });

  it("f_9_control_renders_only_the_enabled_card_buttons_and_the_goal_commands", async () => {
    const harness = await open("control", "shell");
    const shell = harness.container;
    await shown(shell, '[data-board] [data-workflow-card="w-live"] [data-write="workflow.terminate"]');
    expect(shell.querySelector('[data-board] [data-write="workflow.verify"]')).toBeNull();
    harness.step(() => {
      fireEvent.click(shell.querySelector("[data-launch-goal]") ?? shell);
    });
    expect(writes(shell.ownerDocument.body)).toEqual(expect.arrayContaining(["goal.create"]));
    const { container } = await open("control");
    expect(writes(container)).toEqual(expect.arrayContaining(["goal.terminate", "goal.budget"]));
    expect(writes(runCard(container, "w-live"))).toEqual(["workflow.verify", "workflow.replace", "workflow.terminate", "workflow.send"]);
    expect(writes(runCard(container, "w-b"))).toEqual(["workflow.replace"]);
    expect(container.querySelector('[data-write="workflow.retry_closing"]')).toBeNull();
  });

  it("f_9_goal_list_filters_by_state_and_opens_a_goal", async () => {
    const harness = await open("readonly", "tab", "");
    await shown(harness.container, '[data-goal-row="g-1"]');
    expect(harness.container.querySelector('[data-list-state="running"]')?.getAttribute("aria-pressed")).toBe("true");
    harness.step(() => {
      fireEvent.click(harness.container.querySelector('[data-list-state="completed"]') ?? harness.container);
    });
    expect(harness.container.querySelector('[data-goal-row="g-1"]')).toBeNull();
    expect(harness.container.querySelector("[data-list-empty]")).not.toBeNull();
    harness.step(() => {
      fireEvent.click(harness.container.querySelector('[data-list-state="all"]') ?? harness.container);
    });
    const name = harness.container.querySelector('[data-goal-row="g-1"] button');
    expect(name?.textContent).toBe("A goal");
    expect(name?.getAttribute("data-quick-goal")).toBe("g-1");
    harness.step(() => {
      if (name !== null && name !== undefined) {
        fireEvent.click(name);
      }
    });
    expect(harness.fake.hash.read()).toBe(`#view=goal&goal_id=${GOAL_ID}`);
  });

  it("f_9_narrow_layered_list_folds_finished_branches_and_expands_on_click", async () => {
    const { container, step } = await open("readonly");
    const list = container.querySelector("[data-layers]");
    expect(list?.querySelector('[data-dag-summary="goal/execute"]')).not.toBeNull();
    expect(list?.querySelector('[data-dag-node="w-a"]')).toBeNull();
    const summary = list?.querySelector('[data-dag-summary="goal/execute"]')?.closest("button");
    step(() => {
      if (summary !== null && summary !== undefined) {
        fireEvent.click(summary);
      }
    });
    expect(container.querySelector('[data-layers] [data-dag-node="w-a"]')).not.toBeNull();
    expect(container.querySelector('[data-dag-node="w-live"]')?.getAttribute("data-selected")).toBe("true");
  });

  it("f_9_verify_posts_to_the_workflow", async () => {
    const { container, fake, step } = await open("control");
    const verify = container.querySelector<HTMLButtonElement>('[data-workflow-card="w-live"] [data-write="workflow.verify"]');
    expect(verify?.disabled).toBe(false);
    step(() => {
      if (verify !== null) {
        fireEvent.click(verify);
      }
    });
    await act(settle);
    expect(fake.http.requests().some((request) => request.method === "POST" && request.path === "/api/workflows/w-live/verify")).toBe(true);
  });

  it("f_9_terminate_reason_takes_focus_only_when_opened_from_the_keyboard", async () => {
    const { container, step } = await open("control");
    const terminate = runCard(container, "w-live").querySelector<HTMLButtonElement>('[data-write="workflow.terminate"]');
    if (terminate === null) {
      throw new Error("no terminate button on w-live");
    }
    const reason = (): HTMLTextAreaElement | null => container.ownerDocument.querySelector('[data-op-form="workflow.terminate"] textarea');
    step(() => {
      fireEvent.pointerDown(terminate);
      fireEvent.click(terminate);
    });
    await act(settle);
    expect(reason()).not.toBeNull();
    expect(container.ownerDocument.activeElement).not.toBe(reason());
    step(() => {
      fireEvent.click(terminate);
    });
    await act(settle);
    expect(reason()).toBeNull();
    step(() => {
      fireEvent.keyDown(terminate, { key: "Enter" });
      fireEvent.click(terminate);
    });
    await act(settle);
    expect(container.ownerDocument.activeElement).toBe(reason());
  });

  it("f_9_goal_tab_top_bar_shows_archive_button_for_finished_goals_and_saves_state", async () => {
    const finished = goal({
      state: "completed",
      finished_at: 2_000,
      workflows: [workflow("w-a", { state: "done", created_at: 1, finished_at: 2_000 })],
    });
    const active = await open("control");
    expect(active.container.querySelector('[data-control-bar="goal"] [data-write="board.archive"]')).toBeNull();

    const pending = await open("control", "tab", `#view=goal&goal_id=${GOAL_ID}`, finished);
    const archive = pending.container.querySelector<HTMLButtonElement>('[data-control-bar="goal"] button[data-write="board.archive"]');
    expect(archive?.textContent).toBe("归档");
    expect(archive?.disabled).toBe(false);
    pending.step(() => {
      if (archive !== null) {
        fireEvent.click(archive);
      }
    });
    await act(settle);
    expect(
      pending.fake.http
        .requests()
        .filter((request) => request.method === "PUT" && request.path === "/api/state/shell/board/archived_goals")
        .map((request) => (typeof request.body === "string" ? (JSON.parse(request.body) as unknown) : null)),
    ).toEqual([{ value: [GOAL_ID], if_version: 0 }]);

    const stowed = await open("control", "tab", `#view=goal&goal_id=${GOAL_ID}`, finished, [GOAL_ID, "g-other"]);
    const unarchive = stowed.container.querySelector<HTMLButtonElement>('[data-control-bar="goal"] button[data-write="board.unarchive"]');
    expect(unarchive?.textContent).toBe("取消归档");
    stowed.step(() => {
      if (unarchive !== null) {
        fireEvent.click(unarchive);
      }
    });
    await act(settle);
    expect(
      stowed.fake.http
        .requests()
        .filter((request) => request.method === "PUT" && request.path === "/api/state/shell/board/archived_goals")
        .map((request) => (typeof request.body === "string" ? (JSON.parse(request.body) as unknown) : null)),
    ).toEqual([{ value: ["g-other"], if_version: 3 }]);
  });
});
