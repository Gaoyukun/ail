import { execFileSync, spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { closeSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { request as httpRequest } from "node:http";
import { createServer } from "node:net";
import type { Server } from "node:net";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import { z } from "zod";
import { poll, within } from "./time.ts";

export const MAIN_CLIENT = "workstation";

export const WALK_SHORTCUT = "walk-hello";

const READY_TIMEOUT_MS = 60_000;

export interface Planes {
  readonly control: string;
  readonly readonly: string;
  readonly share: string;
}

export interface HttpAnswer {
  readonly status: number;
  readonly text: string;
}

export interface PluginRepo {
  readonly name: string;
  readonly files: Readonly<Record<string, string>>;
}

export interface Instance {
  readonly name: string;
  readonly urls: Planes;
  readonly control: (method: string, path: string, body: unknown) => Promise<HttpAnswer>;
  readonly addPlugins: (plugins: readonly PluginRepo[], listed: readonly string[]) => Promise<void>;
  readonly stop: (failed: boolean) => Promise<void>;
}

export interface InstanceOptions {
  readonly binary: string;
  readonly agent: string;
  readonly name: string;
  readonly log: (line: string) => void;
}

const mockScenarioFile = (root: string): string => join(root, "agents", "mock-agent.json");

export const writeMockScenario = (root: string, steps: Readonly<Record<string, unknown>>): void => {
  writeFileSync(
    mockScenarioFile(root),
    JSON.stringify({
      wire_log: join(root, "agents", "mock-agent.wire.jsonl"),
      prompt_steps: true,
      envelope_steps: [{ end: "end_turn" }],
      config_options: [
        { id: "mode", category: "mode", values: ["bypassPermissions", "default"] },
        { id: "model", category: "model", values: ["m1", "m2"] },
        { id: "effort", category: "thought_level", values: ["low", "high"] },
      ],
      ...steps,
    }),
  );
};

export const mockHarnessEnv = (root: string, agent: string): NodeJS.ProcessEnv => {
  const dir = join(root, "agents");
  const bin = join(dir, "bin");
  const home = join(dir, "home");
  mkdirSync(bin, { recursive: true });
  mkdirSync(home, { recursive: true });
  const scenario = mockScenarioFile(root);
  writeMockScenario(root, {});
  if (process.platform === "win32") {
    writeFileSync(
      join(bin, "npx.cmd"),
      `@echo off\r\nif "%~1"=="--version" (\r\n  echo 10.9.0\r\n  exit /b 0\r\n)\r\n"${agent}" %*\r\n`,
    );
  } else {
    writeFileSync(join(bin, "npx"), `#!/bin/sh\nif [ "$1" = --version ]; then echo 10.9.0; exit 0; fi\nexec '${agent}' "$@"\n`, {
      mode: 0o755,
    });
  }
  const path = Object.entries(process.env).find(([key]) => key.toUpperCase() === "PATH");
  if (path?.[1] === undefined) {
    throw new Error("PATH is not set; the mock harness shim cannot be put in front of it");
  }
  return {
    ...process.env,
    [path[0]]: `${bin}${delimiter}${path[1]}`,
    MOCK_ACP_SCENARIO: scenario,
    [process.platform === "win32" ? "USERPROFILE" : "HOME"]: home,
  };
};

const JoinCode = z.looseObject({ code: z.string().min(1) });
const Clients = z.looseObject({ items: z.array(z.looseObject({ name: z.string(), online: z.boolean() })) });

const PLUGIN_SCRIPT = `process.stdout.write("step " + process.argv.slice(2).join(" ") + "\\n");\n`;

const pluginYaml = (node: string): string =>
  [
    "version: 1",
    "roles:",
    "  - name: step",
    "    executor: script",
    `    script: {mode: exit_code, argv: [${JSON.stringify(node)}, '{plugin}/scripts/step.mjs'], timeout_s: 60}`,
    "    permissions: []",
    "workflows:",
    "  - name: script-flow",
    "    role_class: worker",
    "    graph: execute",
    "    closing_mode: none",
    "    budget_exempt: true",
    "    chain:",
    "      - {node: run, role: step}",
    "goals:",
    "  - name: two-step",
    "    input_schema: {type: object, properties: {}, additionalProperties: false}",
    "    nodes:",
    "      - {id: n1, workflow: script-flow}",
    "      - {id: n2, workflow: script-flow, depends_on: [n1]}",
    "",
  ].join("\n");

interface Project {
  readonly name: string;
  readonly remote: string;
}

const mainYaml = (plugins: readonly Project[]): string =>
  [
    "version: 1",
    "projects:",
    "  - {name: main, kind: main}",
    ...plugins.map(
      (plugin) => `  - {name: ${plugin.name}, kind: plugin, remote: ${JSON.stringify(plugin.remote.replaceAll("\\", "/"))}}`,
    ),
    "shortcuts:",
    `  - {name: ${WALK_SHORTCUT}, project: main, argv: [${[process.execPath, "-e", "process.stdout.write('walk shortcut ran')"].map((arg) => JSON.stringify(arg)).join(", ")}], timeout_s: 60}`,
    "",
  ].join("\n");

const UiPlugins = z.looseObject({ plugins: z.array(z.looseObject({ id: z.string() })) });

const listen = (server: Server): Promise<number> => {
  const { promise, resolve, reject } = Promise.withResolvers<number>();
  server.once("error", reject);
  server.listen(0, "127.0.0.1", () => {
    const address = server.address();
    if (address === null || typeof address === "string") {
      reject(new Error("could not read a free loopback port"));
      return;
    }
    resolve(address.port);
  });
  return promise;
};

export const freePorts = async (count: number): Promise<number[]> => {
  const servers = Array.from({ length: count }, () => createServer());
  const ports = await Promise.all(servers.map(listen));
  await Promise.all(
    servers.map((server) => {
      const { promise, resolve } = Promise.withResolvers<void>();
      server.close(() => resolve());
      return promise;
    }),
  );
  return ports;
};

const send = (url: string, method: string, body: unknown): Promise<HttpAnswer> => {
  const payload = body === undefined ? null : JSON.stringify(body);
  const { promise, resolve, reject } = Promise.withResolvers<HttpAnswer>();
  const outgoing = httpRequest(
    url,
    {
      method,
      headers: payload === null ? {} : { "content-type": "application/json", "content-length": Buffer.byteLength(payload) },
    },
    (incoming) => {
      const chunks: Buffer[] = [];
      incoming.on("data", (chunk: Buffer) => chunks.push(chunk));
      incoming.on("error", reject);
      incoming.on("end", () => resolve({ status: incoming.statusCode ?? 0, text: Buffer.concat(chunks).toString("utf8") }));
    },
  );
  outgoing.on("error", reject);
  outgoing.end(payload ?? undefined);
  return promise;
};

const git = (cwd: string, args: readonly string[]): string =>
  execFileSync(
    "git",
    ["-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid", "-c", "commit.gpgsign=false", ...args],
    { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] },
  ).trim();

export const commitFiles = (dir: string, files: Readonly<Record<string, string>>, message: string): void => {
  for (const [path, content] of Object.entries(files)) {
    const file = join(dir, path);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, content);
  }
  git(dir, ["add", "-A"]);
  git(dir, ["commit", "-q", "-m", message]);
};

export const commitRepo = (dir: string, files: Readonly<Record<string, string>>, message: string): void => {
  mkdirSync(dir, { recursive: true });
  git(dir, ["init", "-q", "-b", "main"]);
  commitFiles(dir, files, message);
};

const tail = (file: string): string => readFileSync(file, "utf8").slice(-4000);

export interface Launched {
  readonly label: string;
  readonly child: ChildProcess;
  readonly logFile: string;
  readonly exit: Promise<string>;
}

type Outcome<T> =
  | { readonly kind: "value"; readonly value: T }
  | { readonly kind: "error"; readonly error: unknown }
  | { readonly kind: "exit"; readonly reason: string };

export const whileRunning = async <T>(entry: Launched, work: Promise<T>): Promise<T> => {
  const outcome = await Promise.race([
    work.then(
      (value): Outcome<T> => ({ kind: "value", value }),
      (error: unknown): Outcome<T> => ({ kind: "error", error }),
    ),
    entry.exit.then((reason): Outcome<T> => ({ kind: "exit", reason })),
  ]);
  if (outcome.kind === "value") {
    return outcome.value;
  }
  throw outcome.kind === "error" ? outcome.error : new Error(`${outcome.reason}; log tail: ${tail(entry.logFile)}`);
};

export interface ProcessGroup {
  readonly binary: string;
  readonly launch: (label: string, args: readonly string[], env?: NodeJS.ProcessEnv) => Launched;
  readonly stop: (failed: boolean) => Promise<void>;
}

export const processGroup = (binary: string, logDir: string, log: (line: string) => void): ProcessGroup => {
  const running: Launched[] = [];
  const launch = (label: string, args: readonly string[], env: NodeJS.ProcessEnv = process.env): Launched => {
    const logFile = join(logDir, `${label}.log`);
    const fd = openSync(logFile, "a");
    const child = spawn(binary, args, { stdio: ["ignore", fd, fd], windowsHide: true, env });
    closeSync(fd);
    const exit = new Promise<string>((resolve) => {
      child.once("error", (error) => resolve(`${label} failed: ${error.message}`));
      child.once("exit", (code, signal) => resolve(`${label} exited (code ${code ?? "none"}, signal ${signal ?? "none"})`));
    });
    if (child.pid === undefined) {
      throw new Error(`could not start ${binary} ${args.join(" ")}`);
    }
    const entry: Launched = { label, child, logFile, exit };
    running.push(entry);
    log(`${label} started, pid ${child.pid}`);
    return entry;
  };
  const stop = async (failed: boolean): Promise<void> => {
    for (const entry of running.splice(0).reverse()) {
      if (entry.child.exitCode === null && entry.child.signalCode === null) {
        entry.child.kill();
        await within(entry.exit, 15_000, `${entry.label} (pid ${entry.child.pid ?? "?"}) stopping`);
      }
      if (failed) {
        log(`--- ${entry.label} log tail ---\n${tail(entry.logFile)}`);
      }
    }
  };
  return Object.freeze({ binary, launch, stop });
};

export interface Desk {
  readonly urls: Planes;
  readonly joinPort: number;
  readonly control: (method: string, path: string, body: unknown) => Promise<HttpAnswer>;
}

export const controlOk = async (desk: Pick<Desk, "control">, method: string, path: string, body: unknown): Promise<unknown> => {
  const answer = await desk.control(method, path, body);
  if (answer.status !== 200) {
    throw new Error(`${method} ${path} answered ${answer.status}: ${answer.text}`);
  }
  const parsed: unknown = JSON.parse(answer.text);
  return parsed;
};

export const startDesk = async (group: ProcessGroup, dataDir: string, name: string): Promise<Desk> => {
  const [control = 0, readonly = 0, share = 0, joinPort = 0] = await freePorts(4);
  const urls: Planes = {
    control: `http://127.0.0.1:${control}/`,
    readonly: `http://127.0.0.1:${readonly}/`,
    share: `http://127.0.0.1:${share}/`,
  };
  mkdirSync(dataDir, { recursive: true });
  writeFileSync(
    join(dataDir, "desk.toml"),
    [
      "[listen]",
      `control = ["127.0.0.1:${control}"]`,
      `readonly = ["127.0.0.1:${readonly}"]`,
      `share = ["127.0.0.1:${share}"]`,
      `join = ["127.0.0.1:${joinPort}"]`,
      "",
    ].join("\n"),
  );
  const callControl = (method: string, path: string, body: unknown): Promise<HttpAnswer> =>
    send(new URL(path, urls.control).toString(), method, body);
  const desk = group.launch("desk", ["desk", "run", "--data-dir", dataDir, "--instance", name]);
  await whileRunning(
    desk,
    poll("the desk control plane answering", READY_TIMEOUT_MS, async () =>
      (await callControl("GET", "/api/capabilities", undefined)).status === 200 ? true : null,
    ),
  );
  return Object.freeze({ urls, joinPort, control: callControl });
};

export interface ClientDirs {
  readonly name: string;
  readonly stateDir: string;
  readonly projectsDir: string;
}

export const joinClient = async (group: ProcessGroup, desk: Desk, client: ClientDirs, name: string): Promise<void> => {
  const { code } = JoinCode.parse(await controlOk(desk, "POST", "/api/join-codes", {}));
  execFileSync(
    group.binary,
    [
      "join",
      `127.0.0.1:${desk.joinPort}`,
      "--code",
      code,
      "--name",
      client.name,
      "--state-dir",
      client.stateDir,
      "--projects-dir",
      client.projectsDir,
      "--instance",
      name,
    ],
    { stdio: ["ignore", "pipe", "pipe"], windowsHide: true },
  );
};

export const startDaemon = async (
  group: ProcessGroup,
  desk: Desk,
  client: ClientDirs,
  name: string,
  env: NodeJS.ProcessEnv,
): Promise<void> => {
  const daemon = group.launch(`daemon-${client.name}`, ["daemon", "run", "--state-dir", client.stateDir, "--instance", name], env);
  await whileRunning(
    daemon,
    poll(`${client.name} online`, READY_TIMEOUT_MS, async () => {
      const clients = Clients.parse(await controlOk(desk, "GET", "/api/clients", undefined));
      return clients.items.some((item) => item.name === client.name && item.online) ? true : null;
    }),
  );
};

export const startInstance = async (options: InstanceOptions): Promise<Instance> => {
  const { binary, agent, name, log } = options;
  const root = mkdtempSync(join(tmpdir(), `ail-e2e-${name}-`));
  const main: ClientDirs = { name: MAIN_CLIENT, stateDir: join(root, "state"), projectsDir: join(root, "projects") };
  const toolsRemote = join(root, "remotes", "tools");
  const group = processGroup(binary, root, log);
  log(`instance ${name} in ${root}`);

  const stop = async (failed: boolean): Promise<void> => {
    await group.stop(failed);
    rmSync(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
    log(`instance ${name} stopped, ${root} removed`);
  };

  try {
    const desk = await startDesk(group, join(root, "desk"), name);
    const { urls, control: callControl } = desk;
    const expectOk = (method: string, path: string, body: unknown): Promise<unknown> => controlOk(desk, method, path, body);
    await joinClient(group, desk, main, name);
    await startDaemon(group, desk, main, name, mockHarnessEnv(root, agent));

    const projects: Project[] = [{ name: "tools", remote: toolsRemote }];
    const mainRepo = join(main.projectsDir, "main");
    commitRepo(toolsRemote, { ".ail/plugin.yaml": pluginYaml(process.execPath), ".ail/scripts/step.mjs": PLUGIN_SCRIPT }, "tools");
    commitRepo(mainRepo, { ".ail/main.yaml": mainYaml(projects) }, "main");
    await expectOk("PUT", "/api/cfg/harness-bindings", { items: [{ scope: "tier", key: "default", harness: "claude" }] });
    await expectOk("PUT", "/api/main-repo", { client: MAIN_CLIENT, name: "main" });
    try {
      await poll("the catalog listing tools/script-flow", READY_TIMEOUT_MS, async () => {
        const answer = await callControl("GET", "/api/catalog", undefined);
        return answer.status === 200 && answer.text.includes("tools/script-flow") ? true : null;
      });
    } catch (error) {
      const mainRepo = await callControl("GET", "/api/main-repo", undefined);
      throw new Error(`${String(error)}; /api/main-repo answered ${mainRepo.status}: ${mainRepo.text}`);
    }
    const addPlugins = async (plugins: readonly PluginRepo[], listed: readonly string[]): Promise<void> => {
      for (const plugin of plugins) {
        const remote = join(root, "remotes", plugin.name);
        commitRepo(remote, plugin.files, plugin.name);
        projects.push({ name: plugin.name, remote });
      }
      commitFiles(mainRepo, { ".ail/main.yaml": mainYaml(projects) }, `add ${plugins.map((plugin) => plugin.name).join(", ")}`);
      await poll(`/api/ui/plugins listing ${listed.join(", ")}`, READY_TIMEOUT_MS, async () => {
        const answer = await callControl("GET", "/api/ui/plugins", undefined);
        if (answer.status !== 200) {
          return null;
        }
        const body: unknown = JSON.parse(answer.text);
        const ids = UiPlugins.parse(body).plugins.map((item) => item.id);
        return listed.every((id) => ids.includes(id)) ? true : null;
      });
      log(`plugins ${listed.join(", ")} listed`);
    };
    log(`instance ${name} ready: control ${urls.control}, readonly ${urls.readonly}, share ${urls.share}`);
    return Object.freeze({ name, urls, control: callControl, addPlugins, stop });
  } catch (error) {
    await stop(true);
    throw error;
  }
};
