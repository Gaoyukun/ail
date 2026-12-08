import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient } from "@tanstack/query-core";
import { describe, expect, it } from "vitest";
import { z } from "zod";
import { createDeskClient, defineRoute, paramNames } from "../../src/domain/desk-client.ts";
import { BATCH_WINDOW_MS, INVALIDATION, createInvalidation } from "../../src/domain/invalidation.ts";
import { CHANGE_KINDS } from "../../src/domain/live-frames.ts";
import { createDeskQueries, createQueryClient } from "../../src/domain/queries.ts";
import type { DeskQueries } from "../../src/domain/queries.ts";
import { readContract } from "../support/contracts.ts";
import { json } from "../support/http.ts";
import { createFakeLive } from "../support/live.ts";
import type { FakeLive } from "../support/live.ts";
import { createFakePlatform, settle } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const Changed = z.strictObject({ kind: z.enum(CHANGE_KINDS), id: z.string().nullable() });

const Target = z.strictObject({ route: z.string(), scope: z.enum(["all", "id", "namespace"]) });

const Case = z.strictObject({
  id: z.string(),
  cached: z.array(z.string()),
  changed: Changed.optional(),
  hello_count: z.number().int().positive().optional(),
  changed_at_ms: z.array(z.tuple([z.number().int(), Changed])).optional(),
  hello_at_ms: z.array(z.tuple([z.number().int(), z.strictObject({ nth: z.number().int() })])).optional(),
  in_flight: z.array(z.string()).optional(),
  invalidated: z.array(z.string()).optional(),
  expect: z
    .strictObject({
      invalidated_at_ms: z.union([z.number().int(), z.array(z.number().int())]).optional(),
      invalidated: z.array(z.string()).optional(),
      fetches: z.record(z.string(), z.number().int()).optional(),
      fetches_after_window: z.record(z.string(), z.number().int()).optional(),
      aborted: z.array(z.string()).optional(),
      flush_at_50: z.boolean().optional(),
    })
    .optional(),
});

type Case = z.output<typeof Case>;

const Contract = z.strictObject({
  version: z.literal(1),
  kinds: z.record(z.string(), z.array(Target)),
  reconnect: z.string(),
  batching: z.string(),
  cases: z.array(Case),
});

const LiveContract = z.looseObject({ change_kinds: z.array(z.looseObject({ kind: z.string() })) });

const escapeRegex = (text: string): string => text.replace(/[.*+?^$()|[\]\\]/g, "\\$&");

interface Located {
  readonly template: string;
  readonly params: Readonly<Record<string, string>>;
  readonly query: Readonly<Record<string, string>>;
}

const locate = (templates: readonly string[], url: string): Located => {
  const [path = "", search = ""] = url.split("?");
  const query = Object.fromEntries(new URLSearchParams(search));
  for (const template of templates) {
    const pattern = new RegExp(`^${escapeRegex(template).replace(/\{[^}]+\}/g, "([^/]+)")}$`);
    const match = pattern.exec(path);
    if (match !== null) {
      const params = Object.fromEntries(paramNames(template).map((name, index) => [name, match[index + 1] ?? ""]));
      return { template, params, query };
    }
  }
  return { template: path, params: {}, query };
};

interface Request {
  readonly path: string;
  readonly at: number;
}

interface Harness {
  readonly fake: FakePlatform;
  readonly live: FakeLive;
  readonly queryClient: QueryClient;
  readonly queries: DeskQueries;
  readonly start: number;
  readonly requests: Request[];
  readonly hanging: Set<string>;
}

const pushTemplates = (): string[] => [
  ...new Set(Object.values(INVALIDATION).flatMap((targets) => targets.map((target) => target.route))),
];

const createHarness = (): Harness => {
  const fake = createFakePlatform();
  const live = createFakeLive();
  const queryClient = createQueryClient();
  const invalidation = createInvalidation(fake.platform, queryClient, live);
  const queries = createDeskQueries(createDeskClient(fake.platform, "control"), invalidation.ready);
  const requests: Request[] = [];
  const hanging = new Set<string>();
  const start = fake.clock.now();
  fake.http.handle((request) => {
    requests.push({ path: request.path, at: fake.clock.now() - start });
    if (hanging.delete(request.path)) {
      return new Promise(() => undefined);
    }
    return json(200, { path: request.path });
  });
  return { fake, live, queryClient, queries, start, requests, hanging };
};

const observe = (harness: Harness, url: string): QueryObserver => {
  const located = locate(pushTemplates(), url);
  const route = defineRoute({
    method: "GET",
    path: located.template,
    planes: ["control", "readonly"],
    write: false,
    query: z.record(z.string(), z.string()),
    body: null,
    response: z.unknown(),
    status: 200,
  });
  const observer = new QueryObserver(
    harness.queryClient,
    harness.queries.options(route, { params: located.params, query: located.query, body: null }),
  );
  observer.subscribe(() => undefined);
  return observer;
};

type Step = { readonly at: number; readonly run: (harness: Harness) => void };

const stepsOf = (item: Case): Step[] => {
  const steps: Step[] = [];
  if (item.changed !== undefined) {
    const changed = item.changed;
    steps.push({ at: 0, run: (harness) => harness.live.changed(changed.kind, changed.id) });
  }
  for (let nth = 2; nth <= (item.hello_count ?? 1); nth += 1) {
    steps.push({ at: 0, run: (harness) => harness.live.hello() });
  }
  for (const [at, changed] of item.changed_at_ms ?? []) {
    steps.push({ at, run: (harness) => harness.live.changed(changed.kind, changed.id) });
  }
  for (const [at, hello] of item.hello_at_ms ?? []) {
    steps.push({
      at,
      run: (harness) => {
        expect(harness.live.connection.getState().epoch + 1).toBe(hello.nth);
        harness.live.hello();
      },
    });
  }
  return steps;
};

const HORIZON_MS = 300;

const runCase = async (item: Case): Promise<Harness> => {
  const harness = createHarness();
  harness.live.hello();
  const observers = item.cached.map((url) => observe(harness, url));
  await settle();
  expect(observers.every((observer) => observer.getCurrentResult().status === "success")).toBe(true);
  for (const url of item.in_flight ?? []) {
    harness.hanging.add(url);
    const observer = observers[item.cached.indexOf(url)];
    if (observer === undefined) {
      throw new Error(`${item.id}: in_flight ${url} is not among the cached queries`);
    }
    void observer.refetch();
  }
  await settle();
  harness.requests.length = 0;
  const steps = stepsOf(item);
  for (let at = 0; at <= HORIZON_MS; at += 1) {
    harness.fake.clock.advanceTo(harness.start + at);
    for (const step of steps.filter((candidate) => candidate.at === at)) {
      step.run(harness);
    }
    await settle();
  }
  return harness;
};

const counts = (requests: readonly Request[]): Record<string, number> => {
  const result: Record<string, number> = {};
  for (const request of requests) {
    result[request.path] = (result[request.path] ?? 0) + 1;
  }
  return result;
};

const paths = (requests: readonly Request[]): string[] => [...new Set(requests.map((request) => request.path))].sort();

const times = (requests: readonly Request[]): number[] => [...new Set(requests.map((request) => request.at))].sort((a, b) => a - b);

describe("contract_web_invalidation", () => {
  const contract = readContract("web/invalidation.yaml", Contract);

  it("contract_web_invalidation_table_matches_contract", () => {
    expect(INVALIDATION).toEqual(contract.kinds);
  });

  it("contract_web_invalidation_table_covers_live_change_kinds", () => {
    const live = readContract("api/live.yaml", LiveContract);
    const kinds = live.change_kinds.map((entry) => entry.kind).sort();
    expect(Object.keys(contract.kinds).sort()).toEqual(kinds);
    expect([...CHANGE_KINDS].sort()).toEqual(kinds);
  });

  it("contract_web_invalidation_batch_window_is_50_ms", () => {
    expect(BATCH_WINDOW_MS).toBe(50);
  });

  it("contract_web_invalidation_reconnect_push_queries_wait_for_first_hello", async () => {
    const harness = createHarness();
    observe(harness, "/api/goals");
    observe(harness, "/api/telemetry/panel");
    await settle();
    expect(paths(harness.requests)).toEqual(["/api/telemetry/panel"]);
    harness.live.hello();
    await settle();
    expect(paths(harness.requests)).toEqual(["/api/goals", "/api/telemetry/panel"]);
  });

  for (const item of contract.cases) {
    it(`contract_web_invalidation_${item.id}`, async () => {
      const harness = await runCase(item);
      const requests = harness.requests;
      const invalidated = item.invalidated ?? item.expect?.invalidated;
      if (invalidated !== undefined) {
        expect(paths(requests)).toEqual([...invalidated].sort());
      }
      const expected = item.expect;
      if (expected?.invalidated_at_ms !== undefined) {
        const at = expected.invalidated_at_ms;
        expect(times(requests)).toEqual(typeof at === "number" ? [at] : at);
      }
      if (expected?.fetches !== undefined) {
        expect(counts(requests)).toEqual(expected.fetches);
      }
      if (expected?.fetches_after_window !== undefined) {
        expect(counts(requests.filter((request) => request.at >= BATCH_WINDOW_MS))).toEqual(expected.fetches_after_window);
        expect(counts(requests)).toEqual(expected.fetches_after_window);
      }
      if (expected?.aborted !== undefined) {
        expect(harness.fake.http.aborted()).toEqual(expected.aborted);
      }
      if (expected?.flush_at_50 === false) {
        expect(requests.filter((request) => request.at === BATCH_WINDOW_MS)).toEqual([]);
      }
      harness.queryClient.clear();
    });
  }
});
