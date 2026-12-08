import { request as httpRequest } from "node:http";
import { setTimeout as delay } from "node:timers/promises";
import { createDeskClient } from "../src/domain/desk-client.ts";
import type { AccessMode, AnyRoute, DeskClient, InputOf } from "../src/domain/desk-client.ts";
import { ContractError } from "../src/domain/errors.ts";
import type { HttpRequest, HttpResponse, LogFields, LogLevel } from "../src/domain/ports.ts";
import {
  Capabilities,
  Catalog,
  ClientList,
  ClientSwitches,
  DocList,
  DocRead,
  EventList,
  GoalGet,
  GoalList,
  ArtifactList,
  HarnessBindings,
  Health,
  JobGet,
  JobList,
  JobLog,
  JournalList,
  MainRepo,
  PluginEnvelopes,
  ProjectList,
  READ_ROUTES,
  ReportGet,
  ReportList,
  ResourceCapacity,
  SessionBlocks,
  SessionGet,
  SessionList,
  ShortcutList,
  StateKey,
  StateNamespace,
  TelemetryAnomalies,
  TelemetryCalls,
  TelemetryDiagnose,
  TelemetryPanel,
  TelemetryTopSlow,
  TelemetryWaterfall,
  TerminalList,
  TurnRaw,
  UiPlugins,
  WorkflowGet,
} from "../src/domain/routes.ts";
import { MAIN_CLIENT } from "./lib/instance.ts";
import type { Instance } from "./lib/instance.ts";
import { controlJson, runSteps, startUserSession } from "./lib/sessions.ts";
import { poll } from "./lib/time.ts";
import { defineWalk } from "./lib/walk.ts";

interface Check {
  readonly label: string;
  readonly route: AnyRoute;
  readonly run: (desk: DeskClient) => Promise<unknown>;
}

const check = <T extends AnyRoute>(label: string, route: T, input: InputOf<T>): Check => ({
  label,
  route,
  run: (desk) => desk.call(route, input),
});

const nodeHttp =
  (base: string) =>
  ({ method, path, body }: HttpRequest): Promise<HttpResponse> => {
    if (body !== null) {
      throw new TypeError(`the schema walk only reads; ${method} ${path} carries a body`);
    }
    const { promise, resolve, reject } = Promise.withResolvers<HttpResponse>();
    const outgoing = httpRequest(new URL(path, base), { method }, (incoming) => {
      const chunks: Buffer[] = [];
      incoming.on("data", (chunk: Buffer) => chunks.push(chunk));
      incoming.on("error", reject);
      incoming.on("end", () => resolve({ status: incoming.statusCode ?? 0, text: Buffer.concat(chunks).toString("utf8") }));
    });
    outgoing.on("error", reject);
    outgoing.end();
    return promise;
  };

const deskFor = (base: string, mode: AccessMode, log: (line: string) => void): DeskClient =>
  createDeskClient(
    {
      http: nodeHttp(base),
      log: (level: LogLevel, event: string, fields: LogFields) => log(`${level} ${event} ${JSON.stringify(fields)}`),
    },
    mode,
  );

interface Seeded {
  readonly goalId: string;
  readonly workflowIds: readonly string[];
  readonly reportId: string;
  readonly jobId: string;
}

const AGENT_STEPS = Object.freeze([
  {
    mcp_call: {
      name: "report_review",
      arguments: { question: { title: "pick one", ask: "Pick the export format.", question: "Which format?" } },
    },
  },
  { mcp_call: { name: "run", arguments: { command: "echo schema-walk", wait_s: 0 } } },
  { end: "end_turn" },
]);

const seed = async (instance: Instance): Promise<Seeded> => {
  const ok = (method: string, path: string, body: unknown): Promise<unknown> => controlJson(instance, method, path, body);
  const created = (await ok("POST", "/api/goals", {
    kind: "Playbook",
    project: "main",
    title: "two step",
    template: "tools/two-step",
    inputs: {},
  })) as { readonly goal_id: string; readonly workflow_ids: readonly string[] };
  await ok("POST", "/api/router/messages", { text: JSON.stringify([{ agent_message_chunk: "hello router" }, { end: "end_turn" }]) });
  await ok("POST", "/api/events", { plugin: "tools", kind: "external.notice", summary: "plugin says hi", payload: { a: 1 } });
  await ok("POST", "/api/journal", { summary: "manual note", detail: { why: "schema walk" } });
  await ok("PUT", "/api/state/shell/global/language", { value: "zh" });
  const chat = await startUserSession(instance, ["workspace_read", "workspace_write", "report_review"]);
  await runSteps(instance, chat, AGENT_STEPS);
  await ok("POST", "/api/terminals", { client: MAIN_CLIENT, cols: 80, rows: 24 });
  await poll(`goal ${created.goal_id} completed`, 60_000, async () => {
    const detail = (await ok("GET", `/api/goals/${created.goal_id}`, undefined)) as { readonly state: string };
    return detail.state === "completed" ? true : null;
  });
  const reportId = await poll(`a report pushed by session ${chat}`, 60_000, async () => {
    const reports = (await ok("GET", `/api/reports?session_id=${chat}`, undefined)) as {
      readonly items: readonly { readonly id: string }[];
    };
    return reports.items[0]?.id ?? null;
  });
  const jobId = await poll(`an exited job run by session ${chat}`, 60_000, async () => {
    const jobs = (await ok("GET", `/api/jobs?session_id=${chat}`, undefined)) as {
      readonly items: readonly { readonly id: string; readonly state: string }[];
    };
    return jobs.items.find((job) => job.state === "exited")?.id ?? null;
  });
  await delay(1_000);
  return { goalId: created.goal_id, workflowIds: created.workflow_ids, reportId, jobId };
};

const none = { params: {}, query: {}, body: null } as const;

const fixedChecks = ({ goalId, workflowIds, reportId, jobId }: Seeded, now: number): Check[] => {
  const window = { from: now - 3_600_000, to: now + 60_000 };
  return [
    check("health", Health, none),
    check("capabilities", Capabilities, none),
    check("ui plugins", UiPlugins, none),
    check("clients", ClientList, { params: {}, query: { limit: 200 }, body: null }),
    check("switches", ClientSwitches, { params: { name: MAIN_CLIENT }, query: {}, body: null }),
    check("artifacts", ArtifactList, none),
    check("harness bindings", HarnessBindings, none),
    check("resource capacity", ResourceCapacity, none),
    check("plugin envelopes", PluginEnvelopes, none),
    check("state namespace", StateNamespace, { params: { namespace: "shell" }, query: { objects: "global" }, body: null }),
    check("state key", StateKey, { params: { namespace: "shell", object: "global", key: "language" }, query: {}, body: null }),
    check("main repo", MainRepo, none),
    check("catalog", Catalog, none),
    check("shortcuts", ShortcutList, none),
    check("projects", ProjectList, none),
    check("goals tail", GoalList, { params: {}, query: { tail: true, limit: 200 }, body: null }),
    check("goals completed", GoalList, { params: {}, query: { state: "completed" }, body: null }),
    check("goal detail", GoalGet, { params: { id: goalId }, query: {}, body: null }),
    ...workflowIds.map((id) => check(`workflow ${id}`, WorkflowGet, { params: { id }, query: {}, body: null })),
    check("events", EventList, { params: {}, query: { limit: 200 }, body: null }),
    check("router queue", EventList, { params: {}, query: { target: "router", state: "pending" }, body: null }),
    check("reports", ReportList, { params: {}, query: { tail: true, limit: 200 }, body: null }),
    check("waiting reports", ReportList, { params: {}, query: { waiting: true }, body: null }),
    check(`report ${reportId}`, ReportGet, { params: { id: reportId }, query: { tail: true }, body: null }),
    check("jobs", JobList, { params: {}, query: { limit: 200 }, body: null }),
    check("active jobs", JobList, { params: {}, query: { active: true }, body: null }),
    check(`job ${jobId}`, JobGet, { params: { id: jobId }, query: {}, body: null }),
    check(`job log ${jobId}`, JobLog, { params: { id: jobId }, query: { offset: 0 }, body: null }),
    check("terminals", TerminalList, none),
    check("telemetry panel", TelemetryPanel, { params: {}, query: window, body: null }),
    check("telemetry waterfall", TelemetryWaterfall, { params: { id: goalId }, query: {}, body: null }),
    check("telemetry top slow", TelemetryTopSlow, { params: {}, query: window, body: null }),
    check("telemetry anomalies", TelemetryAnomalies, { params: {}, query: window, body: null }),
    check("diagnose goal", TelemetryDiagnose, { params: { target: goalId }, query: {}, body: null }),
    ...workflowIds.map((id) =>
      check(`diagnose workflow ${id}`, TelemetryDiagnose, { params: { target: id }, query: {}, body: null }),
    ),
    check("journal", JournalList, { params: {}, query: { tail: true }, body: null }),
  ];
};

const sessionChecks = async (desk: DeskClient): Promise<Check[]> => {
  const sessions = await desk.call(SessionList, { params: {}, query: { limit: 200 }, body: null });
  const checks: Check[] = [check("sessions", SessionList, { params: {}, query: { limit: 200 }, body: null })];
  for (const item of sessions.items) {
    const params = { id: item.id };
    checks.push(
      check(`session ${item.id}`, SessionGet, { params, query: {}, body: null }),
      check(`blocks ${item.id}`, SessionBlocks, { params, query: { tail: true }, body: null }),
      check(`calls ${item.id}`, TelemetryCalls, { params, query: {}, body: null }),
      check(`diagnose session ${item.id}`, TelemetryDiagnose, { params: { target: item.id }, query: {}, body: null }),
    );
    const blocks = await desk.call(SessionBlocks, { params, query: { tail: true }, body: null });
    const turn = blocks.items[0]?.turn_id;
    if (turn !== undefined) {
      checks.push(check(`raw ${item.id}/${turn}`, TurnRaw, { params: { id: item.id, turn }, query: {}, body: null }));
    }
  }
  const docs = await desk.call(DocList, { params: {}, query: {}, body: null });
  checks.push(check("docs", DocList, { params: {}, query: {}, body: null }));
  const first = docs.items[0]?.name;
  if (first !== undefined) {
    checks.push(check(`doc ${first}`, DocRead, { params: {}, query: { name: first }, body: null }));
  }
  return checks;
};

const describeFailure = (error: unknown): string =>
  error instanceof ContractError ? `ContractError ${JSON.stringify(error.issues)}` : String(error);

export const schemas = defineWalk("schemas", async ({ instance, log }) => {
  const seeded = await seed(instance);
  const failures: string[] = [];
  const planes = [
    { mode: "control", url: instance.urls.control },
    { mode: "readonly", url: instance.urls.readonly },
  ] as const;
  for (const plane of planes) {
    const desk = deskFor(plane.url, plane.mode, log);
    const checks = [...fixedChecks(seeded, Date.now()), ...(await sessionChecks(desk))].filter((item) =>
      item.route.planes.includes(plane.mode),
    );
    const covered = new Set<AnyRoute>();
    let passed = 0;
    for (const item of checks) {
      try {
        await item.run(desk);
        passed += 1;
        covered.add(item.route);
      } catch (error) {
        failures.push(`${plane.mode} ${item.label}: ${describeFailure(error)}`);
      }
    }
    const applicable = Object.entries(READ_ROUTES).filter(([, route]) => route.planes.includes(plane.mode));
    const uncovered = applicable.filter(([, route]) => !covered.has(route)).map(([name]) => name);
    for (const name of uncovered) {
      failures.push(`${plane.mode} ${name}: no request passed its schema on this plane`);
    }
    log(
      `schemas: ${plane.mode} ${passed}/${checks.length} requests, ${applicable.length - uncovered.length}/${applicable.length} read routes passed their schema`,
    );
  }
  if (failures.length > 0) {
    throw new Error(`schema mismatches against the real backend:\n  ${failures.join("\n  ")}`);
  }
});
