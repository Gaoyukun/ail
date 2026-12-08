import type { Query, QueryClient } from "@tanstack/query-core";
import { paramNames } from "./desk-client.ts";
import type { ChangeKind, ChangedFrame } from "./live-frames.ts";
import type { LiveClient } from "./live.ts";
import type { Platform, TimerHandle } from "./ports.ts";

export type InvalidationScope = "all" | "id" | "namespace";

export interface InvalidationTarget {
  readonly route: string;
  readonly scope: InvalidationScope;
}

export const INVALIDATION: Readonly<Record<ChangeKind, readonly InvalidationTarget[]>> = Object.freeze({
  clients: [
    { route: "/api/clients", scope: "all" },
    { route: "/api/clients/{name}/switches", scope: "id" },
  ],
  artifacts: [{ route: "/api/artifacts", scope: "all" }],
  sessions: [{ route: "/api/sessions", scope: "all" }],
  session: [{ route: "/api/sessions/{id}", scope: "id" }],
  config: [
    { route: "/api/catalog", scope: "all" },
    { route: "/api/main-repo", scope: "all" },
    { route: "/api/projects", scope: "all" },
    { route: "/api/shortcuts", scope: "all" },
    { route: "/api/docs", scope: "all" },
    { route: "/api/cfg/harness-bindings", scope: "all" },
    { route: "/api/cfg/resource-capacity", scope: "all" },
    { route: "/api/cfg/plugin-envelopes", scope: "all" },
  ],
  ui: [
    { route: "/api/ui/plugins", scope: "all" },
    { route: "/api/ui/shell", scope: "all" },
  ],
  desk_state: [
    { route: "/api/state/{namespace}", scope: "namespace" },
    { route: "/api/state/{namespace}/{object}/{key}", scope: "id" },
  ],
  goals: [{ route: "/api/goals", scope: "all" }],
  goal: [{ route: "/api/goals/{id}", scope: "id" }],
  workflow: [{ route: "/api/workflows/{id}", scope: "id" }],
  events: [{ route: "/api/events", scope: "all" }],
  reports: [
    { route: "/api/reports", scope: "all" },
    { route: "/api/reports/{id}", scope: "all" },
  ],
  jobs: [
    { route: "/api/jobs", scope: "all" },
    { route: "/api/jobs/{id}", scope: "all" },
    { route: "/api/jobs/{id}/log", scope: "all" },
  ],
  terminals: [{ route: "/api/terminals", scope: "all" }],
  switches: [{ route: "/api/clients/{name}/switches", scope: "id" }],
  journal: [{ route: "/api/journal", scope: "all" }],
});

export const BATCH_WINDOW_MS = 50;

export const isPushRoute = (route: string): boolean =>
  Object.values(INVALIDATION).some((targets) => targets.some((target) => target.route === route));

export type DeskQueryKey = readonly [route: string, params: Readonly<Record<string, string>>, query: unknown];

interface Pending extends InvalidationTarget {
  readonly id: string | null;
}

const keyParts = (query: Query): { readonly route: string; readonly params: Readonly<Record<string, unknown>> } | null => {
  const [route, params] = query.queryKey;
  if (typeof route !== "string" || params === null || typeof params !== "object") {
    return null;
  }
  return { route, params: params as Readonly<Record<string, unknown>> };
};

const matches = (pending: Pending, query: Query): boolean => {
  const key = keyParts(query);
  if (key === null || key.route !== pending.route) {
    return false;
  }
  switch (pending.scope) {
    case "all":
      return true;
    case "id":
      return pending.id !== null && paramNames(pending.route).map((name) => key.params[name]).join("/") === pending.id;
    case "namespace":
      return pending.id !== null && key.params["namespace"] === pending.id.split("/")[0];
  }
};

export interface Invalidation {
  readonly ready: Promise<void>;
  readonly dispose: () => void;
}

export const createInvalidation = (
  platform: Pick<Platform, "timers" | "log">,
  queryClient: QueryClient,
  live: Pick<LiveClient, "connection" | "onChanged">,
): Invalidation => {
  const { timers } = platform;
  const pending = new Map<string, Pending>();
  const first = Promise.withResolvers<void>();
  let batch: TimerHandle | null = null;
  let epoch = live.connection.getState().epoch;

  const flush = (): void => {
    batch = null;
    const targets = [...pending.values()];
    pending.clear();
    void queryClient.invalidateQueries({ predicate: (query) => targets.some((target) => matches(target, query)) });
  };

  const changed = (frame: ChangedFrame): void => {
    for (const target of INVALIDATION[frame.kind]) {
      if (target.scope !== "all" && frame.id === null) {
        platform.log("warn", "invalidation.missing_id", { kind: frame.kind, route: target.route });
        continue;
      }
      const id = target.scope === "all" ? null : frame.id;
      pending.set(`${target.route}|${target.scope}|${id ?? ""}`, { ...target, id });
    }
    if (pending.size > 0 && batch === null) {
      batch = timers.setTimeout(flush, BATCH_WINDOW_MS);
    }
  };

  const hello = (): void => {
    const next = live.connection.getState().epoch;
    if (next === epoch) {
      return;
    }
    const firstHello = epoch === 0;
    epoch = next;
    if (firstHello) {
      first.resolve();
      return;
    }
    if (batch !== null) {
      timers.clearTimeout(batch);
      batch = null;
    }
    pending.clear();
    void queryClient.invalidateQueries({ predicate: (query) => query.meta?.["push"] === true });
  };

  const offChanged = live.onChanged(changed);
  const offHello = live.connection.subscribe(hello);

  return Object.freeze({
    ready: first.promise,
    dispose: () => {
      offChanged();
      offHello();
      if (batch !== null) {
        timers.clearTimeout(batch);
        batch = null;
      }
    },
  });
};
