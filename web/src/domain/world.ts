import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient, QueryObserverResult } from "@tanstack/query-core";
import type { AnyRoute, InputOf, OutputOf } from "./desk-client.ts";
import type { LiveClient, ReadStore } from "./live.ts";
import type { GoalDetail, WorldSnapshot } from "./model.ts";
import type { DeskQueries } from "./queries.ts";
import { ClientList, EventList, GoalGet, GoalList, JobList, ReportList, SessionList } from "./routes.ts";

export type { WorldSnapshot };

export const WORLD_PAGE = 200;

export type WorldFailures = Readonly<Record<string, unknown>>;

export interface WorldStore extends ReadStore<WorldSnapshot> {
  readonly failures: ReadStore<WorldFailures>;
  readonly focusGoal: (goalId: string) => () => void;
}

export type WorldDeps = Readonly<{
  queryClient: QueryClient;
  queries: DeskQueries;
  live: Pick<LiveClient, "connection">;
}>;

const NONE: readonly never[] = Object.freeze([]);

const sameList = <T>(a: readonly T[], b: readonly T[]): boolean =>
  a.length === b.length && a.every((item, index) => Object.is(item, b[index]));

const sameRecord = <T>(a: Readonly<Record<string, T>>, b: Readonly<Record<string, T>>): boolean => {
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => Object.hasOwn(b, key) && Object.is(a[key], b[key]));
};

const items = <T>(page: { readonly items: readonly T[] } | undefined, previous: readonly T[]): readonly T[] => {
  const next = page?.items ?? NONE;
  return sameList(next, previous) ? previous : next;
};

interface Watched<T> {
  readonly subscribe: (listener: () => void) => () => void;
  readonly getCurrentResult: () => QueryObserverResult<T>;
}

export const createWorldStore = ({ queryClient, queries, live }: WorldDeps): WorldStore => {
  const observe = <T extends AnyRoute>(route: T, input: InputOf<T>): Watched<OutputOf<T>> => {
    const observer = new QueryObserver(queryClient, queries.options(route, input));
    return {
      subscribe: (listener) => observer.subscribe(() => listener()),
      getCurrentResult: () => observer.getCurrentResult(),
    };
  };

  const lists = {
    clients: observe(ClientList, { params: {}, query: { limit: WORLD_PAGE }, body: null }),
    goals: observe(GoalList, { params: {}, query: { tail: true, limit: WORLD_PAGE }, body: null }),
    sessions: observe(SessionList, { params: {}, query: { limit: WORLD_PAGE }, body: null }),
    events: observe(EventList, { params: {}, query: { target: "router", limit: WORLD_PAGE }, body: null }),
    reports: observe(ReportList, { params: {}, query: { tail: true, limit: WORLD_PAGE }, body: null }),
    jobs: observe(JobList, { params: {}, query: { active: true, limit: WORLD_PAGE }, body: null }),
  };
  const details = new Map<string, Watched<GoalDetail>>();
  const focused = new Map<string, number>();
  const listeners = new Set<() => void>();
  const failureListeners = new Set<() => void>();
  const detach: (() => void)[] = [];
  const detailDetach = new Map<string, () => void>();
  let snapshot: WorldSnapshot = Object.freeze({
    connection: live.connection.getState(),
    clients: NONE,
    goals: NONE,
    goalDetails: Object.freeze({}),
    workflows: NONE,
    edges: NONE,
    sessions: NONE,
    events: NONE,
    reports: NONE,
    jobs: NONE,
  });
  let failures: WorldFailures = Object.freeze({});

  const wantedGoals = (): Set<string> => {
    const goals = lists.goals.getCurrentResult().data?.items ?? NONE;
    return new Set([...goals.filter((goal) => goal.finished_at === null).map((goal) => goal.id), ...focused.keys()]);
  };

  const collectFailures = (): WorldFailures => {
    const found: Record<string, unknown> = {};
    for (const [name, observer] of Object.entries(lists)) {
      const { error } = observer.getCurrentResult();
      if (error !== null) {
        found[name] = error;
      }
    }
    for (const [id, observer] of details) {
      const { error } = observer.getCurrentResult();
      if (error !== null) {
        found[`goal:${id}`] = error;
      }
    }
    return found;
  };

  const rebuild = (): void => {
    const goalDetails: Record<string, GoalDetail> = {};
    for (const [id, observer] of details) {
      const data = observer.getCurrentResult().data;
      if (data !== undefined) {
        goalDetails[id] = data;
      }
    }
    const sameDetails = sameRecord(goalDetails, snapshot.goalDetails);
    const nextDetails = sameDetails ? snapshot.goalDetails : Object.freeze(goalDetails);
    const workflows = sameDetails ? snapshot.workflows : Object.values(nextDetails).flatMap((detail) => detail.workflows);
    const edges = sameDetails ? snapshot.edges : Object.values(nextDetails).flatMap((detail) => detail.edges);
    const next: WorldSnapshot = {
      connection: live.connection.getState(),
      clients: items(lists.clients.getCurrentResult().data, snapshot.clients),
      goals: items(lists.goals.getCurrentResult().data, snapshot.goals),
      goalDetails: nextDetails,
      workflows,
      edges,
      sessions: items(lists.sessions.getCurrentResult().data, snapshot.sessions),
      events: items(lists.events.getCurrentResult().data, snapshot.events),
      reports: items(lists.reports.getCurrentResult().data, snapshot.reports),
      jobs: items(lists.jobs.getCurrentResult().data, snapshot.jobs),
    };
    const changed = (Object.keys(next) as (keyof WorldSnapshot)[]).some((key) => !Object.is(next[key], snapshot[key]));
    if (changed) {
      snapshot = Object.freeze(next);
      for (const listener of listeners) {
        listener();
      }
    }
    const nextFailures = collectFailures();
    if (!sameRecord(nextFailures, failures)) {
      failures = Object.freeze(nextFailures);
      for (const listener of failureListeners) {
        listener();
      }
    }
  };

  const syncDetails = (): void => {
    const wanted = wantedGoals();
    for (const [id, off] of detailDetach) {
      if (!wanted.has(id)) {
        off();
        detailDetach.delete(id);
        details.delete(id);
      }
    }
    for (const id of wanted) {
      if (!details.has(id)) {
        const observer = observe(GoalGet, { params: { id }, query: {}, body: null });
        details.set(id, observer);
        detailDetach.set(id, observer.subscribe(rebuild));
      }
    }
  };

  const onGoals = (): void => {
    syncDetails();
    rebuild();
  };

  const active = (): boolean => listeners.size + failureListeners.size > 0;

  const start = (): void => {
    detach.push(
      lists.goals.subscribe(onGoals),
      lists.clients.subscribe(rebuild),
      lists.sessions.subscribe(rebuild),
      lists.events.subscribe(rebuild),
      lists.reports.subscribe(rebuild),
      lists.jobs.subscribe(rebuild),
      live.connection.subscribe(rebuild),
    );
    onGoals();
  };

  const stop = (): void => {
    for (const off of detach.splice(0)) {
      off();
    }
    for (const off of detailDetach.values()) {
      off();
    }
    detailDetach.clear();
    details.clear();
  };

  const listen =
    (set: Set<() => void>) =>
    (listener: () => void): (() => void) => {
      const first = !active();
      set.add(listener);
      if (first) {
        start();
      }
      return () => {
        if (set.delete(listener) && !active()) {
          stop();
        }
      };
    };

  const focusGoal = (goalId: string): (() => void) => {
    focused.set(goalId, (focused.get(goalId) ?? 0) + 1);
    if (active()) {
      onGoals();
    }
    let released = false;
    return () => {
      if (released) {
        return;
      }
      released = true;
      const count = (focused.get(goalId) ?? 1) - 1;
      if (count === 0) {
        focused.delete(goalId);
      } else {
        focused.set(goalId, count);
      }
      if (active()) {
        onGoals();
      }
    };
  };

  return Object.freeze({
    subscribe: listen(listeners),
    getState: () => snapshot,
    failures: Object.freeze({ subscribe: listen(failureListeners), getState: () => failures }),
    focusGoal,
  });
};
