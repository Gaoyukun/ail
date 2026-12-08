import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TAKE_BACK_REASON } from "../../../src/views/router/derive.ts";
import { RouterPanel } from "../../../src/views/router/RouterPanel.tsx";
import { mountView } from "../desk.tsx";
import { EMPTY_PAGE, detailOf, eventOf, sessionOf } from "../fixtures.ts";

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const formOf = (element: Element): HTMLFormElement => {
  const form = element.closest("form");
  if (form === null) {
    throw new Error("the control sits outside a form");
  }
  return form;
};

const queue = () => ({
  items: [
    eventOf(7, "pending"),
    eventOf(6, "delivered", { consumed_session_id: "s_9-1", consumed_turn_id: "t_3" }),
    eventOf(5, "dropped", { drop_reason: "duplicate" }),
    eventOf(4, "pending"),
  ],
  has_more: false,
});

const routes = () => ({
  "GET /api/events": queue(),
  "POST /api/router/messages": { id: 8 },
  "POST /api/events/7/drop": { id: 7, state: "dropped" },
});

const withRouter = (router: ReturnType<typeof sessionOf>) => ({
  ...routes(),
  "GET /api/sessions": (url: URL) => (url.searchParams.get("owner") === "server" ? { items: [router], has_more: false } : EMPTY_PAGE),
  "GET /api/sessions/s_9-1": detailOf(router),
  "GET /api/sessions/s_9-1/blocks": EMPTY_PAGE,
});

const panel = () => <RouterPanel tabId="right-router" />;

describe("f_9_router_panel", () => {
  it("f_9_router_panel_sends_router_messages_and_drops_pending_events_with_a_reason", async () => {
    const bench = await mountView(panel(), routes());
    await bench.find("[data-router-history] [data-queue-group='pending'] [data-event='7']");
    expect(need<HTMLDetailsElement>(bench.container, "details[data-router-history]").open).toBe(false);
    expect(need(bench.container, "[data-queue-group='delivered'] [data-consumed='t_3']")).not.toBeNull();
    expect(need(bench.container, "[data-queue-group='dropped'] [data-event='5']").textContent).toContain("duplicate");
    expect(need(bench.container, "[data-router-queue] [data-event='7']").textContent).toContain("event 7");
    act(() => {
      fireEvent.change(need(bench.container, "textarea[data-composer='router']"), { target: { value: "route this" } });
    });
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='router.messages']"));
    });
    await bench.settle();
    const drop = need<HTMLButtonElement>(bench.container, "button[data-drop='7']");
    expect(drop.disabled).toBe(true);
    act(() => {
      fireEvent.change(need(bench.container, "input[data-drop-reason='7']"), { target: { value: " stale " } });
    });
    expect(drop.disabled).toBe(false);
    act(() => {
      fireEvent.submit(formOf(drop));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([
      { method: "POST", path: "/api/router/messages", body: { text: "route this" } },
      { method: "POST", path: "/api/events/7/drop", body: { reason: "stale" } },
    ]);
  });

  it("f_9_router_take_back_returns_the_text_and_blocks_sending_meanwhile", async () => {
    const bench = await mountView(panel(), routes());
    await bench.find("[data-router-queue] button[data-take='7']");
    expect([...bench.container.querySelectorAll("[data-router-queue] [data-event]")].map((row) => row.getAttribute("data-event"))).toEqual(["4", "7"]);
    act(() => {
      fireEvent.change(need(bench.container, "textarea[data-composer='router']"), { target: { value: "half written" } });
    });
    const send = need<HTMLButtonElement>(bench.container, "form[data-write='router.messages'] button[data-send]");
    expect(send.disabled).toBe(false);
    act(() => {
      fireEvent.click(need(bench.container, "button[data-take='7']"));
    });
    expect(send.disabled).toBe(true);
    expect(need<HTMLButtonElement>(bench.container, "button[data-take='4']").disabled).toBe(true);
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/events/7/drop", body: { reason: TAKE_BACK_REASON } }]);
    expect(bench.runtime.drafts.text("router")).toBe("event 7\n\nhalf written");
    expect(send.disabled).toBe(false);
  });

  it("f_9_router_panel_readonly_shows_the_failure_banner_and_no_writes", async () => {
    const failed = sessionOf({ id: "s_9-1", owner: "server", role: "official/router", status: "failed", error: "agent crashed" });
    const bench = await mountView(panel(), withRouter(failed), "readonly");
    await bench.find("[data-router-session='s_9-1'] [data-chat='s_9-1']");
    await bench.find("[data-router-failed]");
    expect(need(bench.container, "[data-router-failed]").textContent).toContain("agent crashed");
    expect(bench.container.querySelector("[data-open-router]")).not.toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });

  it("f_9_router_panel_harness_alias_shows_the_raw_id_on_hover", async () => {
    const router = sessionOf({ id: "s_9-1", owner: "server", role: "official/router", harness: "claude" });
    const bench = await mountView(panel(), withRouter(router));
    const harness = await bench.find("[data-router-session='s_9-1'] dd[title='claude']");
    expect(harness.textContent).toBe("cc");
  });

  it("f_9_router_panel_readonly_lists_the_queue_without_take_back", async () => {
    const bench = await mountView(panel(), routes(), "readonly");
    await bench.find("[data-router-queue] [data-event='7']");
    expect(bench.container.querySelector("button[data-take]")).toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });

  it("f_9_router_panel_rebuilds_the_router_after_confirmation", async () => {
    const router = sessionOf({ id: "s_9-1", owner: "server", role: "official/router", harness: "codex" });
    const bench = await mountView(panel(), {
      ...withRouter(router),
      "POST /api/router/rebuild": {
        session_id: "s_9-1",
        harness: "claude",
        model: "opus",
        thinking: "high",
        client: "workstation",
        context_epoch: 1,
      },
    });
    const rebuild = await bench.find<HTMLButtonElement>("button[data-rebuild-router]");
    const open = need<HTMLButtonElement>(bench.container, "button[data-open-router]");
    expect(rebuild.compareDocumentPosition(open) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(rebuild.textContent).toBe("重建");
    act(() => {
      fireEvent.click(rebuild);
    });
    await bench.settle();
    const confirm = need<HTMLButtonElement>(bench.container.ownerDocument, "[role='dialog'] button[data-variant='primary']");
    act(() => {
      fireEvent.click(confirm);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/router/rebuild", body: null }]);
  });
});
