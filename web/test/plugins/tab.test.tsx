import type { ComponentType } from "react";
import { describe, expect, it } from "vitest";
import type { ViewTarget } from "../../src/domain/model.ts";
import { manifestOf } from "../support/manifest.ts";
import type { ManifestSpec } from "../support/manifest.ts";
import { BUILD, NEW_BUILD, pluginBench, pluginTab } from "../support/plugins.tsx";
import type { PluginBuild } from "../support/plugins.tsx";

const ID = "demo";
const MAIN: ViewTarget = Object.freeze({ view: "plugin", plugin_id: ID, view_id: "main" });

const labelled = (text: string): ComponentType => {
  const Labelled = () => <p data-plugin-view={text}>{text}</p>;
  return Labelled;
};

const Boom = (): never => {
  throw new Error("the stats slot exploded");
};

const moduleOf = (build: string, spec: ManifestSpec, components: Readonly<Record<string, ComponentType>>) => ({
  register: () => ({
    views: Object.fromEntries((spec.views ?? ["main"]).map((view) => [view, labelled(`${view}@${build}`)])),
    shellSlots: Object.fromEntries((spec.slots ?? []).map((slot) => [slot.id, components[slot.id] ?? labelled(`slot ${slot.id}`)])),
  }),
});

const working = (build: string, spec: ManifestSpec = {}, components: Readonly<Record<string, ComponentType>> = {}): PluginBuild => ({
  id: ID,
  build,
  manifest: manifestOf(ID, spec),
  load: () => moduleOf(build, spec, components),
});

const broken = (build: string): PluginBuild => ({ id: ID, build, manifest: manifestOf(ID) });

describe("x_4_plugin_tab", () => {
  it("x_4_plugin_tab_not_listed_shows_an_alert_then_renders_once_installed", async () => {
    const bench = await pluginBench({ plugins: [] });
    bench.open(MAIN);
    const alert = bench.tab(MAIN)?.querySelector('[role=alert][data-code="not_listed"]');
    expect(alert?.textContent).toContain("未列出");
    expect(alert?.textContent).toContain(`${ID}/main`);
    await bench.setPlugins([working(BUILD)]);
    expect(bench.tab(MAIN)?.querySelector("[role=alert]")).toBeNull();
    expect(bench.tab(MAIN)?.querySelector("[data-plugin-view]")?.textContent).toBe(`main@${BUILD}`);
  });

  it("x_4_plugin_tab_shows_the_failure_stage_and_code_then_the_fixed_build", async () => {
    const bench = await pluginBench({ plugins: [broken(BUILD)] });
    bench.open(MAIN);
    const alert = bench.tab(MAIN)?.querySelector("[role=alert][data-plugin-unavailable]");
    expect(alert?.getAttribute("data-stage")).toBe("import");
    expect(alert?.getAttribute("data-code")).toBe("PLUGIN_IMPORT_FAILED");
    expect(alert?.textContent).toContain(`/plugins/${ID}/${BUILD}/entry.js`);
    await bench.setPlugins([working(NEW_BUILD)]);
    expect(bench.tab(MAIN)?.querySelector("[data-plugin-view]")?.textContent).toBe(`main@${NEW_BUILD}`);
  });

  it("x_4_plugin_tab_waits_with_a_status_while_the_build_loads", async () => {
    const gate = Promise.withResolvers<void>();
    const slow: PluginBuild = { ...working(BUILD), load: () => gate.promise.then(() => moduleOf(BUILD, {}, {})) };
    const bench = await pluginBench({ plugins: [slow] });
    bench.open(MAIN);
    expect(bench.tab(MAIN)?.querySelector('[role=status][data-stage="loading"]')).not.toBeNull();
    gate.resolve();
    await bench.settle();
    expect(bench.tab(MAIN)?.querySelector("[data-plugin-view]")?.textContent).toBe(`main@${BUILD}`);
  });

  it("x_4_plugin_tab_for_an_undeclared_view_of_a_loaded_plugin_is_not_listed", async () => {
    const bench = await pluginBench({ plugins: [working(BUILD)] });
    const other = pluginTab(ID, "missing");
    bench.open(other);
    expect(bench.tab(other)?.querySelector('[role=alert][data-code="not_listed"]')).not.toBeNull();
  });
});

describe("x_4_plugin_slots", () => {
  it("x_4_plugin_slots_mount_in_their_regions_and_crash_alone", async () => {
    const spec: ManifestSpec = {
      slots: [
        { id: "stats", slot: "right.panel" },
        { id: "nav", slot: "left.section" },
      ],
    };
    const bench = await pluginBench({ plugins: [working(BUILD, spec, { stats: Boom })], ui: "shell" });
    const page = bench.container.ownerDocument;
    const nav = page.querySelector(`[data-region="left"] [data-plugin-slot="${ID}/nav"]`);
    expect(nav?.textContent).toContain("slot nav");
    const stats = page.querySelector(`[data-region="right"] [data-right-panel="${ID}/stats"]`);
    const crash = stats?.querySelector(`[role=alert][data-plugin-crash="${ID}"]`);
    expect(crash?.getAttribute("data-surface")).toBe("slot:stats");
    expect(crash?.textContent).toContain("the stats slot exploded");
    expect(nav?.querySelector("[role=alert]")).toBeNull();
    expect(bench.runtime.plugins.getState().crashes).toMatchObject([
      { pluginId: ID, build: BUILD, stage: "render", code: "PLUGIN_RENDER_CRASH", surface: "slot:stats" },
    ]);
  });
});
