import type { ComponentType } from "react";
import type { ShellTheme } from "../runtime/layout.ts";
import { resolveTheme } from "../runtime/plugins.ts";
import type { ListedPlugin, MountedPlugin, PluginListing, PluginPorts } from "../runtime/plugins.ts";
import type { DeskRuntime } from "../runtime/runtime.ts";
import { loadPlugin } from "./load.ts";
import type { LoadFailure, Registered } from "./load.ts";
import type { Manifest } from "./manifest.ts";
import { themeRoot } from "./mount.tsx";

type StylesheetHandle = ReturnType<PluginPorts["document"]["insertStylesheet"]>;

export interface PluginHost {
  readonly start: () => void;
  readonly stop: () => void;
}

const SKIN: ShellTheme = Object.freeze({ layout: "skin" });

const sameShellTheme = (a: ShellTheme, b: ShellTheme): boolean =>
  a.layout === "skin" || b.layout === "skin"
    ? a.layout === b.layout
    : a.layout === b.layout && a.id === b.id && a.Root === b.Root;

const pick = (components: Readonly<Record<string, ComponentType>>, what: string, id: string): ComponentType => {
  const component = components[id];
  if (component === undefined) {
    throw new Error(`the registration has no ${what} ${id} although it matched the manifest`);
  }
  return component;
};

const describe = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const createPluginHost = (runtime: DeskRuntime, ports: PluginPorts): PluginHost => {
  const { plugins, pluginListing, layout, theme, log } = runtime;
  const listed = new Map<string, ListedPlugin>();
  const loading = new Map<string, string>();
  const styles = new Map<string, readonly StylesheetHandle[]>();
  const detach: (() => void)[] = [];
  let themeSheet: { readonly href: string; readonly handle: StylesheetHandle } | null = null;

  const swapStyles = (pluginId: string, hrefs: readonly string[]): void => {
    const before = themeSheet?.handle ?? null;
    const inserted = hrefs.map((href) => ports.document.insertStylesheet(href, { "data-ail-plugin": pluginId }, before));
    for (const handle of styles.get(pluginId) ?? []) {
      handle.remove();
    }
    if (inserted.length === 0) {
      styles.delete(pluginId);
    } else {
      styles.set(pluginId, inserted);
    }
  };

  const mountBuild = (item: ListedPlugin, manifest: Manifest, registered: Registered): void => {
    const url = (path: string): string => `${item.base_url}${path}`;
    const plugin: MountedPlugin = Object.freeze({
      id: item.id,
      name: manifest.name,
      version: manifest.version,
      build: item.build,
      baseUrl: item.base_url,
      source: item.source,
      storedAt: item.stored_at,
      styles: manifest.styles.map(url),
      views: manifest.contributes.views.map((view) => ({
        id: view.id,
        title: view.title,
        Component: pick(registered.views, "view", view.id),
      })),
      slots: manifest.contributes.shellSlots.map((slot) => ({
        id: slot.id,
        slot: slot.slot,
        title: slot.title,
        Component: pick(registered.shellSlots, "shell slot", slot.id),
      })),
      themes: manifest.contributes.themes.map((declared) => ({
        id: declared.id,
        label: declared.label,
        layout: declared.layout,
        stylesheet: url(declared.stylesheet),
        Root:
          declared.layout === "skin" ? null : themeRoot(item.id, declared.id, pick(registered.roots, "theme Root", declared.id)),
      })),
    });
    swapStyles(item.id, plugin.styles);
    plugins.mount(plugin);
    log("info", "plugin.mounted", { plugin: item.id, build: item.build });
  };

  const failBuild = (item: ListedPlugin, failure: LoadFailure): void => {
    swapStyles(item.id, []);
    plugins.fail({ pluginId: item.id, build: item.build, ...failure, surface: null });
    log(failure.stage === "compatibility" ? "info" : "warn", "plugin.load_failed", {
      plugin: item.id,
      build: item.build,
      stage: failure.stage,
      code: failure.code,
      message: failure.message,
    });
  };

  const unload = (pluginId: string): void => {
    loading.delete(pluginId);
    swapStyles(pluginId, []);
    plugins.remove(pluginId);
    log("info", "plugin.removed", { plugin: pluginId });
  };

  const run = async (item: ListedPlugin): Promise<void> => {
    const outcome = await loadPlugin(item, ports);
    if (listed.get(item.id)?.build !== item.build || loading.get(item.id) !== item.build) {
      return;
    }
    loading.delete(item.id);
    if (outcome.ok) {
      mountBuild(item, outcome.manifest, outcome.registered);
    } else {
      failBuild(item, outcome.failure);
    }
  };

  const reconcile = (listing: PluginListing): void => {
    plugins.listed(listing);
    if (listing.status === "error") {
      log("warn", "plugin.listing_failed", { error: describe(listing.error) });
      return;
    }
    if (listing.status !== "ready") {
      return;
    }
    const next = new Map(listing.plugins.map((item) => [item.id, item]));
    const state = plugins.getState();
    const known = new Set([...listed.keys(), ...loading.keys(), ...Object.keys(state.mounted), ...Object.keys(state.failures)]);
    listed.clear();
    for (const [id, item] of next) {
      listed.set(id, item);
    }
    for (const id of known) {
      if (!next.has(id)) {
        unload(id);
      }
    }
    for (const item of listing.plugins) {
      const current = plugins.getState();
      const settled = current.mounted[item.id]?.build ?? current.failures[item.id]?.build;
      if (settled === item.build) {
        loading.delete(item.id);
      } else if (loading.get(item.id) !== item.build) {
        loading.set(item.id, item.build);
        run(item).catch((error: unknown) => {
          log("error", "plugin.host_failed", { plugin: item.id, build: item.build, error: describe(error) });
        });
      }
    }
  };

  const applyTheme = (): void => {
    const resolution = resolveTheme(theme.getState(), plugins.getState());
    const active = resolution.kind === "active" ? resolution : null;
    const href = active?.theme.stylesheet ?? null;
    if (href !== (themeSheet?.href ?? null)) {
      const inserted =
        active === null
          ? null
          : {
              href: active.theme.stylesheet,
              handle: ports.document.insertStylesheet(
                active.theme.stylesheet,
                { "data-ail-plugin": active.plugin.id, "data-ail-theme": active.theme.id },
                null,
              ),
            };
      themeSheet?.handle.remove();
      themeSheet = inserted;
    }
    const next: ShellTheme =
      active === null || active.theme.layout === "skin" || active.theme.Root === null
        ? SKIN
        : { layout: active.theme.layout, id: `${active.plugin.id}/${active.theme.id}`, Root: active.theme.Root };
    if (!sameShellTheme(layout.store.getState().theme, next)) {
      layout.setTheme(next);
    }
  };

  const onListing = (): void => {
    reconcile(pluginListing.getState());
  };

  return Object.freeze({
    start: () => {
      detach.push(plugins.subscribe(applyTheme), theme.subscribe(applyTheme), pluginListing.subscribe(onListing));
      onListing();
      applyTheme();
    },
    stop: () => {
      for (const off of detach.splice(0)) {
        off();
      }
      for (const id of [...styles.keys()]) {
        swapStyles(id, []);
      }
      themeSheet?.handle.remove();
      themeSheet = null;
    },
  });
};
