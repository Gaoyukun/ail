import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import type { InputOf, OutputOf } from "../domain/desk-client.ts";
import type { DeskState, DeskStateHandle, DeskStateSaved, DeskStateValue, JsonValue } from "../domain/desk-state.ts";
import type { JobLogState } from "../domain/job-log.ts";
import type { ReadStore } from "../domain/live.ts";
import type { Platform } from "../domain/ports.ts";
import {
  ArchivedGoalsPreference,
  CHAT_TABS_MIN,
  COMPOSER_ITEMS,
  ChatTabsPreference,
  ClientAliasPreference,
  ComposerItemsPreference,
  FoldPreference,
  HarnessAliasPreference,
  LanguagePreference,
  MessageFoldPreference,
  ModelAliasPreference,
  ThemePreference,
  TimePreference,
  dateTokens,
  harnessEnabledPreference,
  rememberFolder,
  validDateFormat,
  validTimeZone,
} from "../domain/preferences.ts";
import type { NewestPaged, SeqPaged, SincePaged } from "../domain/queries.ts";
import {
  BINDING_SCOPES,
  GoalKind as GoalKindSchema,
  GoalState as GoalStateSchema,
  PERMISSIONS,
  READ_ROUTES,
  WorkflowState as WorkflowStateSchema,
} from "../domain/routes.ts";
import type { Catalog } from "../domain/routes.ts";
import { useRuntime, useStore } from "./react.tsx";

export type {
  Artifact,
  FaultKind,
  Goal,
  GoalDetail,
  GoalKind,
  GoalState,
  Graph,
  Job,
  ModuleEscalation,
  NodeSession,
  Project,
  ReportSummary,
  RoleClass,
  ScopeBudget,
  VersionSwitch,
  Workflow,
  WorkflowDetail,
  WorkflowEdge,
  WorkflowState,
  WorldSnapshot,
} from "../domain/model.ts";

export type { DeskStateHandle, DeskStateSaved, DeskStateValue, JobLogState, JsonValue };

export {
  ArchivedGoalsPreference,
  BINDING_SCOPES,
  CHAT_TABS_MIN,
  COMPOSER_ITEMS,
  ChatTabsPreference,
  ClientAliasPreference,
  ComposerItemsPreference,
  FoldPreference,
  HarnessAliasPreference,
  LanguagePreference,
  MessageFoldPreference,
  ModelAliasPreference,
  PERMISSIONS,
  ThemePreference,
  TimePreference,
  dateTokens,
  harnessEnabledPreference,
  rememberFolder,
  validDateFormat,
  validTimeZone,
};

export type CatalogData = OutputOf<typeof Catalog>;

export const GOAL_KINDS = GoalKindSchema.options;

export const GOAL_STATES = GoalStateSchema.options;

export const WORKFLOW_STATES = WorkflowStateSchema.options;

type ReadRoutes = typeof READ_ROUTES;

export type ReadName = keyof ReadRoutes;

export type ReadInput<N extends ReadName> = InputOf<ReadRoutes[N]>;

export type ReadOutput<N extends ReadName> = OutputOf<ReadRoutes[N]>;

export type ReadState<T> =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: unknown }
  | { readonly status: "ready"; readonly data: T };

export const useRead = <N extends ReadName>(name: N, input: ReadInput<N>): ReadState<ReadOutput<N>> => {
  const route: ReadRoutes[N] = READ_ROUTES[name];
  const result = useQuery(useRuntime().queries.options(route, input));
  if (result.status === "error") {
    return { status: "error", error: result.error };
  }
  return result.status === "success" ? { status: "ready", data: result.data } : { status: "loading" };
};

export const useRefetch = <N extends ReadName>(name: N): ((input: ReadInput<N>) => void) => {
  const { queries, queryClient } = useRuntime();
  const route: ReadRoutes[N] = READ_ROUTES[name];
  return (input) => {
    void queryClient.refetchQueries({ queryKey: queries.options(route, input).queryKey, exact: true });
  };
};

export type PageItem<N extends ReadName> = ReadOutput<N> extends { readonly items: readonly (infer I)[] } ? I : never;

export interface Pages<T> {
  readonly status: "loading" | "error" | "ready";
  readonly error: unknown;
  readonly items: readonly T[];
  readonly hasMore: boolean;
  readonly loadingMore: boolean;
  readonly loadMore: () => void;
}

interface InfiniteResult<P> {
  readonly status: "pending" | "error" | "success";
  readonly error: unknown;
  readonly data: { readonly pages: readonly P[] } | undefined;
  readonly hasNextPage: boolean;
  readonly isFetchingNextPage: boolean;
  readonly fetchNextPage: () => Promise<unknown>;
}

const pagesOf = <T, P extends { readonly items: readonly T[] }>(
  result: InfiniteResult<P>,
  order: (page: P) => readonly T[],
): Pages<T> => ({
  status: result.status === "success" ? "ready" : result.status === "error" ? "error" : "loading",
  error: result.error,
  items: (result.data?.pages ?? []).flatMap(order),
  hasMore: result.hasNextPage,
  loadingMore: result.isFetchingNextPage,
  loadMore: () => {
    void result.fetchNextPage();
  },
});

export type SeqName = { [N in ReadName]: ReadOutput<N> extends SeqPaged ? N : never }[ReadName];

export const useSeqPages = <N extends SeqName>(name: N, input: ReadInput<N>): Pages<PageItem<N>> => {
  const route: ReadRoutes[N] = READ_ROUTES[name];
  const result = useInfiniteQuery(useRuntime().queries.seqPages(route, input));
  return pagesOf(result as InfiniteResult<{ readonly items: readonly PageItem<N>[] }>, (page) => [...page.items].reverse());
};

export type NewestName = { [N in ReadName]: ReadOutput<N> extends NewestPaged ? N : never }[ReadName];

export const useNewestPages = <N extends NewestName>(name: N, input: ReadInput<N>): Pages<PageItem<N>> => {
  const route: ReadRoutes[N] = READ_ROUTES[name];
  const result = useInfiniteQuery(useRuntime().queries.newestPages(route, input));
  return pagesOf(result as InfiniteResult<{ readonly items: readonly PageItem<N>[] }>, (page) => page.items);
};

export type SinceName = { [N in ReadName]: ReadOutput<N> extends SincePaged ? N : never }[ReadName];

export const useAllPages = <N extends SinceName>(name: N, input: ReadInput<N>): ReadState<readonly ReadOutput<N>[]> => {
  const route: ReadRoutes[N] = READ_ROUTES[name];
  const result = useQuery(useRuntime().queries.allPages(route, input));
  if (result.status === "error") {
    return { status: "error", error: result.error };
  }
  return result.status === "success" ? { status: "ready", data: result.data } : { status: "loading" };
};

export const useWorldFailure = (key: string): unknown => useStore(useRuntime().world.failures)[key] ?? null;

export interface JobLogView {
  readonly state: JobLogState;
  readonly loadOlder: () => void;
}

export const useJobLog = (jobId: string): JobLogView => {
  const handle = useRuntime().openJobLog(jobId);
  return { state: useStore(handle.store), loadOlder: handle.loadOlder };
};

export const useSaveDeskState = (): (<T extends JsonValue>(
  handle: DeskStateHandle<T>,
  value: T,
  ifVersion: number,
) => Promise<DeskStateSaved<T>>) => useRuntime().deskState.save;

const loadDeskState = async <T extends JsonValue>(store: ReadStore<DeskStateValue<T>>): Promise<DeskStateValue<T>> => {
  const current = store.getState();
  if (current.status !== "loading") {
    return current;
  }
  let off = (): void => undefined;
  await new Promise<void>((resolve) => {
    off = store.subscribe(() => {
      if (store.getState().status !== "loading") {
        resolve();
      }
    });
    if (store.getState().status !== "loading") {
      resolve();
    }
  });
  off();
  return store.getState();
};

export const unarchiveGoal = async (deskState: DeskState, log: Platform["log"], goalId: string): Promise<boolean> => {
  const state = await loadDeskState(deskState.store(ArchivedGoalsPreference));
  if (state.status !== "ready") {
    const error = state.status === "error" ? state.error : new Error("archived goals state did not finish loading");
    log("error", "archived_goals.unarchive_failed", { goal_id: goalId, stage: "load", error: String(error) });
    throw error;
  }
  if (!state.value.includes(goalId)) {
    return false;
  }
  const remove = async (list: readonly string[], version: number): Promise<DeskStateSaved<string[]>> => {
    try {
      return await deskState.save(
        ArchivedGoalsPreference,
        list.filter((id) => id !== goalId),
        version,
      );
    } catch (error) {
      log("error", "archived_goals.unarchive_failed", { goal_id: goalId, stage: "save", error: String(error) });
      throw error;
    }
  };
  const first = await remove(state.value, state.version);
  if (first.ok) {
    log("info", "archived_goals.unarchived", { goal_id: goalId, version: first.version });
    return true;
  }
  if (!first.conflict.value.includes(goalId)) {
    log("info", "archived_goals.already_unarchived", { goal_id: goalId, version: first.conflict.version });
    return false;
  }
  const retried = await remove(first.conflict.value, first.conflict.version);
  if (retried.ok) {
    log("info", "archived_goals.unarchived", { goal_id: goalId, version: retried.version, retried: true });
    return true;
  }
  const error = new Error(`archived goals state conflict while unarchiving ${goalId} at version ${String(retried.conflict.version)}`);
  log("error", "archived_goals.unarchive_conflict", { goal_id: goalId, version: retried.conflict.version });
  throw error;
};

export const useUnarchiveGoal = (): ((goalId: string) => Promise<boolean>) => {
  const { deskState, log } = useRuntime();
  return (goalId) => unarchiveGoal(deskState, log, goalId);
};
