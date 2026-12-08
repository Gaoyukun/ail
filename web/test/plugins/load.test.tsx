import { CenterRegion, HOST_API_VERSION, usePluginState } from "@ail/ui-sdk";
import type { PluginStateValue } from "@ail/ui-sdk";
import type { ComponentType } from "react";
import * as ReactDom from "react-dom";
import { describe, expect, it } from "vitest";
import { z } from "zod";
import type { ViewTarget } from "../../src/domain/model.ts";
import { diagnosticsOf } from "../../src/runtime/plugins.ts";
import * as ShellSdk from "../../src/sdk/index.ts";
import { readContract } from "../support/contracts.ts";
import { manifestOf } from "../support/manifest.ts";
import type { ThemeSpec } from "../support/manifest.ts";
import { BUILD, NEW_BUILD, pluginBench, pluginTab } from "../support/plugins.tsx";
import type { PluginBench, PluginBuild } from "../support/plugins.tsx";
import * as Identity from "./fixtures/identity.tsx";

const ID = "demo";
const OTHER = "other";

const Stage = z.enum(["manifest", "compatibility", "import", "contract", "register", "render"]);

const Sheets = z.strictObject({
  plugin_stylesheets: z.array(z.string()).optional(),
  theme_stylesheets: z.array(z.string()).optional(),
  theme_is_last_in_head: z.boolean().optional(),
  layout: z.literal("official").optional(),
  open_tab_renders: z.enum(["old_build", "new_build"]).optional(),
});

const PluginSpec = z.strictObject({
  hostApiVersion: z.string().optional(),
  manifest_extra_field: z.string().optional(),
  entry_status: z.number().int().optional(),
  entry_throws: z.boolean().optional(),
  exports: z.record(z.string(), z.unknown()).optional(),
  declares_views: z.array(z.string()).optional(),
  registers_views: z.array(z.string()).optional(),
  declares_themes: z
    .array(z.strictObject({ id: z.string(), layout: z.enum(["skin", "world", "custom"]), stylesheet: z.string().optional() }))
    .optional(),
  registers_themes: z.record(z.string(), z.unknown()).optional(),
  register_throws: z.boolean().optional(),
  view_render_throws: z.boolean().optional(),
  checks_identity_of: z.array(z.enum(["react", "react-dom", "@ail/ui-sdk"])).optional(),
  styles: z.array(z.string()).optional(),
  root_renders: z.array(z.literal("CenterRegion")).optional(),
  reads_plugin_state: z.strictObject({ key: z.string(), initial: z.json() }).optional(),
});

type Spec = z.output<typeof PluginSpec>;

const LoadCase = z.strictObject({
  id: z.string(),
  plugin: PluginSpec,
  host_api_version: z.string().optional(),
  access_mode: z.enum(["control", "readonly"]).optional(),
  action: z
    .strictObject({
      open_view: z.string().optional(),
      select_theme: z.union([z.string(), z.array(z.string())]).optional(),
      changed_ui_with_new_build: z.union([z.literal(true), z.strictObject({ entry_status: z.number().int() })]).optional(),
      changed_ui_removes_plugin: z.literal(true).optional(),
    })
    .optional(),
  expect: z.strictObject({
    diagnostic: z.strictObject({ stage: Stage, code: z.string(), build: z.string().optional() }).optional(),
    requests: z.array(z.string()).optional(),
    others_loaded: z.boolean().optional(),
    loaded: z.boolean().optional(),
    region_alert: z.strictObject({ plugin: z.string(), code: z.string() }).optional(),
    shell_interactive_after: z.boolean().optional(),
    other_tabs_intact: z.boolean().optional(),
    same_module_as_shell: z.boolean().optional(),
    via: z.literal("import_map").optional(),
    plugin_stylesheets: z.array(z.string()).optional(),
    theme_stylesheets: z.array(z.string()).optional(),
    theme_reason_shown: z.boolean().optional(),
    before_action: Sheets.optional(),
    after_action: Sheets.optional(),
    dom_ops: z.array(z.string()).optional(),
    while_new_build_loading: Sheets.optional(),
    after: Sheets.optional(),
    dom_ops_after_load: z.array(z.string()).optional(),
    open_tab_alert: z.string().optional(),
    layout: z.literal("official").optional(),
    regions_reachable_by_keyboard: z.boolean().optional(),
    requests_to_state: z.number().int().optional(),
    plugin_state: z.strictObject({ status: z.literal("ready"), value: z.json(), save: z.null() }).optional(),
  }),
});

type Case = z.output<typeof LoadCase>;

const Contract = z.object({ load_cases: z.array(LoadCase) });

const shellSide = async (): Promise<Readonly<Record<string, unknown>>> => ({
  react: await import("react"),
  "react-dom": ReactDom,
  "@ail/ui-sdk": ShellSdk,
});

const fill = (text: string): string => text.replaceAll("<id>", ID).replaceAll("<新构建号>", NEW_BUILD).replaceAll("<构建号>", BUILD);

const expandOp = (op: string): string => {
  const [sign = "", path = ""] = op.split(" ");
  const filled = fill(path);
  if (filled.startsWith("/")) {
    return `${sign} ${filled}`;
  }
  return `${sign} /plugins/${ID}/${filled.includes("/") ? filled : `${BUILD}/${filled}`}`;
};

interface Probe {
  readonly shared: Readonly<Record<string, unknown>>[];
  readonly pluginState: PluginStateValue<unknown>[];
}

const viewFor = (build: string, viewId: string, spec: Spec, probe: Probe): ComponentType => {
  const PluginView = () => {
    if (spec.view_render_throws === true) {
      throw new Error(`${ID} view ${viewId} exploded while rendering`);
    }
    return (
      <p data-plugin-view={viewId} data-build={build}>
        {`${viewId} ${build}`}
      </p>
    );
  };
  const reads = spec.reads_plugin_state;
  if (reads === undefined) {
    return PluginView;
  }
  const StateView = () => {
    const state = usePluginState(reads.key, { parse: (value: unknown) => value }, reads.initial);
    probe.pluginState.push(state);
    return <p data-plugin-view={viewId} data-build={build} data-state={state.status} />;
  };
  return StateView;
};

const rootFor = (spec: Spec): ComponentType => {
  const mounts = (spec.root_renders ?? []).map((region, at) => `${region}#${String(at + 1)}`);
  const Root = () => (
    <div data-theme-root={ID}>
      {mounts.map((mount) => (
        <CenterRegion key={mount} />
      ))}
    </div>
  );
  return Root;
};

const registration = (build: string, spec: Spec, probe: Probe): Readonly<Record<string, unknown>> => {
  const declaredViews = spec.declares_views ?? ["main"];
  const views = Object.fromEntries((spec.registers_views ?? declaredViews).map((view) => [view, viewFor(build, view, spec, probe)]));
  const roots = (spec.declares_themes ?? []).filter((theme) => theme.layout !== "skin");
  const themes = spec.registers_themes ?? Object.fromEntries(roots.map((theme) => [theme.id, { Root: rootFor(spec) }]));
  return { views, themes };
};

const loaderFor = (build: string, spec: Spec, probe: Probe, gate: Promise<void> | null): (() => unknown) | undefined => {
  if (spec.entry_status !== undefined) {
    return undefined;
  }
  const settle = async (module: unknown): Promise<unknown> => {
    await gate;
    return module;
  };
  if (spec.entry_throws === true) {
    return () =>
      settle(null).then(() => {
        throw new SyntaxError(`${ID} entry.js threw while evaluating`);
      });
  }
  if (spec.exports !== undefined) {
    return () => settle(spec.exports);
  }
  if (spec.checks_identity_of !== undefined) {
    return () =>
      settle(null).then(async () => {
        probe.shared.push(await Identity.shared());
        return Identity;
      });
  }
  return () =>
    settle({
      register: () => {
        if (spec.register_throws === true) {
          throw new Error(`${ID} register exploded`);
        }
        return registration(build, spec, probe);
      },
    });
};

const buildOf = (build: string, spec: Spec, probe: Probe, gate: Promise<void> | null = null): PluginBuild => {
  const themes: ThemeSpec[] = spec.declares_themes ?? [];
  const manifest = manifestOf(ID, {
    ...(spec.hostApiVersion === undefined ? {} : { hostApiVersion: spec.hostApiVersion }),
    ...(spec.styles === undefined ? {} : { styles: spec.styles }),
    ...(spec.declares_views === undefined ? {} : { views: spec.declares_views }),
    themes,
    ...(spec.manifest_extra_field === undefined ? {} : { extra: { [spec.manifest_extra_field]: "unexpected" } }),
  });
  return { id: ID, build, manifest, load: loaderFor(build, spec, probe, gate) };
};

const otherPlugin = (probe: Probe): PluginBuild => ({
  id: OTHER,
  build: BUILD,
  manifest: manifestOf(OTHER),
  load: () => ({ register: () => registration(BUILD, {}, probe) }),
});

interface Snapshot {
  readonly plugin_stylesheets: readonly string[];
  readonly theme_stylesheets: readonly string[];
  readonly theme_is_last_in_head: boolean;
  readonly layout: string;
  readonly open_tab_renders: string | null;
}

const MAIN: ViewTarget = Object.freeze({ view: "plugin", plugin_id: ID, view_id: "main" });

const snapshot = (bench: PluginBench): Snapshot => {
  const theme = bench.sheets(ID, "theme");
  const rendered = bench.tab(MAIN)?.querySelector("[data-plugin-view]")?.getAttribute("data-build") ?? null;
  return {
    plugin_stylesheets: bench.sheets(ID, "plugin"),
    theme_stylesheets: theme,
    theme_is_last_in_head: theme.length > 0 && bench.lastSheet()?.href === theme.at(-1),
    layout: bench.runtime.layout.store.getState().theme.layout === "skin" ? "official" : "theme",
    open_tab_renders: rendered === BUILD ? "old_build" : rendered === NEW_BUILD ? "new_build" : rendered,
  };
};

const expectSnapshot = (actual: Snapshot, wanted: z.output<typeof Sheets>): void => {
  const picked = Object.fromEntries(Object.keys(wanted).map((key) => [key, actual[key as keyof Snapshot]]));
  const filled = Object.fromEntries(
    Object.entries(wanted).map(([key, value]) => [key, Array.isArray(value) ? value.map(fill) : value]),
  );
  expect(picked).toEqual(filled);
};

const pluginRequests = (bench: PluginBench, pluginId: string): string[] => {
  const prefix = `/plugins/${pluginId}/`;
  return [
    ...bench.fake.modules.imports(),
    ...bench.fake.document.sheetOps().flatMap((op) => (op.startsWith("+ ") ? [op.slice(2)] : [])),
    ...bench.fake.http.paths(),
  ].filter((path) => path.startsWith(prefix));
};

const configTab = (bench: PluginBench): HTMLElement | null => {
  bench.open({ view: "config" });
  return bench.tab({ view: "config" });
};

const pressAlt = (bench: PluginBench, digit: 1 | 2 | 3): void => {
  bench.step(() => {
    bench.fake.document.press({
      key: String(digit),
      code: `Digit${String(digit)}`,
      altKey: true,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      defaultPrevented: false,
      preventDefault: () => undefined,
    });
  });
};

const run = async (item: Case): Promise<void> => {
  if (item.host_api_version !== undefined) {
    expect(HOST_API_VERSION).toBe(item.host_api_version);
  }
  const spec = item.plugin;
  const wanted = item.expect;
  const probe: Probe = { shared: [], pluginState: [] };
  const others = wanted.others_loaded === undefined ? [] : [otherPlugin(probe)];
  const bench = await pluginBench({
    accessMode: item.access_mode ?? "control",
    plugins: [buildOf(BUILD, spec, probe), ...others],
    ui: spec.root_renders === undefined ? "tabs" : "shell",
  });
  if (spec.reads_plugin_state !== undefined || spec.checks_identity_of !== undefined) {
    bench.open(MAIN);
    await bench.settle();
  }
  const before = snapshot(bench);
  let during: Snapshot | null = null;
  let mark = 0;
  const action = item.action ?? {};
  for (const step of Object.keys(action)) {
    if (step === "open_view" && action.open_view !== undefined) {
      bench.open(pluginTab(ID, action.open_view));
      await bench.settle();
    }
    if (step === "select_theme" && action.select_theme !== undefined) {
      for (const choice of [action.select_theme].flat()) {
        await bench.writeState("shell/global/theme", fill(choice));
      }
    }
    if (step === "changed_ui_with_new_build" && action.changed_ui_with_new_build !== undefined) {
      const change = action.changed_ui_with_new_build;
      const gate = Promise.withResolvers<void>();
      const next = change === true ? spec : { ...spec, entry_status: change.entry_status };
      await bench.setPlugins([buildOf(NEW_BUILD, next, probe, gate.promise), ...others]);
      during = snapshot(bench);
      mark = bench.fake.document.sheetOps().length;
      gate.resolve();
      await bench.settle();
    }
    if (step === "changed_ui_removes_plugin" && action.changed_ui_removes_plugin === true) {
      await bench.setPlugins(others);
    }
  }
  const after = snapshot(bench);
  const state = bench.runtime.plugins.getState();

  if (wanted.diagnostic !== undefined) {
    const { stage, code, build } = wanted.diagnostic;
    const diagnostic = diagnosticsOf(state).find((entry) => entry.pluginId === ID);
    expect(diagnostic).toMatchObject({ stage, code, build: fill(build ?? "<构建号>") });
    expect(diagnostic?.message).not.toBe("");
    const row = configTab(bench)?.querySelector(
      `[role=alert] [data-plugin-diagnostic="${ID}"][data-stage="${stage}"][data-code="${code}"]`,
    );
    expect(row?.textContent).toContain(diagnostic?.message ?? "");
    if (stage !== "render") {
      expect(state.mounted[ID]).toBeUndefined();
    }
  }
  if (wanted.requests !== undefined) {
    expect(pluginRequests(bench, ID)).toEqual(wanted.requests.map(fill));
  }
  if (wanted.others_loaded !== undefined) {
    expect(state.mounted[OTHER] !== undefined).toBe(wanted.others_loaded);
    expect(configTab(bench)?.querySelector(`[data-plugin-row="${OTHER}"]`) !== null).toBe(wanted.others_loaded);
  }
  if (wanted.loaded !== undefined) {
    expect(state.mounted[ID] !== undefined).toBe(wanted.loaded);
  }
  if (wanted.region_alert !== undefined) {
    const { plugin, code } = wanted.region_alert;
    const alert = bench.container.ownerDocument.querySelector(`[role=alert][data-plugin-crash="${fill(plugin)}"]`);
    expect(alert?.getAttribute("data-code")).toBe(code);
    expect(alert?.getAttribute("data-stage")).toBe("render");
    expect(state.crashes.map((crash) => [crash.pluginId, crash.code])).toContainEqual([fill(plugin), code]);
  }
  if (wanted.shell_interactive_after === true) {
    bench.open({ view: "config" });
    expect(configTab(bench)?.querySelector(`[data-plugin-diagnostic="${ID}"][data-code="PLUGIN_RENDER_CRASH"]`)).not.toBeNull();
  }
  if (wanted.other_tabs_intact === true) {
    expect(configTab(bench)?.querySelector('[data-config-section="plugins"]')).not.toBeNull();
    expect(configTab(bench)?.querySelector("[data-plugin-crash]")).toBeNull();
  }
  if (wanted.same_module_as_shell === true) {
    expect(wanted.via).toBe("import_map");
    const [shared] = probe.shared;
    const shellModules = await shellSide();
    for (const name of spec.checks_identity_of ?? []) {
      const plugin = (shared?.[name] ?? {}) as Readonly<Record<string, unknown>>;
      const shell = (shellModules[name] ?? {}) as Readonly<Record<string, unknown>>;
      expect(Object.keys(plugin).sort()).toEqual(Object.keys(shell).sort());
      expect(Object.keys(shell).filter((key) => plugin[key] !== shell[key])).toEqual([]);
    }
    expect(bench.tab(MAIN)?.querySelector("[data-identity]")?.textContent).toBe("opened 0 control");
  }
  const top = {
    ...(wanted.plugin_stylesheets === undefined ? {} : { plugin_stylesheets: wanted.plugin_stylesheets }),
    ...(wanted.theme_stylesheets === undefined ? {} : { theme_stylesheets: wanted.theme_stylesheets }),
    ...(wanted.layout === undefined ? {} : { layout: wanted.layout }),
  };
  expectSnapshot(after, top);
  if (wanted.theme_reason_shown === true) {
    expect(configTab(bench)?.querySelector('[data-theme-resolution="unavailable"] [data-theme-reason]')).not.toBeNull();
  }
  if (wanted.before_action !== undefined) {
    expectSnapshot(before, wanted.before_action);
  }
  if (wanted.after_action !== undefined) {
    expectSnapshot(after, wanted.after_action);
  }
  if (wanted.dom_ops !== undefined) {
    expect(bench.fake.document.sheetOps()).toEqual(wanted.dom_ops.map(expandOp));
  }
  if (wanted.while_new_build_loading !== undefined) {
    expect(during).not.toBeNull();
    expectSnapshot(during ?? after, wanted.while_new_build_loading);
  }
  if (wanted.after !== undefined) {
    expectSnapshot(after, wanted.after);
  }
  if (wanted.dom_ops_after_load !== undefined) {
    expect(bench.fake.document.sheetOps().slice(mark)).toEqual(wanted.dom_ops_after_load.map(expandOp));
  }
  if (wanted.open_tab_alert !== undefined) {
    expect(bench.tab(MAIN)?.querySelector(`[role=alert][data-code="${wanted.open_tab_alert}"]`)).not.toBeNull();
  }
  if (wanted.regions_reachable_by_keyboard === true) {
    const page = bench.container.ownerDocument;
    for (const [digit, region] of [
      [1, "left"],
      [2, "center"],
      [3, "right"],
    ] as const) {
      pressAlt(bench, digit);
      const opened = page.querySelector(`[data-region="${region}"]`);
      expect(opened).not.toBeNull();
      expect(page.activeElement).toBe(opened);
    }
  }
  if (wanted.requests_to_state !== undefined) {
    expect(bench.fake.http.paths().filter((path) => path.startsWith("/api/state"))).toHaveLength(wanted.requests_to_state);
  }
  if (wanted.plugin_state !== undefined) {
    expect(probe.pluginState.at(-1)).toEqual(wanted.plugin_state);
  }
};

describe("contract_ui_load", () => {
  const contract = readContract("ui/cases.yaml", Contract);

  for (const item of contract.load_cases) {
    it(`contract_ui_load_${item.id}`, async () => {
      await run(item);
    });
  }
});
