import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { ChatBlock } from "../../../src/domain/model.ts";
import { Shell } from "../../../src/shell/Shell.tsx";
import { createRegistry } from "../../../src/ui/contributions.ts";
import { OUTPUT_KEPT, lastLine, latestRun, runState, shortcutsByMachine } from "../../../src/views/shortcuts/derive.ts";
import { area as shortcutsArea } from "../../../src/views/shortcuts/index.ts";
import { ShortcutsPanel } from "../../../src/views/shortcuts/ShortcutsPanel.tsx";
import { mountView } from "../desk.tsx";
import { clientOf, sessionOf } from "../fixtures.ts";

const shortcut = (name: string, project: string) => ({ name, project, argv: ["node", "-e", "1"], timeout_s: 30 });

const project = (name: string, client: string) => ({
  name,
  kind: "repo",
  client,
  remote: null,
  branch: "main",
  meta: null,
  archived: false,
  main_locked: false,
  checkout: { state: "ok", client },
});

const routes = () => ({
  "GET /api/shortcuts": { items: [shortcut("hello", "main"), shortcut("build", "tools"), shortcut("lint", "main")] },
  "GET /api/projects": { items: [project("main", "workstation"), project("tools", "linux-builder")] },
  "GET /api/clients": { items: [clientOf("workstation"), clientOf("linux-builder", { online: false, state: "offline" })] },
  "POST /api/shortcuts/hello/run": { session_id: "s_7-1" },
});

const block = (seq: number, kind: ChatBlock["kind"], content: ChatBlock["content"]): ChatBlock => ({
  seq,
  turn_id: "turn-1",
  context_epoch: 0,
  kind,
  origin_kind: null,
  summary: `block ${seq}`,
  content,
  at: 5_000 + seq,
});

describe("f_9_shortcuts", () => {
  it("f_9_shortcuts_group_by_machine_and_derive_the_latest_run", () => {
    const groups = shortcutsByMachine(
      routes()["GET /api/shortcuts"].items,
      routes()["GET /api/projects"].items,
      routes()["GET /api/clients"].items,
    );
    expect(groups.map((group) => [group.client, group.connected, group.shortcuts.map((item) => item.name)])).toEqual([
      ["workstation", true, ["hello", "lint"]],
      ["linux-builder", false, ["build"]],
    ]);
    expect(() => shortcutsByMachine([shortcut("x", "nowhere")], [], [])).toThrow(/nowhere/);

    const older = sessionOf({ id: "s_1-1", role: "shortcut:hello", created_at: 1_000 });
    const newer = sessionOf({ id: "s_2-1", role: "shortcut:hello", created_at: 2_000 });
    expect(latestRun([older, newer, sessionOf({ id: "s_3-1", role: "shortcut:lint", created_at: 3_000 })], "hello")?.id).toBe("s_2-1");
    expect(latestRun([older], "lint")).toBeNull();

    expect(runState(null, [])).toEqual({ kind: "never" });
    expect(runState(sessionOf({ status: "running", created_at: 2_000 }), [])).toEqual({ kind: "running", at: 2_000 });
    expect(runState(sessionOf({ status: "ready" }), [block(1, "assistant_message", { text: "one\ntwo\n\n" })])).toEqual({
      kind: "done",
      at: 5_001,
      output: "one\ntwo\n\n",
    });
    expect(
      runState(sessionOf({ status: "failed" }), [block(2, "system_info", { exit_code: 2, output_tail: "boom\r\n", message: "exited" })]),
    ).toEqual({ kind: "exit", code: 2, at: 5_002, output: "boom\r\n" });
    expect(
      runState(sessionOf({ status: "failed", error: "SHORTCUT_TIMEOUT: 30 s" }), [block(3, "system_info", { message: "timed out" })]),
    ).toEqual({ kind: "failed", error: "SHORTCUT_TIMEOUT: 30 s", at: 5_003, output: "" });
    const long = runState(sessionOf({ status: "ready" }), [block(4, "assistant_message", "x".repeat(OUTPUT_KEPT + 5))]);
    expect(long.kind === "done" ? long.output.length : 0).toBe(OUTPUT_KEPT);

    expect(lastLine("one\ntwo\r\n\n  \n")).toBe("two");
    expect(lastLine("")).toBe("");
  });

  it("f_9_shortcuts_run_in_place_without_leaving_the_desk", async () => {
    const bench = await mountView(<ShortcutsPanel />, routes());
    const run = await bench.find<HTMLButtonElement>("[data-shortcut='hello'] button[data-write='shortcuts.run']");
    const hosts = [...bench.container.querySelectorAll("[data-shortcut-host]")].map((host) => host.getAttribute("data-shortcut-host"));
    expect(hosts).toEqual(["workstation", "linux-builder"]);
    expect(bench.container.querySelector("[data-shortcut='hello']")?.getAttribute("data-run-state")).toBe("never");
    expect(bench.container.querySelector<HTMLButtonElement>("[data-shortcut='build'] button[data-run]")?.disabled).toBe(true);
    const hash = bench.fake.hash.read();
    act(() => {
      fireEvent.click(run);
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/shortcuts/hello/run", body: null }]);
    expect(bench.fake.hash.read()).toBe(hash);
  });

  it("f_9_shortcuts_panel_is_absent_on_the_readonly_plane_and_never_requested", async () => {
    const readonly = await mountView(<Shell registry={createRegistry([shortcutsArea])} />, routes(), "readonly");
    await readonly.find("[data-region='right']");
    expect(readonly.container.querySelector("[data-right-panel='shortcuts']")).toBeNull();
    expect(readonly.fake.http.paths().filter((path) => path.startsWith("/api/shortcuts"))).toEqual([]);
    const control = await mountView(<Shell registry={createRegistry([shortcutsArea])} />, routes(), "control");
    await control.find("[data-right-panel='shortcuts'] [data-shortcut='hello']");
    expect(control.fake.http.paths()).toContain("/api/shortcuts");
  });
});
