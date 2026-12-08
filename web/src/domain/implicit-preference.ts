import type { DeskState, DeskStateHandle, JsonValue } from "./desk-state.ts";
import type { ReadStore } from "./live.ts";
import type { Platform } from "./ports.ts";

export interface ImplicitPreference<T extends JsonValue> extends ReadStore<T> {
  readonly handle: DeskStateHandle<T>;
  readonly set: (value: T) => void;
  readonly commit: (value: T) => void;
}

interface Local<T> {
  readonly value: T;
  readonly until: number;
}

export const createImplicitPreference = <T extends JsonValue>(
  platform: Pick<Platform, "log">,
  deskState: DeskState,
  handle: DeskStateHandle<T>,
  readonly: boolean,
): ImplicitPreference<T> => {
  const address = `${handle.namespace}/${handle.object}/${handle.key}`;
  const server = deskState.store(handle);
  const listeners = new Set<() => void>();
  let local: Local<T> | null = null;
  let written = 0;
  let chain: Promise<void> = Promise.resolve();

  const notify = (): void => {
    for (const listener of [...listeners]) {
      listener();
    }
  };

  const getState = (): T => {
    const current = server.getState();
    const version = current.status === "ready" ? current.version : -1;
    if (local !== null && version < local.until) {
      return local.value;
    }
    return current.status === "ready" ? current.value : handle.initial;
  };

  const set = (value: T): void => {
    local = { value, until: Number.POSITIVE_INFINITY };
    notify();
  };

  const loaded = async (): Promise<void> => {
    let off = (): void => undefined;
    await new Promise<void>((resolve) => {
      off = server.subscribe(() => {
        if (server.getState().status !== "loading") {
          resolve();
        }
      });
      if (server.getState().status !== "loading") {
        resolve();
      }
    });
    off();
  };

  const write = async (value: T): Promise<void> => {
    await loaded();
    const current = server.getState();
    if (current.status !== "ready") {
      platform.log("warn", "desk_state.write_skipped", { state: address, status: current.status });
      return;
    }
    const saved = await deskState.save(handle, value, Math.max(current.version, written));
    if (saved.ok) {
      written = saved.version;
      if (local?.value === value) {
        local = { value, until: saved.version };
      }
    } else {
      platform.log("warn", "desk_state.conflict", { state: address, version: saved.conflict.version });
      written = saved.conflict.version;
      if (local?.value === value) {
        local = { value: saved.conflict.value, until: saved.conflict.version };
      }
    }
    notify();
  };

  const commit = (value: T): void => {
    set(value);
    if (readonly) {
      return;
    }
    chain = chain
      .then(() => write(value))
      .catch((error: unknown) => {
        platform.log("error", "desk_state.write_failed", { state: address, error: String(error) });
      });
  };

  return Object.freeze({
    handle,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      const off = server.subscribe(listener);
      return () => {
        listeners.delete(listener);
        off();
      };
    },
    getState,
    set,
    commit,
  });
};
