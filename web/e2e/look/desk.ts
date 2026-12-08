import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { z } from "zod";
import { controlOk, mockHarnessEnv, processGroup, startDaemon, startDesk, writeMockScenario } from "../lib/instance.ts";
import type { Desk } from "../lib/instance.ts";
import { runMessage } from "../lib/sessions.ts";
import { poll } from "../lib/time.ts";
import { CLIENTS, LIVE_JOB_MESSAGE, LIVE_JOB_REPLY, MAIN_CLIENT } from "./fixture.ts";
import { clientDirs } from "./seed.ts";

const TICKING =
  process.platform === "win32"
    ? 'for ($i = 1; $i -le 900; $i++) { "live tick $i"; Start-Sleep -Milliseconds 3000 }'
    : 'for i in $(seq 1 900); do echo "live tick $i"; sleep 3; done';

const Opened = z.looseObject({ id: z.string() });
const Jobs = z.looseObject({ items: z.array(z.looseObject({ id: z.string(), state: z.string(), session_id: z.string() })) });

const pointDaemon = (stateDir: string, joinPort: number, projectsDir: string): void => {
  const file = join(stateDir, "daemon.toml");
  const lines = readFileSync(file, "utf8").split(/\r?\n/);
  const desk = lines.findIndex((line) => /^\s*desk\s*=/.test(line));
  const projects = lines.findIndex((line) => /^\s*projects_dir\s*=/.test(line));
  if (desk === -1 || projects === -1) {
    throw new Error(`${file} names no desk or projects_dir:\n${lines.join("\n")}`);
  }
  lines[desk] = `desk = "127.0.0.1:${joinPort}"`;
  lines[projects] = `projects_dir = ${JSON.stringify(projectsDir)}`;
  writeFileSync(file, lines.join("\n"));
};

const expectNoUiBundles = (dataDir: string): void => {
  const bundles = join(dataDir, "ui-bundles");
  const found = existsSync(bundles) ? readdirSync(bundles) : [];
  if (found.length > 0) {
    throw new Error(`${bundles} is not empty (${found.join(", ")}); both versions must render the copy without plugin UI bundles`);
  }
};

const openTerminal = async (desk: Desk): Promise<void> => {
  const answer = await desk.control("POST", "/api/terminals", { client: MAIN_CLIENT, cols: 100, rows: 28 });
  if (answer.status !== 200 && answer.status !== 201) {
    throw new Error(`POST /api/terminals answered ${answer.status}: ${answer.text}`);
  }
  Opened.parse(JSON.parse(answer.text));
};

const startJob = async (desk: Desk, session: string): Promise<string> => {
  await runMessage(desk, session, LIVE_JOB_MESSAGE);
  return poll(`the live job of session ${session} running`, 60_000, async () => {
    const jobs = Jobs.parse(await controlOk(desk, "GET", "/api/jobs?limit=50", undefined));
    return jobs.items.find((job) => job.session_id === session && job.state === "running")?.id ?? null;
  });
};

const Job = z.looseObject({ state: z.string() });

const killJob = async (desk: Desk, job: string): Promise<void> => {
  const answer = await desk.control("POST", `/api/jobs/${job}/kill`, {});
  if (answer.status !== 202) {
    throw new Error(`POST /api/jobs/${job}/kill answered ${answer.status}: ${answer.text}`);
  }
  await poll(`job ${job} ending after the kill`, 30_000, async () =>
    Job.parse(await controlOk(desk, "GET", `/api/jobs/${job}`, undefined)).state === "running" ? null : true,
  );
};

const ShellState = z.looseObject({ entries: z.array(z.looseObject({ object: z.string(), key: z.string(), value: z.json() })) });

const readShellState = async (desk: Desk): Promise<Map<string, string>> => {
  const { entries } = ShellState.parse(await controlOk(desk, "GET", "/api/state/shell", undefined));
  return new Map(entries.map((entry) => [`${entry.object}/${entry.key}`, JSON.stringify(entry.value)]));
};

export const keepShellState = async (desk: Desk): Promise<() => Promise<readonly string[]>> => {
  const first = await readShellState(desk);
  return async () => {
    const now = await readShellState(desk);
    const changed: string[] = [];
    for (const key of now.keys()) {
      if (!first.has(key)) {
        await controlOk(desk, "DELETE", `/api/state/shell/${key}`, undefined);
        changed.push(key);
      }
    }
    for (const [key, value] of first) {
      if (now.get(key) !== value) {
        await controlOk(desk, "PUT", `/api/state/shell/${key}`, { value: JSON.parse(value) as unknown });
        changed.push(key);
      }
    }
    return changed;
  };
};

export interface Version {
  readonly desk: Desk;
  readonly stop: (failed: boolean) => Promise<void>;
}

export interface VersionOptions {
  readonly binary: string;
  readonly agent: string;
  readonly seed: string;
  readonly root: string;
  readonly logs: string;
  readonly name: string;
  readonly session: string;
  readonly log: (line: string) => void;
}

export const startVersion = async (options: VersionOptions): Promise<Version> => {
  const { binary, agent, seed, root, logs, name, session, log } = options;
  cpSync(seed, root, { recursive: true });
  expectNoUiBundles(join(root, "desk"));
  mkdirSync(logs, { recursive: true });
  const group = processGroup(binary, logs, log);
  let live: { readonly desk: Desk; readonly job: string } | null = null;
  const stop = async (failed: boolean): Promise<void> => {
    try {
      if (live !== null) {
        await killJob(live.desk, live.job);
      }
    } finally {
      await group.stop(failed);
    }
  };
  try {
    const desk = await startDesk(group, join(root, "desk"), name);
    const env = mockHarnessEnv(root, agent);
    writeMockScenario(root, {
      prompt_steps: false,
      turn: [
        { mcp_call: { name: "run", arguments: { command: TICKING, wait_s: 0 } } },
        { agent_message_chunk: LIVE_JOB_REPLY },
        { end: "end_turn" },
      ],
    });
    for (const client of CLIENTS) {
      const dirs = clientDirs(root, client);
      pointDaemon(dirs.stateDir, desk.joinPort, dirs.projectsDir);
      await startDaemon(group, desk, dirs, name, env);
    }
    await openTerminal(desk);
    live = { desk, job: await startJob(desk, session) };
    log(`live terminal on ${MAIN_CLIENT} and job ${live.job} in session ${session}`);
    return { desk, stop };
  } catch (error) {
    await stop(true);
    throw error;
  }
};
