import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient, QueryObserverResult } from "@tanstack/query-core";
import type { z } from "zod";
import type { DeskClient, OutputOf } from "./desk-client.ts";
import { ContractError, DeskError, issuesOf } from "./errors.ts";
import type { ReadStore } from "./live.ts";
import type { Platform } from "./ports.ts";
import type { DeskQueries } from "./queries.ts";
import { StateKey, StateNamespace, StatePut } from "./routes.ts";

export type JsonValue = z.output<typeof StatePut.body>["value"];

export interface DeskStateHandle<T extends JsonValue> {
  readonly namespace: string;
  readonly object: string;
  readonly key: string;
  readonly schema: z.ZodType<T>;
  readonly initial: T;
}

export type DeskStateValue<T> =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: unknown }
  | { readonly status: "ready"; readonly value: T; readonly version: number };

export type DeskStateSaved<T> =
  | { readonly ok: true; readonly version: number }
  | { readonly ok: false; readonly conflict: { readonly value: T; readonly version: number } };

export interface DeskState {
  readonly store: <T extends JsonValue>(handle: DeskStateHandle<T>) => ReadStore<DeskStateValue<T>>;
  readonly save: <T extends JsonValue>(handle: DeskStateHandle<T>, value: T, ifVersion: number) => Promise<DeskStateSaved<T>>;
}

export interface DeskStateFailure {
  readonly states: readonly string[];
  readonly error: unknown;
}

export const defineDeskState = <T extends JsonValue>(handle: DeskStateHandle<T>): DeskStateHandle<T> =>
  Object.freeze({ ...handle });

interface Address {
  readonly namespace: string;
  readonly object: string;
  readonly key: string;
}

const address = (handle: Address): string => `${handle.namespace}/${handle.object}/${handle.key}`;

const constant = <T>(value: T): ReadStore<T> => Object.freeze({ subscribe: () => () => undefined, getState: () => value });

export const createDeskState = (
  platform: Pick<Platform, "log">,
  desk: DeskClient,
  queryClient: QueryClient,
  queries: DeskQueries,
): DeskState => {
  const stores = new Map<string, ReadStore<DeskStateValue<JsonValue>>>();

  const parse = <T extends JsonValue>(handle: DeskStateHandle<T>, value: JsonValue): T => {
    const parsed = handle.schema.safeParse(value);
    if (!parsed.success) {
      const error = new ContractError(`DeskState ${address(handle)}`, issuesOf(parsed.error));
      platform.log("error", "desk_state.contract_violation", { state: address(handle), issues: error.issues });
      throw error;
    }
    return parsed.data;
  };

  const toValue = <T extends JsonValue>(
    handle: DeskStateHandle<T>,
    result: QueryObserverResult<OutputOf<typeof StateNamespace>>,
  ): DeskStateValue<T> => {
    if (result.status === "pending") {
      return { status: "loading" };
    }
    if (result.status === "error") {
      return { status: "error", error: result.error };
    }
    const entry = result.data.entries.find((item) => item.object === handle.object && item.key === handle.key);
    if (entry === undefined) {
      return { status: "ready", value: handle.initial, version: 0 };
    }
    try {
      return { status: "ready", value: parse(handle, entry.value), version: entry.version };
    } catch (error) {
      return { status: "error", error };
    }
  };

  const observe = <T extends JsonValue>(handle: DeskStateHandle<T>): ReadStore<DeskStateValue<T>> => {
    const observer = new QueryObserver(
      queryClient,
      queries.options(StateNamespace, {
        params: { namespace: handle.namespace },
        query: { objects: handle.object },
        body: null,
      }),
    );
    let last: { readonly result: unknown; readonly value: DeskStateValue<T> } | null = null;
    return Object.freeze({
      subscribe: (listener: () => void) => observer.subscribe(() => listener()),
      getState: () => {
        const result = observer.getCurrentResult();
        if (last?.result !== result) {
          last = { result, value: toValue(handle, result) };
        }
        return last.value;
      },
    });
  };

  const store = <T extends JsonValue>(handle: DeskStateHandle<T>): ReadStore<DeskStateValue<T>> => {
    const id = address(handle);
    const known = stores.get(id);
    if (known !== undefined) {
      return known as ReadStore<DeskStateValue<T>>;
    }
    const created =
      desk.accessMode === "readonly"
        ? constant<DeskStateValue<T>>({ status: "ready", value: handle.initial, version: 0 })
        : observe(handle);
    stores.set(id, created);
    return created;
  };

  const save = async <T extends JsonValue>(
    handle: DeskStateHandle<T>,
    value: T,
    ifVersion: number,
  ): Promise<DeskStateSaved<T>> => {
    const params = { namespace: handle.namespace, object: handle.object, key: handle.key };
    const checked = handle.schema.safeParse(value);
    if (!checked.success) {
      throw new TypeError(`DeskState ${address(handle)}: ${checked.error.message}`);
    }
    try {
      const written = await desk.call(StatePut, { params, query: {}, body: { value: checked.data, if_version: ifVersion } });
      return { ok: true, version: written.version };
    } catch (error) {
      if (!(error instanceof DeskError && error.status === 409 && error.code === "STATE_CONFLICT")) {
        throw error;
      }
    }
    const current = await desk.call(StateKey, { params, query: {}, body: null });
    return {
      ok: false,
      conflict: { value: current.value === null ? handle.initial : parse(handle, current.value), version: current.version },
    };
  };

  return Object.freeze({ store, save });
};

export const deskStateFailures = (
  deskState: DeskState,
  handles: readonly DeskStateHandle<JsonValue>[],
): ReadStore<readonly DeskStateFailure[]> => {
  const watched = handles.map((handle) => ({ state: address(handle), store: deskState.store(handle) }));
  let last: { readonly values: readonly DeskStateValue<JsonValue>[]; readonly failures: readonly DeskStateFailure[] } | null = null;
  const collect = (): readonly DeskStateFailure[] =>
    watched.reduce<readonly DeskStateFailure[]>((failures, { state, store }) => {
      const value = store.getState();
      if (value.status !== "error") {
        return failures;
      }
      const same = failures.findIndex((failure) => failure.error === value.error);
      return same === -1
        ? [...failures, { states: [state], error: value.error }]
        : failures.map((failure, index) => (index === same ? { ...failure, states: [...failure.states, state] } : failure));
    }, []);
  return Object.freeze({
    subscribe: (listener: () => void) => {
      const offs = watched.map(({ store }) => store.subscribe(listener));
      return () => {
        for (const off of offs) {
          off();
        }
      };
    },
    getState: () => {
      const values = watched.map(({ store }) => store.getState());
      if (last === null || values.some((value, index) => value !== last?.values[index])) {
        last = { values, failures: collect() };
      }
      return last.failures;
    },
  });
};
