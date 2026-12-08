import { describe, expect, it } from "vitest";
import { z } from "zod";
import type { HttpRequest } from "../../src/domain/ports.ts";
import { INTERACTION_WINDOW } from "../../src/domain/interactions.ts";
import { DeskError } from "../../src/domain/errors.ts";
import { LIVE_BACKOFF_MS } from "../../src/domain/live.ts";
import { BATCH_WINDOW_MS } from "../../src/domain/invalidation.ts";
import type { AccessMode } from "../../src/domain/desk-client.ts";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import type { DeskRuntime } from "../../src/runtime/runtime.ts";
import { readContract } from "../support/contracts.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, settle } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const client = Object.freeze({
  name: "workstation",
  online: true,
  state: "online",
  is_main: true,
  os: "linux",
  arch: "x86_64",
  version: "0.1.0",
  capabilities: ["git"],
  harnesses: [{ name: "claude", version: "1.0.0" }],
  home: "/home/user",
  joined_at: 1_000,
  last_seen_at: 2_000,
  active_switch: null,
});

const goal = (n: number, finished: boolean) => ({
  seq: n,
  id: `g_${n}-1`,
  kind: "Story",
  title: `goal ${n}`,
  state: finished ? "completed" : "running",
  project: "main",
  template: null,
  explicitly_terminated: false,
  pending_handoffs: 0,
  archived: false,
  created_at: 1_000 + n,
  finished_at: finished ? 2_000 + n : null,
  nodes: { total: 1, by_state: finished ? { done: 1 } : { running: 1 } },
});

const workflow = (goalId: string, n: number) => ({
  id: `w_${n}-1`,
  goal_id: goalId,
  project: "main",
  parent_workflow_id: null,
  replaces_workflow_id: null,
  replaced: false,
  role_class: "worker",
  module_name: null,
  graph: "execute",
  intent: "implement",
  template: "official/implement",
  closing_mode: "git_archive",
  closing_state: "none",
  budget_exempt: false,
  task_id: null,
  title: `workflow ${n}`,
  request: "do it",
  state: "running",
  fault: null,
  verified_commit: null,
  created_at: 1_000,
  finished_at: null,
  verified: true,
  sessions: [
    {
      id: `s_${n}-1`,
      owner: "workflow",
      node_id: "implement",
      role: "official/implement",
      harness: "claude",
      client: "workstation",
      status: "running",
      task_state: "active",
      process_alive: true,
      error: null,
      rounds: 0,
      created_at: 1_000,
      open_turn: null,
      schedulable: true,
    },
  ],
});

const detail = (n: number, finished: boolean) => {
  const head = goal(n, finished);
  return {
    ...head,
    inputs: null,
    workflows: [workflow(head.id, n * 10), workflow(head.id, n * 10 + 1)],
    edges: [{ from: `w_${n * 10}-1`, to: `w_${n * 10 + 1}-1`, kind: "depends_on" }],
    scope_budgets: [],
  };
};

const session = Object.freeze({
  id: "s_9-1",
  owner: "user",
  workflow_id: null,
  node_id: null,
  parent_session_id: null,
  goal_id: null,
  role: "user",
  permissions: ["workspace_read"],
  harness: "claude",
  model: null,
  thinking: null,
  configs: [],
  config_change: null,
  client: "workstation",
  machines: [{ name: "workstation", cwd: "/home/user" }],
  interactive: true,
  project: null,
  cwd: "/home/user",
  status: "running",
  queued_at: null,
  wake_at: null,
  schedulable: false,
  talking: false,
  paused: false,
  process_alive: true,
  close_failed: false,
  idle_close_at: null,
  close_sent_at: null,
  quota: null,
  error: null,
  task_state: null,
  rounds: 0,
  context_epoch: 0,
  created_at: 1_000,
  open_turn: null,
});

const event = Object.freeze({
  id: 1,
  target_workflow_id: null,
  source: "user",
  origin_kind: "human",
  source_ref: "human",
  kind: "user_request",
  summary: "hello router",
  payload: null,
  bytes: 12,
  dedup_key: null,
  goal_id: null,
  workflow_id: null,
  state: "pending",
  consumed_session_id: null,
  consumed_turn_id: null,
  drop_reason: null,
  created_at: 1_000,
  resolved_at: null,
});

const report = Object.freeze({
  seq: 1,
  id: "r_1-1",
  kind: "review",
  workflow_id: "w_10-1",
  session_id: "s_10-1",
  goal_id: "g_1-1",
  name: "plan",
  waiting: true,
  version_count: 1,
  latest: { version: 1, title: "Plan", session: "s_10-1", role: "official/implement", state: "waiting", at: 1_500 },
});

const job = (n: number) => ({
  id: `j_${n}`,
  session_id: "s_10-1",
  client: "workstation",
  command: "npm test",
  resource: null,
  state: "running",
  exit_code: null,
  log_bytes: 10 * n,
  created_at: 1_000 + n,
  started_at: 1_001 + n,
  ended_at: null,
});

interface Data {
  jobs: ReturnType<typeof job>[];
  failJobs: boolean;
}

const serve = (data: Data) => (request: HttpRequest) => {
  const url = new URL(request.path, "http://desk.invalid");
  switch (url.pathname) {
    case "/api/clients":
      return json(200, { items: [client] });
    case "/api/goals":
      return json(200, { items: [goal(1, false), goal(2, true)], has_more: false });
    case "/api/goals/g_1-1":
      return json(200, detail(1, false));
    case "/api/goals/g_2-1":
      return json(200, detail(2, true));
    case "/api/sessions":
      return json(200, { items: [session], has_more: false });
    case "/api/events":
      return json(200, { items: [event], has_more: false });
    case "/api/reports":
      return json(200, { items: [report], has_more: false });
    case "/api/jobs":
      return data.failJobs
        ? json(500, { code: "IO", message: "disk" })
        : json(200, { items: data.jobs, has_more: false });
    case "/api/state/shell":
      return json(200, { entries: [] });
    default:
      return json(404, { code: "NOT_FOUND", message: url.pathname });
  }
};

interface Bench {
  readonly fake: FakePlatform;
  readonly runtime: DeskRuntime;
  readonly data: Data;
  readonly push: (frame: unknown) => void;
  readonly off: () => void;
}

const hello = (mode: AccessMode) => ({ t: "hello", shell_build: "build-1", access_mode: mode });

const bench = async (mode: AccessMode = "control"): Promise<Bench> => {
  const fake = createFakePlatform();
  const data: Data = { jobs: [job(1)], failJobs: false };
  fake.http.handle(serve(data));
  const runtime = createDeskRuntime(fake.platform, mode);
  runtime.start();
  fake.sockets.last().open();
  fake.sockets.last().receive(hello(mode));
  const off = runtime.world.subscribe(() => undefined);
  await settle();
  return { fake, runtime, data, push: (frame: unknown) => fake.sockets.last().receive(frame), off };
};

const flush = async (fake: FakePlatform): Promise<void> => {
  fake.clock.advance(BATCH_WINDOW_MS);
  await settle();
};

const interaction = (seq: number) => ({
  t: "interaction",
  seq,
  at: 1_000 + seq,
  kind: "session.message",
  from: { kind: "human" },
  to: { kind: "session", id: "s_9-1" },
  goal_id: null,
  detail: { chars: seq },
});

const paths = (fake: FakePlatform): string[] => fake.http.paths().filter((path) => !path.startsWith("/api/state"));

describe("f_5_world", () => {
  it("f_5_world_snapshot_comes_from_the_read_models", async () => {
    const { fake, runtime } = await bench();
    const world = runtime.world.getState();
    expect(world.connection).toMatchObject({ status: "open", epoch: 1 });
    expect(world.clients).toEqual([client]);
    expect(world.goals.map((item) => item.id)).toEqual(["g_1-1", "g_2-1"]);
    expect(Object.keys(world.goalDetails)).toEqual(["g_1-1"]);
    expect(world.workflows.map((item) => item.id)).toEqual(["w_10-1", "w_11-1"]);
    expect(world.edges).toEqual([{ from: "w_10-1", to: "w_11-1", kind: "depends_on" }]);
    expect(world.sessions).toEqual([session]);
    expect(world.events).toEqual([event]);
    expect(world.reports).toEqual([report]);
    expect(world.jobs).toEqual([job(1)]);
    expect(paths(fake).sort()).toEqual(
      [
        "/api/clients?limit=200",
        "/api/goals?tail=true&limit=200",
        "/api/sessions?limit=200",
        "/api/events?limit=200&target=router",
        "/api/reports?tail=true&limit=200",
        "/api/jobs?active=true&limit=200",
        "/api/goals/g_1-1",
      ].sort(),
    );
    expect(runtime.world.failures.getState()).toEqual({});
  });

  it("f_5_world_focus_goal_brings_a_finished_goal_in_and_out", async () => {
    const { fake, runtime } = await bench();
    const release = runtime.world.focusGoal("g_2-1");
    await settle();
    expect(fake.http.paths()).toContain("/api/goals/g_2-1");
    expect(Object.keys(runtime.world.getState().goalDetails).sort()).toEqual(["g_1-1", "g_2-1"]);
    expect(runtime.world.getState().workflows.map((item) => item.id)).toEqual(["w_10-1", "w_11-1", "w_20-1", "w_21-1"]);
    release();
    release();
    expect(Object.keys(runtime.world.getState().goalDetails)).toEqual(["g_1-1"]);
    expect(runtime.world.getState().edges).toEqual([{ from: "w_10-1", to: "w_11-1", kind: "depends_on" }]);
  });

  it("f_5_world_keeps_unchanged_entities_by_reference", async () => {
    const { fake, runtime, data, push } = await bench();
    const before = runtime.world.getState();
    push({ t: "changed", kind: "clients", id: null });
    await flush(fake);
    expect(fake.http.paths().filter((path) => path.startsWith("/api/clients"))).toHaveLength(2);
    expect(runtime.world.getState()).toBe(before);
    data.jobs = [job(1), job(2)];
    push({ t: "changed", kind: "jobs", id: null });
    await flush(fake);
    const after = runtime.world.getState();
    expect(after).not.toBe(before);
    expect(after.jobs.map((item) => item.id)).toEqual(["j_1", "j_2"]);
    for (const key of ["clients", "goals", "goalDetails", "workflows", "edges", "sessions", "events", "reports"] as const) {
      expect(after[key]).toBe(before[key]);
    }
  });

  it("f_5_world_failures_carry_the_desk_error", async () => {
    const { fake, runtime, data, push } = await bench();
    data.failJobs = true;
    push({ t: "changed", kind: "jobs", id: null });
    await flush(fake);
    const failures = runtime.world.failures.getState();
    expect(Object.keys(failures)).toEqual(["jobs"]);
    expect(failures["jobs"]).toBeInstanceOf(DeskError);
    expect(runtime.world.getState().jobs.map((item) => item.id)).toEqual(["j_1"]);
  });

  it("f_5_dropping_all_interaction_frames_leaves_the_world_unchanged", async () => {
    const script: unknown[] = [
      interaction(1),
      { t: "changed", kind: "jobs", id: null },
      interaction(2),
      { t: "changed", kind: "goal", id: "g_1-1" },
      interaction(3),
    ];
    const run = async (frames: readonly unknown[]): Promise<Bench> => {
      const ready = await bench();
      ready.data.jobs = [job(1), job(3)];
      for (const frame of frames) {
        ready.push(frame);
      }
      await flush(ready.fake);
      return ready;
    };
    const full = await run(script);
    const dropped = await run(script.filter((frame) => (frame as { t: string }).t !== "interaction"));
    expect(full.runtime.interactions.getState()).toHaveLength(3);
    expect(dropped.runtime.interactions.getState()).toEqual([]);
    expect(full.runtime.world.getState()).toEqual(dropped.runtime.world.getState());
    expect(full.runtime.world.getState().jobs.map((item) => item.id)).toEqual(["j_1", "j_3"]);
    expect(full.fake.http.paths()).toEqual(dropped.fake.http.paths());
  });

  it("f_5_readonly_runtime_makes_zero_state_config_and_write_requests", async () => {
    const { fake, runtime } = await bench("readonly");
    expect(runtime.commands).toBeNull();
    const release = runtime.world.focusGoal("g_2-1");
    const off = runtime.openTranscript("s_9-1").store.subscribe(() => undefined);
    await settle();
    expect(fake.http.paths()).toContain("/api/goals/g_2-1");
    expect(fake.http.paths()).toContain("/api/sessions/s_9-1/blocks?tail=true");
    expect(fake.http.paths().filter((path) => path.startsWith("/api/state") || path.startsWith("/api/cfg"))).toEqual([]);
    expect(fake.http.requests().filter((request) => request.method !== "GET")).toEqual([]);
    off();
    release();
  });
});

describe("f_5_interactions", () => {
  it("f_5_interactions_keep_the_last_200_and_mark_resync_without_replay", async () => {
    const { fake, runtime, push } = await bench();
    for (let seq = 1; seq <= INTERACTION_WINDOW + 5; seq += 1) {
      push(interaction(seq));
    }
    const window = runtime.interactions.getState();
    expect(window).toHaveLength(INTERACTION_WINDOW);
    expect(window[0]).toEqual({
      seq: 6,
      at: 1_006,
      kind: "session.message",
      from: { kind: "human" },
      to: { kind: "session", id: "s_9-1" },
      goal_id: null,
      detail: { chars: 6 },
    });
    fake.sockets.last().close(1006, "gone");
    fake.clock.advance(LIVE_BACKOFF_MS);
    fake.sockets.last().open();
    fake.sockets.last().receive(hello("control"));
    expect(runtime.interactions.getState().at(-1)).toEqual({ kind: "resync", epoch: 2 });
    expect(runtime.interactions.getState().filter((entry) => entry.kind === "resync")).toHaveLength(1);
  });

  it("f_5_off_schema_interaction_frame_is_not_in_the_window", async () => {
    const { runtime, push } = await bench();
    push({ ...interaction(1), kind: "goal.renamed" });
    expect(runtime.interactions.getState()).toEqual([]);
    expect(runtime.live.violations.getState().count).toBe(1);
  });
});

const OpenCases = z.object({
  open_cases: z.array(
    z.strictObject({
      id: z.string(),
      target: z.unknown(),
      hash: z.string().optional(),
      throws: z.literal("TypeError").optional(),
    }),
  ),
});

describe("f_5_navigation", () => {
  const contract = readContract("web/navigation.yaml", OpenCases);
  for (const mode of ["control", "readonly"] as const) {
    for (const item of contract.open_cases) {
      it(`f_5_open_view_${mode}_${item.id}`, () => {
        const fake = createFakePlatform({ hash: "#view=journal" });
        const runtime = createDeskRuntime(fake.platform, mode);
        const openView = runtime.navigation.openView as (target: unknown) => void;
        if (item.throws === "TypeError") {
          expect(() => openView(item.target)).toThrow(TypeError);
          expect(fake.hash.read()).toBe("#view=journal");
        } else {
          openView(item.target);
          expect(fake.hash.read()).toBe(item.hash);
        }
        expect(fake.http.requests()).toEqual([]);
      });
    }
  }
});
