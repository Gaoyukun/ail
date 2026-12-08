import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient } from "@tanstack/query-core";
import type { ComponentType } from "react";
import { createStore } from "zustand/vanilla";
import type { OutputOf } from "../domain/desk-client.ts";
import type { ReadStore } from "../domain/live.ts";
import type { Platform } from "../domain/ports.ts";
import type { DeskQueries } from "../domain/queries.ts";
import { UiPlugins } from "../domain/routes.ts";

export type PluginPorts = Pick<Platform, "importModule" | "document">;

export type ListedPlugin = OutputOf<typeof UiPlugins>["plugins"][number];

export type PluginListing =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: unknown }
  | { readonly status: "ready"; readonly plugins: readonly ListedPlugin[]; readonly shellBuild: string | null };

export type PluginStage = "manifest" | "compatibility" | "import" | "contract" | "register" | "render";

export type PluginCode =
  | "PLUGIN_MANIFEST_INVALID"
  | "PLUGIN_HOST_API_INCOMPATIBLE"
  | "PLUGIN_IMPORT_FAILED"
  | "PLUGIN_CONTRACT_MISMATCH"
  | "PLUGIN_REGISTER_THREW"
  | "PLUGIN_RENDER_CRASH";

export interface PluginDiagnostic {
  readonly pluginId: string;
  readonly build: string;
  readonly stage: PluginStage;
  readonly code: PluginCode;
  readonly message: string;
  readonly surface: string | null;
}

export interface PluginText {
  readonly zh: string;
  readonly en: string;
}

export type ThemeLayout = "skin" | "world" | "custom";

export type SlotPlace = "left.section" | "right.panel";

export interface PluginView {
  readonly id: string;
  readonly title: PluginText;
  readonly Component: ComponentType;
}

export interface PluginSlot {
  readonly id: string;
  readonly slot: SlotPlace;
  readonly title: PluginText;
  readonly Component: ComponentType;
}

export interface PluginTheme {
  readonly id: string;
  readonly label: PluginText;
  readonly layout: ThemeLayout;
  readonly stylesheet: string;
  readonly Root: ComponentType | null;
}

export interface MountedPlugin {
  readonly id: string;
  readonly name: string;
  readonly version: string;
  readonly build: string;
  readonly baseUrl: string;
  readonly source: ListedPlugin["source"];
  readonly storedAt: number;
  readonly styles: readonly string[];
  readonly views: readonly PluginView[];
  readonly slots: readonly PluginSlot[];
  readonly themes: readonly PluginTheme[];
}

export interface PluginsState {
  readonly listing: PluginListing;
  readonly mounted: Readonly<Record<string, MountedPlugin>>;
  readonly failures: Readonly<Record<string, PluginDiagnostic>>;
  readonly crashes: readonly PluginDiagnostic[];
}

export interface PluginCrash {
  readonly pluginId: string;
  readonly surface: string;
  readonly message: string;
}

export interface PluginsStore extends ReadStore<PluginsState> {
  readonly listed: (listing: PluginListing) => void;
  readonly mount: (plugin: MountedPlugin) => void;
  readonly fail: (diagnostic: PluginDiagnostic) => void;
  readonly remove: (pluginId: string) => void;
  readonly crash: (crash: PluginCrash) => void;
}

const without = <T>(record: Readonly<Record<string, T>>, key: string): Readonly<Record<string, T>> =>
  Object.fromEntries(Object.entries(record).filter(([name]) => name !== key));

export const createPluginsStore = (): PluginsStore => {
  const store = createStore<PluginsState>(() => ({
    listing: { status: "loading" },
    mounted: {},
    failures: {},
    crashes: [],
  }));

  const keepCrashes = (state: PluginsState, pluginId: string, build: string | null): readonly PluginDiagnostic[] =>
    state.crashes.filter((crash) => crash.pluginId !== pluginId || crash.build === build);

  return Object.freeze({
    subscribe: store.subscribe,
    getState: store.getState,
    listed: (listing: PluginListing) => {
      store.setState({ listing });
    },
    mount: (plugin: MountedPlugin) => {
      const state = store.getState();
      store.setState({
        mounted: { ...state.mounted, [plugin.id]: plugin },
        failures: without(state.failures, plugin.id),
        crashes: keepCrashes(state, plugin.id, plugin.build),
      });
    },
    fail: (diagnostic: PluginDiagnostic) => {
      const state = store.getState();
      store.setState({
        mounted: without(state.mounted, diagnostic.pluginId),
        failures: { ...state.failures, [diagnostic.pluginId]: diagnostic },
        crashes: keepCrashes(state, diagnostic.pluginId, null),
      });
    },
    remove: (pluginId: string) => {
      const state = store.getState();
      store.setState({
        mounted: without(state.mounted, pluginId),
        failures: without(state.failures, pluginId),
        crashes: keepCrashes(state, pluginId, null),
      });
    },
    crash: ({ pluginId, surface, message }: PluginCrash) => {
      const state = store.getState();
      const build = state.mounted[pluginId]?.build ?? "";
      const known = state.crashes.some(
        (item) => item.pluginId === pluginId && item.build === build && item.surface === surface && item.message === message,
      );
      if (!known) {
        const diagnostic: PluginDiagnostic = { pluginId, build, stage: "render", code: "PLUGIN_RENDER_CRASH", message, surface };
        store.setState({ crashes: [...state.crashes, diagnostic] });
      }
    },
  });
};

export const diagnosticsOf = (state: PluginsState): readonly PluginDiagnostic[] => [
  ...Object.values(state.failures),
  ...state.crashes,
];

export type ThemeResolution =
  | { readonly kind: "default" }
  | { readonly kind: "active"; readonly preference: string; readonly plugin: MountedPlugin; readonly theme: PluginTheme }
  | {
      readonly kind: "unavailable";
      readonly preference: string;
      readonly reason: "not_listed" | "loading" | "failed" | "not_declared";
      readonly diagnostic: PluginDiagnostic | null;
    };

export const DEFAULT_THEME = "default";

export const resolveTheme = (preference: string, state: PluginsState): ThemeResolution => {
  if (preference === DEFAULT_THEME) {
    return { kind: "default" };
  }
  const [pluginId = "", themeId = ""] = preference.split("/");
  const plugin = state.mounted[pluginId];
  const theme = plugin?.themes.find((item) => item.id === themeId);
  if (plugin !== undefined && theme !== undefined) {
    return { kind: "active", preference, plugin, theme };
  }
  const failure = state.failures[pluginId];
  if (failure !== undefined) {
    return { kind: "unavailable", preference, reason: "failed", diagnostic: failure };
  }
  if (plugin !== undefined) {
    return { kind: "unavailable", preference, reason: "not_declared", diagnostic: null };
  }
  const pending =
    state.listing.status === "loading" ||
    (state.listing.status === "ready" && state.listing.plugins.some((item) => item.id === pluginId));
  return { kind: "unavailable", preference, reason: pending ? "loading" : "not_listed", diagnostic: null };
};

export const createPluginListing = (queryClient: QueryClient, queries: DeskQueries): ReadStore<PluginListing> => {
  const observer = new QueryObserver(queryClient, queries.options(UiPlugins, { params: {}, query: {}, body: null }));
  let last: { readonly result: unknown; readonly listing: PluginListing } | null = null;
  return Object.freeze({
    subscribe: (listener: () => void) => observer.subscribe(() => listener()),
    getState: () => {
      const result = observer.getCurrentResult();
      if (last?.result !== result) {
        const listing: PluginListing =
          result.status === "pending"
            ? { status: "loading" }
            : result.status === "error"
              ? { status: "error", error: result.error }
              : { status: "ready", plugins: result.data.plugins, shellBuild: result.data.shell_build };
        last = { result, listing };
      }
      return last.listing;
    },
  });
};
