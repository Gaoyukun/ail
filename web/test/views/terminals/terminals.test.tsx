import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ContractError } from "../../../src/domain/errors.ts";
import type { TerminalState } from "../../../src/domain/terminal.ts";
import { shellsFor, terminalsByMachine } from "../../../src/views/terminals/derive.ts";
import { area as terminalsArea } from "../../../src/views/terminals/index.ts";
import { TerminalsPanel } from "../../../src/views/terminals/TerminalsPanel.tsx";
import { ConsoleHead, TerminalTab } from "../../../src/views/terminals/TerminalTab.tsx";
import { renderShell } from "../../support/shell.tsx";
import { Reply, mountView } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";
import { clientOf, terminalOf } from "./fixtures.ts";

const TAB = "right:terminals";

const SAVED = Object.freeze({ version: 1, updated_us: 1 });

const inPage = async <T extends Element>(bench: ViewBench, selector: string): Promise<T> => {
  const body = bench.container.ownerDocument.body;
  for (let round = 0; round < 20; round += 1) {
    const found = body.querySelector<T>(selector);
    if (found !== null) {
      return found;
    }
    await bench.settle();
  }
  throw new Error(`nothing matches ${selector} on the page`);
};

const press = async (bench: ViewBench, element: Element): Promise<void> => {
  act(() => {
    fireEvent.click(element);
  });
  await bench.settle();
};

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const clients = () => ({
  items: [
    clientOf("linux-builder"),
    clientOf("workstation", { is_main: true, os: "windows", home: "C:/Users/user" }),
    clientOf("no-pty", { capabilities: ["git"] }),
    clientOf("gone", { online: false, state: "offline" }),
  ],
});

const state = (status: TerminalState["status"], extra: Partial<TerminalState> = {}): TerminalState => ({
  status,
  skipped: false,
  violation: null,
  ...extra,
});

const listing = Object.freeze({ content: [{ type: "text", text: "src/\nREADME.md\n" }], is_error: false });

describe("f_9_terminals", () => {
  it("f_9_terminals_group_open_terminals_by_machine", async () => {
    const online = clients().items;
    const terminals = [terminalOf("pty_1"), terminalOf("pty_2", { client: "gone" }), terminalOf("pty_3", { attached: true })];
    expect(terminalsByMachine(online, terminals).map((group) => [group.client, group.terminals.map((item) => item.id)])).toEqual([
      ["linux-builder", []],
      ["workstation", ["pty_1", "pty_3"]],
      ["gone", ["pty_2"]],
    ]);
    expect(shellsFor({ os: "windows" })).toEqual(["powershell", "bash"]);
    expect(shellsFor({ os: "linux" })).toEqual(["bash", "powershell"]);

    const bench = await mountView(<TerminalsPanel tabId={TAB} />, {
      "GET /api/clients": clients(),
      "GET /api/terminals": { items: terminals },
      "POST /api/tools/call": listing,
    });
    await bench.find("[data-machine-terminals='workstation'] [data-terminal='pty_3']");
    const groups = [...bench.container.querySelectorAll("[data-machine-terminals]")].map((group) => group.getAttribute("data-machine-terminals"));
    expect(groups).toEqual(["linux-builder", "workstation", "gone"]);
    const builder = need(bench.container, "[data-machine-terminals='linux-builder']");
    expect(builder.getAttribute("aria-label")).toBe("linux-builder 上开着的终端");
    expect(builder.querySelector("[data-terminal]")).toBeNull();
    expect(need(bench.container, "[data-terminal='pty_3']").getAttribute("data-attached")).toBe("true");

    await press(bench, need(bench.container, "button[data-open-terminal='pty_1']"));
    expect(bench.fake.hash.writes().at(-1)).toBe("#view=terminal&terminal_id=pty_1");
    await press(bench, need(bench.container, "button[data-open-terminal='pty_3']"));
    expect(bench.fake.hash.writes().at(-1)).toBe("#view=terminal&terminal_id=pty_1");
    await press(bench, await inPage(bench, "[role='dialog'] button[data-variant='primary']"));
    expect(bench.fake.hash.writes().at(-1)).toBe("#view=terminal&terminal_id=pty_3");
  });

  it("f_9_terminals_new_picks_machine_folder_then_shell", async () => {
    const bench = await mountView(<TerminalsPanel tabId={TAB} />, {
      "GET /api/clients": clients(),
      "GET /api/terminals": { items: [] },
      "POST /api/tools/call": listing,
      "POST /api/terminals": terminalOf("pty_new", { client: "linux-builder", cwd: "/home/user" }),
      "PUT /api/state/shell/global/recent_folders": SAVED,
    });
    const workstation = await bench.find("[data-new-terminal] [data-machine='workstation']");
    expect([...bench.container.querySelectorAll("[data-new-terminal] [data-machine]")].map((item) => item.getAttribute("data-machine"))).toEqual([
      "linux-builder",
      "workstation",
      "gone",
    ]);
    expect(bench.container.querySelector("[data-new-terminal] [data-machine][data-chosen='true']")).toBeNull();
    expect(bench.container.querySelector("[data-new-terminal] [data-shell]")).toBeNull();
    await press(bench, workstation);
    expect(workstation.getAttribute("data-chosen")).toBe("true");
    expect([...bench.container.querySelectorAll("[data-new-terminal] [data-shell]")].map((item) => item.getAttribute("data-shell"))).toEqual([
      "powershell",
      "bash",
    ]);
    await press(bench, need(bench.container, "[data-new-terminal] [data-machine='linux-builder']"));
    const bash = await bench.find<HTMLButtonElement>("[data-new-terminal] button[data-shell='bash']:not([disabled])");
    expect([...bench.container.querySelectorAll("[data-new-terminal] [data-shell]")].map((item) => item.getAttribute("data-shell"))).toEqual([
      "bash",
      "powershell",
    ]);
    await press(bench, bash);
    expect(bench.writes().filter((sent) => sent.path === "/api/terminals")).toEqual([
      { method: "POST", path: "/api/terminals", body: { client: "linux-builder", shell: "bash", cwd: "/home/user", cols: 80, rows: 24 } },
    ]);
    expect(bench.fake.hash.writes().at(-1)).toBe("#view=terminal&terminal_id=pty_new");
  });

  it("f_9_terminals_end_in_the_list_sends_delete", async () => {
    const bench = await mountView(<TerminalsPanel tabId={TAB} />, {
      "GET /api/terminals": { items: [terminalOf("pty_1", { attached: true })] },
      "DELETE /api/terminals/pty_1": new Reply(204, null),
    });
    await press(bench, await bench.find("button[data-close-terminal='pty_1']"));
    expect(bench.writes().filter((sent) => sent.method === "DELETE")).toEqual([{ method: "DELETE", path: "/api/terminals/pty_1", body: null }]);
    expect(bench.container.querySelector("[role='alert']")).toBeNull();
  });

  it("f_9_terminal_head_shows_state_search_size_and_end", async () => {
    const pressed: string[] = [];
    const searched: string[] = [];
    const finder = {
      find: (query: string, backwards: boolean): boolean => {
        searched.push(`${query}:${backwards ? "up" : "down"}`);
        return query === "ok";
      },
    };
    const cases: readonly TerminalState[] = [
      state({ kind: "connecting" }),
      state({ kind: "replaying" }),
      state({ kind: "live" }, { skipped: true }),
      state({ kind: "replaced" }),
      state({ kind: "exited", code: 3 }),
      state({ kind: "error", code: "TERMINAL_FAILED", message: "workstation went offline" }),
      state({ kind: "closed" }, { violation: new ContractError("/api/terminals/pty_1/io exited", [{ path: "code", message: "missing" }]) }),
    ];
    const bench = await mountView(
      <>
        {cases.map((item) => (
          <div key={item.status.kind} data-case={item.status.kind}>
            <ConsoleHead
              terminalId="pty_1"
              state={item}
              finder={finder}
              size={{ cols: 120, rows: 30 }}
              onReconnect={() => pressed.push(item.status.kind)}
            />
          </div>
        ))}
      </>,
      {
        "GET /api/terminals": { items: [terminalOf("pty_1", { shell: "powershell", cwd: "C:/Users/user/src" })] },
        "DELETE /api/terminals/pty_1": new Reply(204, null),
      },
    );
    await bench.find("[data-case='live'] h2");
    const caseOf = (kind: string): Element => need(bench.container, `[data-case='${kind}']`);
    await bench.settle();
    expect(need(caseOf("live"), "h2").textContent).toBe("PowerShell");
    expect(caseOf("live").textContent).toContain("workstation · C:/Users/user/src · pty_1");
    expect(need(caseOf("live"), "[data-terminal-status]").getAttribute("data-tone")).toBe("ok");
    expect(caseOf("live").querySelector("[data-terminal-skipped]")).not.toBeNull();
    expect(need(caseOf("exited"), "[role='status']").textContent).toBe("shell 退出了，退出码 3");
    expect(need(caseOf("error"), "[role='alert']").textContent).toContain("TERMINAL_FAILED: workstation went offline");
    expect(need(caseOf("closed"), "[role='alert']").textContent).toContain("CONTRACT_VIOLATION");
    expect(need(caseOf("live"), "[data-terminal-size]").getAttribute("data-terminal-size")).toBe("120 × 30");
    const withReconnect = cases.map((item) => item.status.kind).filter((kind) => caseOf(kind).querySelector("button[data-reconnect]") !== null);
    expect(withReconnect).toEqual(["replaced", "exited", "error", "closed"]);
    for (const kind of withReconnect) {
      await press(bench, need(caseOf(kind), "button[data-reconnect]"));
    }
    expect(pressed).toEqual(withReconnect);

    const find = need<HTMLInputElement>(caseOf("live"), "input[data-terminal-find]");
    act(() => {
      fireEvent.change(find, { target: { value: "nothing" } });
    });
    act(() => {
      fireEvent.keyDown(find, { key: "Enter" });
    });
    expect(caseOf("live").querySelector("[data-terminal-not-found]")).not.toBeNull();
    act(() => {
      fireEvent.change(find, { target: { value: "ok" } });
    });
    act(() => {
      fireEvent.keyDown(find, { key: "Enter", shiftKey: true });
    });
    expect(caseOf("live").querySelector("[data-terminal-not-found]")).toBeNull();
    expect(searched).toEqual(["nothing:down", "ok:up"]);

    const end = need<HTMLButtonElement>(caseOf("live"), "button[data-end-terminal='pty_1']");
    await press(bench, end);
    expect(bench.writes()).toEqual([{ method: "DELETE", path: "/api/terminals/pty_1", body: null }]);
    expect(end.disabled).toBe(true);
  });

  it("f_9_terminals_readonly_has_no_panel_and_the_tab_shows_only_the_notice", async () => {
    expect(renderShell({ accessMode: "control", areas: [terminalsArea] }).container.querySelector("[data-right-tab='terminals']")).not.toBeNull();
    expect(renderShell({ accessMode: "readonly", areas: [terminalsArea] }).container.querySelector("[data-right-tab='terminals']")).toBeNull();
    const bench = await mountView(<TerminalTab tabId="tab-1" target={{ view: "terminal", terminal_id: "pty_1" }} />, {}, "readonly");
    const notice = await bench.find("[data-terminal-readonly]");
    expect(notice.getAttribute("role")).toBe("alert");
    expect(notice.textContent).toBe("只读面不提供终端");
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
    expect(bench.fake.http.paths().filter((path) => path.startsWith("/api/terminals"))).toEqual([]);
    expect(bench.fake.sockets.all().map((socket) => socket.path)).toEqual(["/api/live"]);
  });
});
