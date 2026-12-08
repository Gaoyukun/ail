import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { launchBrowser, resolveBrowser } from "../lib/cdp.ts";
import type { Browser } from "../lib/cdp.ts";
import { NARROW } from "../lib/drive.ts";
import { DESKTOP, openPage } from "../lib/page.ts";
import { keepShellState, startVersion } from "./desk.ts";
import type { Version } from "./desk.ts";
import { drive } from "./drive.ts";
import type { Failure } from "./drive.ts";
import { PAGES } from "./pages.ts";
import type { LookPage, ViewportName } from "./pages.ts";
import { VERSIONS, clean, writeReport } from "./report.ts";
import type { Row, Shot, VersionId } from "./report.ts";
import { seedData } from "./seed.ts";

const USAGE =
  "usage: npm --prefix web run look -- --old <v0.1.1-rc ail> --new <candidate ail> --agent <mock-acp-agent> --out <dir> [--only <page>,...] [--viewports desktop,narrow] [--edge <browser>] [--instance dev-<task>]";

const VIEWPORTS = Object.freeze({ desktop: DESKTOP, narrow: NARROW });

export const LANGUAGE: readonly string[] = Object.freeze(["--lang=zh-CN", "--accept-lang=zh-CN"]);

interface Args {
  readonly old: string;
  readonly candidate: string;
  readonly agent: string;
  readonly out: string;
  readonly edge: string;
  readonly instance: string;
  readonly pages: readonly LookPage[];
  readonly viewports: readonly ViewportName[];
}

const FLAGS = Object.freeze(["--old", "--new", "--agent", "--out", "--only", "--viewports", "--edge", "--instance"]);

const list = (value: string): string[] => value.split(",").map((item) => item.trim()).filter((item) => item !== "");

const existing = (value: string | undefined, flag: string): string => {
  if (value === undefined) {
    throw new Error(`${flag} is missing\n${USAGE}`);
  }
  const absolute = resolve(process.env["INIT_CWD"] ?? process.cwd(), value);
  if (!existsSync(absolute)) {
    throw new Error(`${flag} ${absolute} does not exist\n${USAGE}`);
  }
  return absolute;
};

const parseArgs = (argv: readonly string[]): Args => {
  const given = new Map<string, string>();
  for (let index = 0; index < argv.length; index += 2) {
    const flag = argv[index] ?? "";
    const value = argv[index + 1];
    if (!FLAGS.includes(flag) || value === undefined || given.has(flag)) {
      throw new Error(`unexpected argument ${flag}${value === undefined ? " without a value" : ""}\n${USAGE}`);
    }
    given.set(flag, value);
  }
  const out = given.get("--out");
  if (out === undefined) {
    throw new Error(`--out is missing\n${USAGE}`);
  }
  const instance = given.get("--instance") ?? "dev-look";
  if (!/^dev-[a-z0-9-]+$/.test(instance)) {
    throw new Error(`--instance must look like dev-<task>, got ${instance}`);
  }
  const only = list(given.get("--only") ?? "");
  const unknown = only.filter((id) => !PAGES.some((page) => page.id === id));
  if (unknown.length > 0) {
    throw new Error(`unknown page(s) ${unknown.join(", ")}; known: ${PAGES.map((page) => page.id).join(", ")}`);
  }
  const viewports = list(given.get("--viewports") ?? "desktop,narrow");
  const wrong = viewports.filter((name) => name !== "desktop" && name !== "narrow");
  if (wrong.length > 0 || viewports.length === 0) {
    throw new Error(`--viewports takes desktop and/or narrow, got ${viewports.join(",")}`);
  }
  return {
    old: existing(given.get("--old"), "--old"),
    candidate: existing(given.get("--new"), "--new"),
    agent: existing(given.get("--agent"), "--agent"),
    out: resolve(process.env["INIT_CWD"] ?? process.cwd(), out),
    edge: resolveBrowser(given.get("--edge") ?? null),
    instance,
    pages: only.length === 0 ? PAGES : PAGES.filter((page) => only.includes(page.id)),
    viewports: viewports.filter((name): name is ViewportName => name === "desktop" || name === "narrow"),
  };
};

const describe = (error: unknown): string => (error instanceof Error ? (error.stack ?? error.message) : String(error));

interface Cell {
  readonly page: LookPage;
  readonly viewport: ViewportName;
}

const capture = async (browser: Browser, base: string, cell: Cell, version: VersionId, out: string): Promise<Shot> => {
  const tab = await openPage(browser, VIEWPORTS[cell.viewport], true);
  try {
    await tab.send("Emulation.setLocaleOverride", { locale: "zh-CN" });
    const run = drive(tab, base, cell.viewport === "narrow");
    const file = `${version}/${cell.viewport}/${cell.page.id}.png`;
    let failure: Failure | null = null;
    try {
      await cell.page.run(run.driver);
    } catch (error) {
      failure = run.failure(error);
    }
    try {
      await run.screenshot(join(out, file));
    } catch (error) {
      const reason = `the screenshot failed: ${error instanceof Error ? error.message : String(error)}`;
      failure = failure === null ? { step: run.trail().length + 1, action: "screenshot", reason } : { ...failure, reason: `${failure.reason}; ${reason}` };
      return { status: "failed", file: null, failure, console: tab.problems(), steps: run.trail() };
    }
    return { status: failure === null ? "ok" : "failed", file, failure, console: tab.problems(), steps: run.trail() };
  } finally {
    await tab.close();
  }
};

const unstarted = (reason: string): Shot => ({
  status: "failed",
  file: null,
  failure: { step: 0, action: "start the desk", reason },
  console: [],
  steps: [],
});

const runVersion = async (
  args: Args,
  version: VersionId,
  cells: readonly Cell[],
  start: () => Promise<Version>,
  log: (line: string) => void,
): Promise<Shot[]> => {
  let running: Version;
  try {
    running = await start();
  } catch (error) {
    log(`${version}: the desk did not start: ${describe(error)}`);
    return cells.map(() => unstarted(describe(error)));
  }
  const shots: Shot[] = [];
  let completed = false;
  try {
    const restore = version === "candidate" ? await keepShellState(running.desk) : null;
    const browser = launchBrowser(args.edge, LANGUAGE);
    log(`${version}: browser started, pid ${browser.pid}`);
    try {
      for (const cell of cells) {
        const restored = restore === null ? [] : await restore();
        if (restored.length > 0) {
          log(`${version} ${cell.viewport}/${cell.page.id}: shell state back to the first group's (${restored.join(", ")})`);
        }
        const shot = await capture(browser, running.desk.urls.control, cell, version, args.out);
        shots.push(shot);
        const problems = shot.console.length === 0 ? "" : `, ${shot.console.length} console problem(s)`;
        log(
          shot.failure === null
            ? `${version} ${cell.viewport}/${cell.page.id}: ok${problems}`
            : `${version} ${cell.viewport}/${cell.page.id}: FAILED at step ${shot.failure.step} (${shot.failure.action}): ${shot.failure.reason}${problems}`,
        );
      }
    } finally {
      await browser.close();
    }
    completed = true;
  } finally {
    await running.stop(!completed);
  }
  return shots;
};

export const look = async (argv: readonly string[]): Promise<number> => {
  const log = (line: string): void => {
    console.log(`[look] ${line}`);
  };
  const args = parseArgs(argv);
  const started = new Date();
  const cells: Cell[] = args.viewports.flatMap((viewport) =>
    args.pages.filter((page) => page.viewports.includes(viewport)).map((page) => ({ page, viewport })),
  );
  mkdirSync(args.out, { recursive: true });
  const work = mkdtempSync(join(tmpdir(), `ail-look-${args.instance}-`));
  log(`${cells.length} group(s) into ${args.out}; work in ${work}`);
  try {
    const seed = join(work, "seed");
    const { session } = await seedData({
      binary: args.candidate,
      agent: args.agent,
      root: seed,
      logs: join(work, "logs", "seed"),
      name: args.instance,
      log,
    });
    log(`seeded with the candidate binary in ${seed}`);
    const shots = new Map<VersionId, Shot[]>();
    for (const version of VERSIONS) {
      const binary = version === "v0.1.1-rc" ? args.old : args.candidate;
      const start = () =>
        startVersion({
          binary,
          agent: args.agent,
          seed,
          root: join(work, version),
          logs: join(work, "logs", version),
          name: args.instance,
          session,
          log,
        });
      shots.set(version, await runVersion(args, version, cells, start, log));
    }
    const rows: Row[] = cells.map((cell, index) => {
      const of = (version: VersionId): Shot => {
        const shot = shots.get(version)?.[index];
        if (shot === undefined) {
          throw new Error(`no shot of ${version} for ${cell.viewport}/${cell.page.id}`);
        }
        return shot;
      };
      return { page: cell.page.id, title: cell.page.title, viewport: cell.viewport, versions: { "v0.1.1-rc": of("v0.1.1-rc"), candidate: of("candidate") } };
    });
    writeReport(args.out, { old: args.old, candidate: args.candidate, agent: args.agent }, started, rows);
    for (const version of VERSIONS) {
      const failed = rows.filter((row) => row.versions[version].status === "failed").length;
      const problems = rows.reduce((sum, row) => sum + row.versions[version].console.length, 0);
      log(`${version}: ${rows.length - failed}/${rows.length} captured, ${failed} failed, ${problems} console problem(s)`);
    }
    log(`report: ${join(args.out, "index.html")}`);
    return clean(rows) ? 0 : 1;
  } finally {
    rmSync(work, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  }
};
