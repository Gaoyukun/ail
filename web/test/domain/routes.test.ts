import { describe, expect, it } from "vitest";
import { z } from "zod";
import { createDeskCommands } from "../../src/domain/commands.ts";
import { createDeskClient, routeName } from "../../src/domain/desk-client.ts";
import type { AnyRoute, InputOf } from "../../src/domain/desk-client.ts";
import { ContractError, ReadonlyRejection } from "../../src/domain/errors.ts";
import { READ_ROUTES, StateDelete, StatePut, WRITE_ROUTES } from "../../src/domain/routes.ts";
import { readContract } from "../support/contracts.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf, settle } from "../support/platform.ts";

type ReadRoutes = typeof READ_ROUTES;

type WriteRoutes = typeof WRITE_ROUTES;

const none = { params: {}, query: {}, body: null } as const;

const READ_INPUTS: { readonly [Name in keyof ReadRoutes]: InputOf<ReadRoutes[Name]> } = Object.freeze({
  Health: none,
  Capabilities: none,
  UiPlugins: none,
  UiShell: none,
  ClientList: { params: {}, query: { limit: 200 }, body: null },
  ClientSwitches: { params: { name: "workstation" }, query: { before: 3 }, body: null },
  ArtifactList: none,
  HarnessBindings: none,
  ResourceCapacity: none,
  PluginEnvelopes: none,
  StateNamespace: { params: { namespace: "shell" }, query: { objects: "global" }, body: null },
  StateKey: { params: { namespace: "shell", object: "global", key: "language" }, query: {}, body: null },
  MainRepo: none,
  Catalog: none,
  ShortcutList: none,
  ProjectList: none,
  GoalList: { params: {}, query: { tail: true, limit: 200 }, body: null },
  GoalGet: { params: { id: "g_1-1" }, query: {}, body: null },
  WorkflowGet: { params: { id: "w_1-1" }, query: {}, body: null },
  EventList: { params: {}, query: { target: "router" }, body: null },
  SessionList: { params: {}, query: { owner: "user" }, body: null },
  SessionGet: { params: { id: "s_1-1" }, query: {}, body: null },
  SessionBlocks: { params: { id: "s_1-1" }, query: { tail: true }, body: null },
  TurnRaw: { params: { id: "s_1-1", turn: "t_1" }, query: {}, body: null },
  ReportList: { params: {}, query: { waiting: true }, body: null },
  ReportGet: { params: { id: "r_1-1" }, query: { tail: true }, body: null },
  JobList: { params: {}, query: { active: true }, body: null },
  JobGet: { params: { id: "j_1" }, query: {}, body: null },
  JobLog: { params: { id: "j_1" }, query: { offset: 0 }, body: null },
  TerminalList: none,
  TelemetryPanel: { params: {}, query: { from: 0, to: 60_000 }, body: null },
  TelemetryWaterfall: { params: { id: "g_1-1" }, query: {}, body: null },
  TelemetryCalls: { params: { id: "s_1-1" }, query: { after_seq: 0 }, body: null },
  TelemetryTopSlow: { params: {}, query: { from: 0, to: 60_000 }, body: null },
  TelemetryAnomalies: { params: {}, query: { from: 0, to: 60_000 }, body: null },
  TelemetryDiagnose: { params: { target: "g_1-1" }, query: {}, body: null },
  JournalList: { params: {}, query: { tail: true }, body: null },
  DocList: { params: {}, query: { query: "worker" }, body: null },
  DocRead: { params: {}, query: { name: "official/docs/worker.md" }, body: null },
});

const id = { id: "x_1-1" } as const;

const writeInputs = (): { readonly [Name in keyof WriteRoutes]: InputOf<WriteRoutes[Name]> } => ({
  createJoinCode: none,
  removeClient: { params: { name: "linux-builder" }, query: {}, body: null },
  uploadArtifact: {
    params: {},
    query: { version: "0.1.0", os: "linux", arch: "x86_64" },
    body: new Blob([new Uint8Array([1, 2, 3])]),
  },
  uploadShell: {
    params: {},
    query: { sha256: "ab".repeat(32) },
    body: new Blob([new Uint8Array([1, 2, 3])]),
  },
  activateShell: { params: {}, query: {}, body: { build: "embedded" } },
  switchVersion: { params: { name: "linux-builder" }, query: {}, body: { sha256: "ab".repeat(32) } },
  saveHarnessBindings: { params: {}, query: {}, body: { items: [{ scope: "tier", key: "default", harness: "claude" }] } },
  saveResourceCapacity: {
    params: {},
    query: {},
    body: { items: [{ resource: "gpu", client_name: "linux-builder", capacity: 1 }] },
  },
  savePluginEnvelopes: { params: {}, query: {}, body: { items: [{ project: "tools", permissions: ["event_emit"] }] } },
  registerMainRepo: { params: {}, query: {}, body: { client: "workstation", name: "main" } },
  runShortcut: { params: { name: "build" }, query: {}, body: null },
  createGoal: { params: {}, query: {}, body: { kind: "Story", project: "main", title: "t", request: "r" } },
  terminateGoal: { params: id, query: {}, body: { reason: "done" } },
  replaceArchitect: { params: id, query: {}, body: { request: "again" } },
  raiseBudget: { params: id, query: {}, body: { execute_limit: 30 } },
  sendToWorkflow: { params: id, query: {}, body: { message: "hi" } },
  terminateWorkflow: { params: id, query: {}, body: { reason: "stop" } },
  retryClosing: { params: id, query: {}, body: null },
  retryHandoff: { params: id, query: {}, body: null },
  clearFault: { params: id, query: {}, body: null },
  replaceWorkflow: { params: id, query: {}, body: { request: "again" } },
  verifyWorkflow: { params: id, query: {}, body: null },
  emitEvent: { params: {}, query: {}, body: { plugin: "tools", kind: "external.notice", summary: "s" } },
  dropEvent: { params: { id: "7" }, query: {}, body: { reason: "noise" } },
  messageRouter: { params: {}, query: {}, body: { text: "hello" } },
  rebuildRouter: none,
  createSession: {
    params: {},
    query: {},
    body: { client: "workstation", harness: "claude", permissions: ["workspace_read"] },
  },
  sendMessage: { params: id, query: {}, body: { text: "hi" } },
  cancelSession: { params: id, query: {}, body: null },
  closeSession: { params: id, query: {}, body: null },
  configureSession: { params: id, query: {}, body: { config_id: "model", value: "fast" } },
  takeoverSession: { params: id, query: {}, body: null },
  handbackSession: { params: id, query: {}, body: null },
  retrySession: { params: id, query: {}, body: null },
  confirmCloseFailed: { params: id, query: {}, body: null },
  answerReport: { params: id, query: {}, body: { version: 1, answer: { ok: true } } },
  skipReport: { params: id, query: {}, body: { version: 1 } },
  sendFeedback: { params: id, query: {}, body: { version: 1, text: "nice" } },
  shareReportVersion: { params: { id: "r_1-1", v: "1" }, query: {}, body: { shared: true } },
  killJob: { params: id, query: {}, body: null },
  createTerminal: { params: {}, query: {}, body: { client: "workstation", cols: 80, rows: 24 } },
  closeTerminal: { params: id, query: {}, body: null },
  callTool: { params: {}, query: {}, body: { host: "workstation", tool: "view", arguments: { path: "/home/user" } } },
  appendJournal: { params: {}, query: {}, body: { summary: "note" } },
});

const offSchema = (route: AnyRoute) =>
  route.status === 204 ? json(200, { unexpected: true }) : json(route.status, { unexpected: true });

const expectViolation = async (route: AnyRoute, call: (desk: ReturnType<typeof createDeskClient>) => Promise<unknown>) => {
  const fake = createFakePlatform();
  fake.http.handle(() => offSchema(route));
  const desk = createDeskClient(fake.platform, "control");
  const failure = call(desk);
  await expect(failure).rejects.toBeInstanceOf(ContractError);
  await expect(failure).rejects.toMatchObject({ route: routeName(route) });
  expect(fake.http.requests().map((request) => request.method)).toEqual([route.method]);
  expect(eventsOf(fake.logs(), "desk.contract_violation").map((entry) => entry.fields["route"])).toEqual([
    routeName(route),
  ]);
};

const NON_JSON = Object.freeze([
  "GET /",
  "GET /assets/{file}",
  "GET /plugins/{plugin}/{build}/{file}",
  "GET /plugins/{plugin}/static/{path}",
  "GET /api/live",
  "GET /api/terminals/{id}/io",
  "GET /api/reports/{id}/versions/{v}/files/{path}",
]);

const RoutesYaml = z.object({
  routes: z.array(
    z.object({
      method: z.string(),
      path: z.string(),
      planes: z.array(z.string()),
      write: z.boolean().optional(),
    }),
  ),
});

const declaredRoutes = (): readonly AnyRoute[] => [...Object.values(READ_ROUTES), ...Object.values(WRITE_ROUTES), StatePut, StateDelete];

const deskPlanes = (planes: readonly string[]): string[] =>
  planes.filter((plane) => plane === "control" || plane === "readonly").sort();

describe("f_5_routes", () => {
  it("f_5_route_table_matches_routes_yaml", () => {
    const contract = readContract("api/routes.yaml", RoutesYaml);
    const expected = Object.fromEntries(
      contract.routes
        .filter((route) => deskPlanes(route.planes).length > 0 && !NON_JSON.includes(`${route.method} ${route.path}`))
        .map(
          (route) =>
            [`${route.method} ${route.path}`, { planes: deskPlanes(route.planes), write: route.write ?? false }] as const,
        ),
    );
    const actual = Object.fromEntries(
      declaredRoutes().map((route) => [routeName(route), { planes: deskPlanes(route.planes), write: route.write }] as const),
    );
    expect(actual).toEqual(expected);
  });

  it("f_5_every_write_route_has_one_typed_command", () => {
    const fake = createFakePlatform();
    const commands = createDeskCommands(createDeskClient(fake.platform, "control"));
    expect(commands).not.toBeNull();
    expect(Object.keys(commands ?? {}).sort()).toEqual(Object.keys(WRITE_ROUTES).sort());
    const writes = declaredRoutes().filter((route) => route.write).map(routeName);
    expect([...Object.values(WRITE_ROUTES).map(routeName), routeName(StatePut), routeName(StateDelete)].sort()).toEqual(
      writes.sort(),
    );
    expect(Object.values(WRITE_ROUTES).every((route) => route.write && route.planes.join() === "control")).toBe(true);
  });

  for (const [name, route] of Object.entries(READ_ROUTES)) {
    it(`f_5_read_route_off_schema_is_contract_error_${name}`, async () => {
      const input = READ_INPUTS[name as keyof ReadRoutes] as InputOf<AnyRoute>;
      const target: AnyRoute = route;
      await expectViolation(target, (desk) => desk.call(target, input));
    });
  }

  for (const [name, route] of Object.entries(WRITE_ROUTES)) {
    it(`f_5_write_command_off_schema_is_contract_error_${name}`, async () => {
      const input = writeInputs()[name as keyof WriteRoutes];
      await expectViolation(route, (desk) => {
        const commands = createDeskCommands(desk) as Readonly<Record<string, (input: unknown) => Promise<unknown>>>;
        const command = commands[name];
        if (command === undefined) {
          throw new Error(`no command ${name}`);
        }
        return command(input);
      });
    });
  }

  it("f_5_write_command_sends_the_validated_body_and_returns_the_receipt", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(200, { session_id: "s_3-1", turn_id: null }));
    const commands = createDeskCommands(createDeskClient(fake.platform, "control"));
    await expect(commands?.sendMessage({ params: { id: "s_3-1" }, query: {}, body: { text: "hi" } })).resolves.toEqual({
      session_id: "s_3-1",
      turn_id: null,
    });
    expect(fake.http.requests()).toEqual([
      { method: "POST", path: "/api/sessions/s_3-1/messages", body: '{"text":"hi"}', signal: null },
    ]);
    await expect(
      commands?.sendMessage({ params: { id: "s_3-1" }, query: {}, body: { text: 1 } as unknown as { text: string } }),
    ).rejects.toBeInstanceOf(TypeError);
    expect(fake.http.requests()).toHaveLength(1);
  });

  it("f_5_artifact_upload_sends_raw_bytes", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() =>
      json(200, { sha256: "ab", size: 3, uploaded_at: 1, version: "0.1.0", os: "linux", arch: "x86_64" }),
    );
    const commands = createDeskCommands(createDeskClient(fake.platform, "control"));
    const input = writeInputs().uploadArtifact;
    await commands?.uploadArtifact(input);
    const [request] = fake.http.requests();
    expect(request?.path).toBe("/api/artifacts?version=0.1.0&os=linux&arch=x86_64");
    expect(request?.body).toBe(input.body);
  });

  it("f_5_job_kill_answers_202_and_terminal_delete_answers_204", async () => {
    const fake = createFakePlatform();
    fake.http.handle((request) =>
      request.method === "DELETE" ? { status: 204, text: "" } : json(202, { id: "x_1-1", state: "killed" }),
    );
    const commands = createDeskCommands(createDeskClient(fake.platform, "control"));
    await expect(commands?.killJob(writeInputs().killJob)).resolves.toEqual({ id: "x_1-1", state: "killed" });
    await expect(commands?.closeTerminal(writeInputs().closeTerminal)).resolves.toBeNull();
  });

  it("f_5_readonly_client_rejects_writes_and_control_only_reads_without_requests", async () => {
    const fake = createFakePlatform();
    const desk = createDeskClient(fake.platform, "readonly");
    expect(createDeskCommands(desk)).toBeNull();
    const refused = declaredRoutes().filter((route) => route.write || !route.planes.includes("readonly"));
    expect(refused.map(routeName)).toEqual(expect.arrayContaining(["GET /api/cfg/harness-bindings", "GET /api/state/{namespace}"]));
    for (const route of refused) {
      await expect(desk.call(route, { params: {}, query: {}, body: null })).rejects.toBeInstanceOf(
        ReadonlyRejection,
      );
    }
    await settle();
    expect(fake.http.requests()).toEqual([]);
  });
});
