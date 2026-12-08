import type { DeskState, DeskStateValue, JsonValue } from "../domain/desk-state.ts";
import { ContractError, DeskError, NoRouteError } from "../domain/errors.ts";
import type { ReadStore } from "../domain/live.ts";
import type { AccessMode, InteractionWindow, Navigation, Viewport, WorldSnapshot } from "../domain/model.ts";
import type { Platform } from "../domain/ports.ts";
import { pluginStateHandle } from "../domain/preferences.ts";
import type { HostStore, PluginStateAccess, RenderCrash, SdkHost } from "../sdk/host.ts";
import type { PluginStateSaved, PluginStateValue, SchemaLike, SdkError, WriteCommands } from "../sdk/types.ts";
import type { PluginsStore } from "./plugins.ts";

const NO_WRITES: WriteCommands = Object.freeze({});

const LOADING = Object.freeze({ status: "loading" } as const);

export class PluginStateError extends Error implements SdkError {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "PluginStateError";
    this.code = code;
  }
}

const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

export const sdkErrorOf = (error: unknown): SdkError => {
  if (error instanceof PluginStateError || error instanceof DeskError) {
    return Object.freeze({ code: error.code, message: error.message });
  }
  if (error instanceof ContractError) {
    return Object.freeze({ code: "CONTRACT_VIOLATION", message: error.message });
  }
  if (error instanceof NoRouteError) {
    return Object.freeze({ code: "NO_ROUTE", message: error.message });
  }
  return Object.freeze({ code: "NETWORK", message: messageOf(error) });
};

const rejection = (error: unknown): PluginStateError => {
  const { code, message } = sdkErrorOf(error);
  return new PluginStateError(code, message);
};

interface Cached {
  readonly raw: unknown;
  readonly initial: unknown;
  readonly value: unknown;
}

const cachedRead = (
  subscribe: (listener: () => void) => () => void,
  raw: () => unknown,
  compute: <T>(schema: SchemaLike<T>, initial: T) => PluginStateValue<T>,
): PluginStateAccess => {
  const cache = new WeakMap<object, Cached>();
  const read = <T>(schema: SchemaLike<T>, initial: T): PluginStateValue<T> => {
    const current = raw();
    const hit = cache.get(schema);
    if (hit !== undefined && hit.raw === current && Object.is(hit.initial, initial)) {
      return hit.value as PluginStateValue<T>;
    }
    const value = compute(schema, initial);
    cache.set(schema, { raw: current, initial, value });
    return value;
  };
  return Object.freeze({ subscribe, read });
};

interface PluginStateDeps {
  readonly accessMode: AccessMode;
  readonly deskState: DeskState;
  readonly log: Platform["log"];
}

const readonlyAccess = (): PluginStateAccess =>
  cachedRead(
    () => () => undefined,
    () => null,
    (_schema, initial) => Object.freeze({ status: "ready", value: initial, save: null }),
  );

const controlAccess = ({ deskState, log }: PluginStateDeps, pluginId: string, key: string): PluginStateAccess => {
  const handle = pluginStateHandle(pluginId, key);
  const address = `${handle.namespace}/${handle.object}/${handle.key}`;
  const store: ReadStore<DeskStateValue<JsonValue>> = deskState.store(handle);

  const checked = <T>(schema: SchemaLike<T>, value: unknown): T => {
    try {
      return schema.parse(value);
    } catch (error) {
      throw new PluginStateError("CONTRACT_VIOLATION", messageOf(error));
    }
  };

  const stored = <T>(schema: SchemaLike<T>, initial: T, version: number, value: JsonValue): T => {
    if (version === 0) {
      return initial;
    }
    try {
      return checked(schema, value);
    } catch (error) {
      log("error", "desk.contract_violation", { state: address, message: messageOf(error) });
      throw error;
    }
  };

  const saver =
    <T>(schema: SchemaLike<T>, initial: T, version: number) =>
    async (next: T): Promise<PluginStateSaved<T>> => {
      const json = handle.schema.safeParse(checked(schema, next));
      if (!json.success) {
        throw new PluginStateError("CONTRACT_VIOLATION", `the value for ${address} is not JSON: ${json.error.message}`);
      }
      const saved = await deskState.save(handle, json.data, version).catch((error: unknown) => {
        throw rejection(error);
      });
      if (saved.ok) {
        return Object.freeze({ ok: true });
      }
      return Object.freeze({ ok: false, conflict: stored(schema, initial, saved.conflict.version, saved.conflict.value) });
    };

  const compute = <T>(schema: SchemaLike<T>, initial: T): PluginStateValue<T> => {
    const raw = store.getState();
    if (raw.status === "loading") {
      return LOADING;
    }
    if (raw.status === "error") {
      return Object.freeze({ status: "error", error: sdkErrorOf(raw.error) });
    }
    try {
      const value = stored(schema, initial, raw.version, raw.value);
      return Object.freeze({ status: "ready", value, save: saver(schema, initial, raw.version) });
    } catch (error) {
      return Object.freeze({ status: "error", error: sdkErrorOf(error) });
    }
  };

  return cachedRead(store.subscribe, store.getState, compute);
};

export interface SdkHostDeps extends PluginStateDeps {
  readonly world: ReadStore<WorldSnapshot>;
  readonly interactions: ReadStore<InteractionWindow>;
  readonly navigation: Navigation;
  readonly narrow: ReadStore<boolean>;
  readonly plugins: PluginsStore;
}

export const createSdkHost = (deps: SdkHostDeps): SdkHost => {
  const { accessMode, world, interactions, navigation, narrow, plugins, log } = deps;
  const accesses = new Map<string, PluginStateAccess>();

  const pluginState = (pluginId: string, key: string): PluginStateAccess => {
    const id = JSON.stringify([pluginId, key]);
    const known = accesses.get(id);
    if (known !== undefined) {
      return known;
    }
    const created = accessMode === "readonly" ? readonlyAccess() : controlAccess(deps, pluginId, key);
    accesses.set(id, created);
    return created;
  };

  const viewport: HostStore<Viewport> = Object.freeze({
    subscribe: narrow.subscribe,
    getState: () => (narrow.getState() ? "narrow" : "desktop"),
  });

  const reportCrash = (crash: RenderCrash): void => {
    plugins.crash(crash);
    log("error", "plugin.render_crash", { plugin: crash.pluginId, surface: crash.surface, message: crash.message });
  };

  return Object.freeze({
    accessMode,
    world,
    interactions,
    commands: Object.freeze({ navigation, write: NO_WRITES }),
    viewport,
    pluginState,
    reportCrash,
  });
};
