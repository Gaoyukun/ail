import { use, useMemo, useSyncExternalStore } from "react";
import type { AccessMode, InteractionWindow, Viewport, WorldSnapshot } from "../domain/model.ts";
import { PluginMountContext, useSdkHost } from "./host.ts";
import type { HostStore } from "./host.ts";
import type { Commands, PluginStateValue, SchemaLike } from "./types.ts";

const STATE_KEY = /^[A-Za-z0-9._:-]{1,128}$/;

const selected = <S, T>(store: HostStore<S>, selector: (state: S) => T): (() => T) => {
  let last: { readonly state: S; readonly value: T } | null = null;
  return () => {
    const state = store.getState();
    if (last === null || !Object.is(last.state, state)) {
      last = { state, value: selector(state) };
    }
    return last.value;
  };
};

const useSelected = <S, T>(store: HostStore<S>, selector: (state: S) => T): T => {
  const snapshot = useMemo(() => selected(store, selector), [store, selector]);
  return useSyncExternalStore(store.subscribe, snapshot);
};

export function useWorld<T>(selector: (world: WorldSnapshot) => T): T {
  return useSelected(useSdkHost().world, selector);
}

export function useInteractions<T>(selector: (window: InteractionWindow) => T): T {
  return useSelected(useSdkHost().interactions, selector);
}

export function useCommands(): Commands {
  return useSdkHost().commands;
}

export function useAccessMode(): AccessMode {
  return useSdkHost().accessMode;
}

export function useViewport(): Viewport {
  const { viewport } = useSdkHost();
  return useSyncExternalStore(viewport.subscribe, viewport.getState);
}

const mountedPlugin = (pluginId: string | null): string => {
  if (pluginId === null) {
    throw new Error("usePluginState is called outside a plugin mount point (a plugin view, slot or theme Root)");
  }
  return pluginId;
};

const checkKey = (key: unknown): string => {
  if (typeof key !== "string" || !STATE_KEY.test(key) || key === "." || key === "..") {
    throw new TypeError(
      `usePluginState key ${JSON.stringify(key)} must be 1-128 ASCII letters, digits, ".", "_", ":" or "-" and not "." or ".."`,
    );
  }
  return key;
};

export function usePluginState<T>(key: string, schema: SchemaLike<T>, initial: T): PluginStateValue<T> {
  const pluginId = mountedPlugin(use(PluginMountContext));
  const access = useSdkHost().pluginState(pluginId, checkKey(key));
  return useSyncExternalStore(access.subscribe, () => access.read(schema, initial));
}
