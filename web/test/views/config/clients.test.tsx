import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ClientsSection } from "../../../src/views/config/ClientsSection.tsx";
import { CONFIG_NARROW_QUERY } from "../../../src/views/config/layout.ts";
import { mountView, reply } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";
import { artifactOf, clientOf, switchOf } from "../fixtures.ts";

const TAB = '["config"]';

const SAVED = Object.freeze({ version: 1, updated_us: 1 });

const routes = () => ({
  "GET /api/clients": {
    items: [clientOf("workstation", { is_main: true }), clientOf("linux-builder", { online: false, state: "offline", harnesses: [] })],
  },
  "GET /api/artifacts": { items: [artifactOf("a".repeat(64)), artifactOf("b".repeat(64), { os: "windows" })] },
  "GET /api/clients/workstation/switches": (url: URL) =>
    url.searchParams.get("before") === "3"
      ? { items: [switchOf(2), switchOf(1)], has_more: false }
      : { items: [switchOf(4, { error: "SWITCH_NOT_SUPERVISED: foreground daemon" }), switchOf(3)], has_more: true },
  "GET /api/clients/linux-builder/switches": { items: [], has_more: false },
  "GET /api/state/shell-clients": { entries: [] },
  "PUT /api/state/shell-clients/workstation/harness_enabled": SAVED,
  "POST /api/join-codes": { code: "JOIN-1234", expires_at: 9_000 },
  "DELETE /api/clients/linux-builder": { name: "linux-builder", state: "left" },
  "POST /api/artifacts": artifactOf("c".repeat(64)),
  "POST /api/clients/workstation/switch-version": reply(422, "SWITCH_NOT_SUPERVISED", "this daemon was not started by the launcher"),
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const confirm = (bench: ViewBench): HTMLButtonElement => {
  const button = [...bench.container.ownerDocument.querySelectorAll<HTMLButtonElement>("[role=dialog] button")].find(
    (item) => item.dataset["variant"] === "primary",
  );
  if (button === undefined) {
    throw new Error("the dialog has no confirm button");
  }
  return button;
};

describe("f_9_config_machines", () => {
  it("f_9_config_machines_readonly_lists_machines_and_switch_history_without_writes", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes(), "readonly");
    const row = await bench.find("tr[data-client='workstation']");
    expect(row.getAttribute("data-status")).toBe("online");
    expect([...row.querySelectorAll("[data-capability]")].map((chip) => chip.getAttribute("data-capability"))).toEqual(["jobs", "pty"]);
    const harnesses = need(bench.container, "tr[data-client-harnesses='workstation']");
    expect([...harnesses.querySelectorAll("[data-harness]")].map((item) => item.getAttribute("data-harness"))).toEqual(["claude", "codex"]);
    expect(harnesses.querySelector("input")).toBeNull();
    expect(need(bench.container, "tr[data-client='linux-builder']").getAttribute("data-status")).toBe("offline");
    const history = await bench.find("[data-switches='workstation'] tr[data-switch='4']");
    expect(need(history, "[data-switch-error]").textContent).toBe("SWITCH_NOT_SUPERVISED: foreground daemon");
    act(() => {
      fireEvent.click(need(bench.container, "[data-switches='workstation'] [data-more-switches]"));
    });
    await bench.find("[data-switches='workstation'] tr[data-switch='1']");
    expect([...bench.container.querySelectorAll("[data-switches='workstation'] tr[data-switch]")].map((item) => item.getAttribute("data-switch"))).toEqual([
      "4",
      "3",
      "2",
      "1",
    ]);
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
    expect(bench.container.querySelector("[data-artifacts]")).toBeNull();
    expect(bench.container.querySelector("[data-join]")).toBeNull();
    expect(bench.fake.http.paths().filter((path) => path.startsWith("/api/artifacts") || path.startsWith("/api/state"))).toEqual([]);
  });

  it("f_9_config_machines_harness_switch_writes_the_machine_preference", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    const codex = await bench.find<HTMLInputElement>("tr[data-client-harnesses='workstation'] [data-harness='codex'] input:not([disabled])");
    expect(codex.checked).toBe(true);
    act(() => {
      fireEvent.click(codex);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([
      { method: "PUT", path: "/api/state/shell-clients/workstation/harness_enabled", body: { value: { codex: false }, if_version: 0 } },
    ]);
  });

  it("f_9_config_machines_join_code_is_shown_once_and_copied", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    act(() => {
      fireEvent.click(need(bench.container, "button[data-write='clients.join_code']"));
    });
    const code = await bench.find("[data-join-code='JOIN-1234']");
    expect(code.textContent).toBe("JOIN-1234");
    act(() => {
      fireEvent.click(need(bench.container, "[data-copy-code]"));
    });
    await bench.settle();
    expect(bench.fake.copied()).toEqual(["JOIN-1234"]);
    act(() => {
      fireEvent.click(need(bench.container, "[data-hide-code]"));
    });
    expect(bench.container.querySelector("[data-join-code]")).toBeNull();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/join-codes", body: null }]);
  });

  it("f_9_config_machines_remove_asks_first", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    const row = await bench.find("tr[data-client='linux-builder']");
    act(() => {
      fireEvent.click(need(row, "button[data-write='clients.remove']"));
    });
    expect(bench.writes()).toEqual([]);
    act(() => {
      fireEvent.click(confirm(bench));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "DELETE", path: "/api/clients/linux-builder", body: null }]);
  });

  it("f_9_config_machines_upload_sends_the_file_as_the_raw_body_with_query_parameters", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    const form = await bench.find("form[data-upload]");
    const file = new File(["fake"], "ail");
    act(() => {
      fireEvent.change(need(form, "input[data-field='file']"), { target: { files: [file] } });
      fireEvent.change(need(form, "input[data-field='version']"), { target: { value: "0.2.1" } });
      fireEvent.change(need(form, "input[data-field='os']"), { target: { value: "linux" } });
      fireEvent.change(need(form, "input[data-field='arch']"), { target: { value: "x86_64" } });
    });
    act(() => {
      fireEvent.submit(form);
    });
    await bench.settle();
    const uploads = bench.fake.http.requests().filter((request) => request.method === "POST");
    expect(uploads.map((request) => request.path)).toEqual(["/api/artifacts?version=0.2.1&os=linux&arch=x86_64"]);
    expect(uploads[0]?.body).toBe(file);
  });

  it("f_9_config_machines_switch_offers_matching_artifacts_asks_and_shows_the_daemon_code", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    const form = await bench.find("form[data-switch-form='workstation']");
    await bench.find("form[data-switch-form='workstation'] select option");
    const options = [...need<HTMLSelectElement>(form, "select[data-field='artifact']").options].map((option) => option.value);
    expect(options).toEqual(["a".repeat(64)]);
    expect(need<HTMLButtonElement>(need(bench.container, "form[data-switch-form='linux-builder']"), "button[data-switch-version]").disabled).toBe(true);
    act(() => {
      fireEvent.submit(form);
    });
    expect(bench.writes()).toEqual([]);
    act(() => {
      fireEvent.click(confirm(bench));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/clients/workstation/switch-version", body: { sha256: "a".repeat(64) } }]);
    const alert = need(form, "[role=alert]");
    expect(alert.getAttribute("data-code")).toBe("SWITCH_NOT_SUPERVISED");
    expect(alert.textContent).toContain("this daemon was not started by the launcher");
  });

  it("f_9_config_machines_narrow_table_keeps_the_four_columns_and_moves_capabilities_under_the_machine", async () => {
    const bench = await mountView(<ClientsSection tabId={TAB} />, routes());
    const row = await bench.find("tr[data-client='workstation']");
    const table = need(bench.container, "table[aria-label='机器']");
    const heads = (): (string | null)[] => [...table.querySelectorAll("thead th")].map((th) => th.textContent);
    expect(heads()).toEqual(["机器", "在线", "系统与版本", "能力位", ""]);
    expect(row.querySelectorAll("[data-capability]")).toHaveLength(2);

    bench.step(() => bench.fake.media.set(CONFIG_NARROW_QUERY, true));
    expect(heads()).toEqual(["机器", "在线", "系统与版本", ""]);
    expect(need(bench.container, "tr[data-client='workstation']").children).toHaveLength(4);
    expect(need(bench.container, "tr[data-client='workstation'] button[data-write='clients.remove']")).not.toBeNull();
    const below = need(bench.container, "tr[data-client-harnesses='workstation'] td");
    expect(below.getAttribute("colspan")).toBe("4");
    expect([...below.querySelectorAll("[data-capabilities] [data-capability]")].map((chip) => chip.getAttribute("data-capability"))).toEqual(["jobs", "pty"]);
  });
});
