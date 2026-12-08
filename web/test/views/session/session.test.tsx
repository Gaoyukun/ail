import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { SessionNew } from "../../../src/views/session/SessionNew.tsx";
import { SessionTab } from "../../../src/views/session/SessionTab.tsx";
import { SessionTable } from "../../../src/views/session/SessionTable.tsx";
import { mountView, reply } from "../desk.tsx";
import { EMPTY_PAGE, detailOf, sessionOf } from "../fixtures.ts";
import { clientOf } from "../terminals/fixtures.ts";

const CONFIG = {
  id: "mode",
  name: "Mode",
  category: "mode",
  current: "plan",
  options: [
    { id: "plan", name: "Plan" },
    { id: "act", name: "Act" },
  ],
} as const;

const RECEIPT = Object.freeze({ session_id: "s_1-1", turn_id: null });

const routesFor = (session: ReturnType<typeof sessionOf>) => ({
  "GET /api/sessions/s_1-1": detailOf(session),
  "GET /api/sessions/s_1-1/blocks": EMPTY_PAGE,
  "POST /api/sessions/s_1-1/messages": { session_id: "s_1-1", turn_id: "t_1" },
  "POST /api/sessions/s_1-1/config": { id: "c_1" },
  "POST /api/sessions/s_1-1/cancel": RECEIPT,
  "POST /api/sessions/s_1-1/takeover": RECEIPT,
});

const tab = () => <SessionTab tabId="tab-1" target={{ view: "session", session_id: "s_1-1" }} />;

const CATALOG = Object.freeze({
  main_project: "main",
  main_client: "workstation",
  commits: {},
  roles: [],
  workflows: [],
  goals: [],
  intents: {},
  harnesses: [{ name: "claude", default_mode: null, capacity: null }],
  ui: [],
});

const LISTING = Object.freeze({ content: [{ type: "text", text: "src/\n" }], is_error: false });

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

describe("f_9_session_tab", () => {
  it("f_9_session_messages_send_the_text_and_clear_the_draft", async () => {
    const bench = await mountView(tab(), routesFor(sessionOf({ configs: [CONFIG] })));
    const input = await bench.find<HTMLTextAreaElement>("textarea[data-composer='session:s_1-1']");
    act(() => {
      fireEvent.change(input, { target: { value: "hello there" } });
    });
    expect(bench.runtime.drafts.text("session:s_1-1")).toBe("hello there");
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='session.messages']"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/sessions/s_1-1/messages", body: { text: "hello there" } }]);
    expect(bench.runtime.drafts.text("session:s_1-1")).toBe("");
  });

  it("f_9_session_config_picker_sends_the_chosen_option", async () => {
    const bench = await mountView(tab(), routesFor(sessionOf({ configs: [CONFIG] })));
    const trigger = await bench.find<HTMLButtonElement>("button[data-config='mode']");
    expect(trigger.getAttribute("aria-label")).toBe("Mode：Plan");
    act(() => {
      fireEvent.click(trigger);
    });
    await bench.settle();
    const list = need(bench.container.ownerDocument, "[role='listbox'][aria-label='Mode']");
    expect(need(list, "[data-option='plan']").getAttribute("aria-selected")).toBe("true");
    act(() => {
      fireEvent.click(need(list, "[data-option='act']"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/sessions/s_1-1/config", body: { config_id: "mode", value: "act" } }]);
  });

  it("f_9_session_table_columns_follow_v0_1_1_rc", async () => {
    const bench = await mountView(<SessionTable />, { "GET /api/sessions": { items: [sessionOf()], has_more: false } });
    const row = await bench.find("[data-session-table] [data-session-row='s_1-1']");
    expect([...bench.container.querySelectorAll("[data-session-table] th")].map((cell) => cell.textContent)).toEqual([
      "Harness",
      "机器",
      "状态",
      "最后一条记录",
    ]);
    expect([...row.querySelectorAll("td")].at(-1)?.textContent).toBe("还没有记录");
  });

  it("f_9_session_aliases_show_the_raw_id_on_hover", async () => {
    const session = sessionOf({ harness: "claude", model: "opus" });
    const bench = await mountView(tab(), routesFor(session));
    const model = await bench.find("[data-item='model']");
    expect(model.textContent).toBe("op-5.5");
    expect(model.getAttribute("title")).toBe("模型：opus");
    act(() => {
      fireEvent.click(need(bench.container, "button[data-meta='host']"));
    });
    await bench.settle();
    expect(need(bench.container.ownerDocument, "[role='dialog'] span[title='claude']").textContent).toBe("cc");

    const table = await mountView(<SessionTable />, { "GET /api/sessions": { items: [session], has_more: false } });
    const harness = need(await table.find("[data-session-table] [data-session-row='s_1-1']"), "td");
    expect([harness.textContent, harness.getAttribute("title")]).toEqual(["cc", "claude"]);

    const page = await mountView(<SessionNew />, {
      "GET /api/clients": { items: [clientOf("workstation", { harnesses: [{ name: "claude", version: "1.0.0" }] })] },
      "GET /api/projects": { items: [] },
      "GET /api/catalog": CATALOG,
      "GET /api/state/shell-clients": { entries: [] },
      "POST /api/tools/call": LISTING,
    });
    act(() => {
      fireEvent.click(need(page.container, "[data-machine='workstation']"));
    });
    const choice = await page.find<HTMLButtonElement>("button[data-harness='claude']");
    expect(choice.getAttribute("title")).toBe("claude");
    expect(choice.textContent).toContain("cc");
    act(() => {
      fireEvent.click(choice);
    });
    const create = await page.find<HTMLButtonElement>("button[data-create]");
    expect([create.textContent, create.getAttribute("title")]).toEqual(["开 cc 会话", "claude"]);
  });

  it("f_9_session_composer_bar_lists_items_in_the_default_order", async () => {
    const bench = await mountView(tab(), routesFor(sessionOf({ model: "opus", thinking: "high" })));
    const bar = await bench.find("[data-composer-items]");
    expect(bar.getAttribute("data-composer-items")).toBe("model thinking cwd host id");
    const worker = await mountView(tab(), routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", role: "tools/coder", task_state: "active" })));
    const workerBar = await worker.find("[data-composer-items]");
    expect(workerBar.getAttribute("data-composer-items")).toBe("model cwd role host id");
  });

  it("f_9_session_stop_takes_the_send_place_while_a_turn_is_open", async () => {
    const bench = await mountView(tab(), routesFor(sessionOf({ status: "running", open_turn: "t_1" })));
    await bench.find("button[data-stop]");
    expect(bench.container.querySelector("button[data-send]")).toBeNull();
    act(() => {
      fireEvent.click(need(bench.container, "button[data-stop]"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/sessions/s_1-1/cancel", body: null }]);
    act(() => {
      fireEvent.change(need(bench.container, "textarea[data-composer='session:s_1-1']"), { target: { value: "more" } });
    });
    expect(bench.container.querySelector("button[data-stop]")).toBeNull();
    expect(need<HTMLButtonElement>(bench.container, "button[data-send]").disabled).toBe(false);
  });

  it("f_9_session_takeover_sits_on_the_ownership_bar", async () => {
    const bench = await mountView(tab(), routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", task_state: "active", schedulable: true })));
    const takeover = await bench.find<HTMLButtonElement>("[data-ownership='scheduled'] button[data-write='session.takeover']");
    act(() => {
      fireEvent.click(takeover);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/sessions/s_1-1/takeover", body: null }]);
  });

  it("f_9_session_readonly_shows_the_flow_without_a_side_panel_or_write_controls", async () => {
    const bench = await mountView(
      tab(),
      routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", task_state: "active", schedulable: false, error: "boom" })),
      "readonly",
    );
    await bench.find("[data-session-tab='s_1-1'] [data-chat='s_1-1']");
    expect(bench.container.querySelector("[data-taken-over]")).not.toBeNull();
    expect(bench.container.querySelector("[data-problem='error']")?.textContent).toContain("boom");
    expect(bench.container.querySelector("[data-session-panel]")).toBeNull();
    expect(bench.container.querySelector("textarea")).toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });

  it("f_9_session_message_unarchives_its_archived_goal", async () => {
    const bench = await mountView(tab(), {
      ...routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", goal_id: "g_1" })),
      "GET /api/state/shell": {
        entries: [{ object: "board", key: "archived_goals", value: ["g_1", "g_2"], version: 4, updated_us: 1 }],
      },
      "PUT /api/state/shell/board/archived_goals": { version: 5, updated_us: 2 },
    });
    const input = await bench.find<HTMLTextAreaElement>("textarea[data-composer='session:s_1-1']");
    act(() => {
      fireEvent.change(input, { target: { value: "follow up" } });
    });
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='session.messages']"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([
      { method: "POST", path: "/api/sessions/s_1-1/messages", body: { text: "follow up" } },
      { method: "PUT", path: "/api/state/shell/board/archived_goals", body: { value: ["g_2"], if_version: 4 } },
    ]);
    expect(bench.runtime.drafts.text("session:s_1-1")).toBe("");
  });

  it("f_9_session_message_skips_state_write_when_goal_is_not_archived", async () => {
    const bench = await mountView(tab(), {
      ...routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", goal_id: "g_3" })),
      "GET /api/state/shell": {
        entries: [{ object: "board", key: "archived_goals", value: ["g_1", "g_2"], version: 4, updated_us: 1 }],
      },
    });
    const input = await bench.find<HTMLTextAreaElement>("textarea[data-composer='session:s_1-1']");
    act(() => {
      fireEvent.change(input, { target: { value: "ping" } });
    });
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='session.messages']"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/sessions/s_1-1/messages", body: { text: "ping" } }]);
    expect(bench.runtime.drafts.text("session:s_1-1")).toBe("");
  });

  it("f_9_session_message_surfaces_unarchive_failure_after_clearing_draft", async () => {
    const bench = await mountView(tab(), {
      ...routesFor(sessionOf({ owner: "workflow", workflow_id: "w_1-1", goal_id: "g_1" })),
      "GET /api/state/shell": {
        entries: [{ object: "board", key: "archived_goals", value: ["g_1"], version: 2, updated_us: 1 }],
      },
      "PUT /api/state/shell/board/archived_goals": reply(500, "INTERNAL", "state store down"),
    });
    const input = await bench.find<HTMLTextAreaElement>("textarea[data-composer='session:s_1-1']");
    act(() => {
      fireEvent.change(input, { target: { value: "wake up" } });
    });
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='session.messages']"));
    });
    await bench.settle();
    expect(bench.runtime.drafts.text("session:s_1-1")).toBe("");
    const alert = bench.container.querySelector("[role='alert']")?.textContent ?? "";
    expect(alert).toContain("消息已发送，但取消归档失败");
    expect(alert).toContain("state store down");
  });
});
