import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { ConfigTab } from "../../../src/views/config/ConfigTab.tsx";
import { configGroups } from "../../../src/views/config/layout.ts";
import { mountView } from "../desk.tsx";
import type { ViewBench } from "../desk.tsx";

const CATALOG = Object.freeze({
  main_project: "main",
  main_client: "workstation",
  commits: { main: "abc123" },
  roles: [{ ref: "tools/step", permissions: [], executor: "script", tier: null, binding: null }],
  workflows: [
    {
      ref: "tools/script-flow",
      role_class: "worker",
      graph: "execute",
      closing_mode: "none",
      budget_exempt: true,
      chain: [{ node: "run", role: "tools/step", rollback_to: null, max_rounds: null }],
    },
  ],
  goals: [
    {
      ref: "tools/two-step",
      input_schema: { type: "object" },
      nodes: [
        { id: "n1", workflow: "tools/script-flow", depends_on: [] },
        { id: "n2", workflow: "tools/script-flow", depends_on: ["n1"] },
      ],
    },
  ],
  intents: {},
  harnesses: [{ name: "claude", default_mode: null, capacity: null }],
  ui: [],
});

const DOC_PAGES: Readonly<Record<string, unknown>> = Object.freeze({
  "0": { name: "official/docs/worker.md", bytes: 30, since: 0, content: "# Worker\n\nfirst ", next_since: 16 },
  "16": { name: "official/docs/worker.md", bytes: 30, since: 16, content: "and **second** page", next_since: null },
});

const ROUTES = Object.freeze({
  "GET /api/main-repo": { name: "main", client: "workstation", remote: null, snapshot: null, rejected: null },
  "GET /api/catalog": CATALOG,
  "GET /api/projects": {
    items: [
      {
        name: "main",
        kind: "main",
        client: "workstation",
        remote: null,
        branch: "main",
        meta: null,
        archived: false,
        main_locked: true,
        checkout: { state: "ok", client: "workstation" },
      },
    ],
  },
  "GET /api/docs": (url: URL) =>
    url.searchParams.has("name")
      ? DOC_PAGES[url.searchParams.get("since") ?? "0"]
      : { items: [{ name: "official/docs/worker.md", bytes: 30 }], next_since: null },
  "GET /api/ui/plugins": { plugins: [], shell_build: null },
  "GET /api/cfg/harness-bindings": { items: [] },
  "GET /api/cfg/resource-capacity": { items: [] },
  "GET /api/cfg/plugin-envelopes": { items: [] },
  "GET /api/artifacts": { items: [] },
});

const navOf = (bench: ViewBench): (string | null)[][] =>
  [...bench.container.querySelectorAll("[data-config-group]")].map((group) => [
    group.getAttribute("data-config-group"),
    ...[...group.querySelectorAll("[data-config-nav]")].map((item) => item.getAttribute("data-config-nav")),
  ]);

const sections = (bench: ViewBench): (string | null)[] =>
  [...bench.container.querySelectorAll("[data-config-section]")].map((section) => section.getAttribute("data-config-section"));

describe("f_9_config_tab", () => {
  it("f_9_config_directory_groups_sections_by_where_they_are_kept", () => {
    expect(configGroups(true).map((group) => [group.id, ...group.sections])).toEqual([
      ["prefs", "preferences"],
      ["desk", "clients", "main-repo", "catalog", "cfg", "models"],
      ["records", "docs", "plugins"],
    ]);
    expect(configGroups(false).map((group) => [group.id, ...group.sections])).toEqual([
      ["desk", "clients", "main-repo", "catalog"],
      ["records", "docs", "plugins"],
    ]);
  });

  it("f_9_config_tab_control_lists_every_section", async () => {
    const bench = await mountView(<ConfigTab tabId='["config"]' />, ROUTES);
    await bench.find("[data-catalog-goal='tools/two-step']");
    expect(sections(bench)).toEqual(["preferences", "clients", "main-repo", "catalog", "cfg", "models", "docs", "plugins"]);
    expect(navOf(bench)).toEqual([
      ["prefs", "preferences"],
      ["desk", "clients", "main-repo", "catalog", "cfg", "models"],
      ["records", "docs", "plugins"],
    ]);
    expect(bench.container.querySelector("nav")?.getAttribute("aria-label")).toBe("设置的各部分");
    expect(bench.container.querySelector("[data-catalog-workflow='tools/script-flow']")).not.toBeNull();
    expect(bench.container.querySelector("[data-project='main'] [data-checkout='ok']")).not.toBeNull();
    expect(bench.container.querySelectorAll("[data-write]").length).toBeGreaterThan(0);
  });

  it("f_9_config_tab_readonly_has_the_readonly_sections_and_no_state_cfg_or_artifact_requests", async () => {
    const bench = await mountView(<ConfigTab tabId='["config"]' />, ROUTES, "readonly");
    await bench.find("[data-catalog-goal='tools/two-step']");
    await bench.find("[data-main-repo='main']");
    expect(sections(bench)).toEqual(["clients", "main-repo", "catalog", "docs", "plugins"]);
    expect(navOf(bench)).toEqual([
      ["desk", "clients", "main-repo", "catalog"],
      ["records", "docs", "plugins"],
    ]);
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
    const touched = bench.fake.http
      .paths()
      .filter((path) => path.startsWith("/api/state") || path.startsWith("/api/cfg") || path.startsWith("/api/artifacts"));
    expect(touched).toEqual([]);
  });

  it("f_9_config_docs_read_every_page_before_rendering", async () => {
    const bench = await mountView(<ConfigTab tabId='["config"]' />, ROUTES, "readonly");
    const doc = await bench.find<HTMLButtonElement>("button[data-doc='official/docs/worker.md']");
    act(() => {
      fireEvent.click(doc);
    });
    const body = await bench.find("[data-doc-body='official/docs/worker.md']");
    expect(body.textContent).toContain("first and");
    expect(body.textContent).toContain("second");
    const reads = bench.fake.http.paths().filter((path) => path.startsWith("/api/docs?name="));
    expect(reads.slice(-2)).toEqual(["/api/docs?name=official%2Fdocs%2Fworker.md&since=0", "/api/docs?name=official%2Fdocs%2Fworker.md&since=16"]);
    expect(new Set(reads).size).toBe(2);
  });
});
