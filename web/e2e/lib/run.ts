import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { launchBrowser, resolveBrowser } from "./cdp.ts";
import { startInstance } from "./instance.ts";
import { DESKTOP, openPage } from "./page.ts";
import type { Page, Viewport } from "./page.ts";
import type { Walk } from "./walk.ts";

const USAGE =
  "usage: npm --prefix web run e2e -- <ail binary> [--instance dev-<task>] [--edge <browser executable>] [--walk <name>]...";

interface Args {
  readonly binary: string;
  readonly agent: string;
  readonly edge: string;
  readonly instance: string;
  readonly walks: readonly string[];
}

const parseArgs = (argv: readonly string[]): Args => {
  let binary: string | null = null;
  let edge: string | null = null;
  let instance = "dev-e2e";
  const walks: string[] = [];
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index] ?? "";
    const value = argv[index + 1];
    if (arg === "--edge" || arg === "--instance" || arg === "--walk") {
      if (value === undefined) {
        throw new Error(`${arg} needs a value\n${USAGE}`);
      }
      if (arg === "--edge") {
        edge = value;
      } else if (arg === "--instance") {
        instance = value;
      } else {
        walks.push(value);
      }
      index += 1;
    } else if (!arg.startsWith("--") && binary === null) {
      binary = arg;
    } else {
      throw new Error(`unexpected argument ${arg}\n${USAGE}`);
    }
  }
  if (binary === null) {
    throw new Error(`the ail binary is missing\n${USAGE}`);
  }
  if (!/^dev-[a-z0-9-]+$/.test(instance)) {
    throw new Error(`--instance must look like dev-<task>, got ${instance}`);
  }
  const absolute = resolve(process.env["INIT_CWD"] ?? process.cwd(), binary);
  if (!existsSync(absolute)) {
    throw new Error(`the ail binary ${absolute} does not exist\n${USAGE}`);
  }
  const agent = join(dirname(absolute), process.platform === "win32" ? "mock-acp-agent.exe" : "mock-acp-agent");
  if (!existsSync(agent)) {
    throw new Error(
      `the mock ACP agent ${agent} does not exist; build it next to the ail binary with cargo build -p ail-testkit --bin mock-acp-agent\n${USAGE}`,
    );
  }
  return { binary: absolute, agent, edge: resolveBrowser(edge), instance, walks };
};

const chosen = (all: readonly Walk[], names: readonly string[]): readonly Walk[] => {
  const unknown = names.filter((name) => !all.some((walk) => walk.name === name));
  if (unknown.length > 0) {
    throw new Error(`unknown walk(s) ${unknown.join(", ")}; known: ${all.map((walk) => walk.name).join(", ")}\n${USAGE}`);
  }
  return names.length === 0 ? all : all.filter((walk) => names.includes(walk.name));
};

const sameOrigin = (pageUrl: string, requestUrl: string): boolean => {
  const page = new URL(pageUrl);
  const target = new URL(requestUrl);
  if (target.protocol === "data:" || target.protocol === "blob:") {
    return true;
  }
  const scheme = target.protocol === "ws:" ? "http:" : target.protocol === "wss:" ? "https:" : target.protocol;
  return scheme === page.protocol && target.host === page.host;
};

const offences = (page: Page): string[] => [
  ...page.problems(),
  ...page
    .requests()
    .filter((url) => !sameOrigin(page.url(), url))
    .map((url) => `cross-origin request from ${page.url()}: ${url}`),
];

const describe = (error: unknown): string => (error instanceof Error ? (error.stack ?? error.message) : String(error));

export const runWalks = async (argv: readonly string[], all: readonly Walk[]): Promise<number> => {
  const log = (line: string): void => {
    console.log(`[e2e] ${line}`);
  };
  const args = parseArgs(argv);
  const walks = chosen(all, args.walks);
  const instance = await startInstance({ binary: args.binary, agent: args.agent, name: args.instance, log });
  let failed = 0;
  try {
    const browser = launchBrowser(args.edge);
    log(`browser started, pid ${browser.pid}`);
    try {
      for (const walk of walks) {
        const pages: Page[] = [];
        const open = async (url: string, viewport: Viewport = DESKTOP): Promise<Page> => {
          const page = await openPage(browser, viewport);
          pages.push(page);
          await page.navigate(url);
          return page;
        };
        try {
          await walk.run({ instance, open, log });
          const found = pages.flatMap(offences);
          if (found.length > 0) {
            throw new Error(`console problems or cross-origin requests:\n  ${found.join("\n  ")}`);
          }
          log(`walk ${walk.name} passed`);
        } catch (error) {
          failed += 1;
          log(`walk ${walk.name} FAILED: ${describe(error)}`);
        } finally {
          for (const page of pages) {
            await page.close();
          }
        }
      }
    } finally {
      await browser.close();
    }
  } catch (error) {
    failed += 1;
    log(`e2e run FAILED: ${describe(error)}`);
  } finally {
    await instance.stop(failed > 0);
  }
  log(failed === 0 ? `all ${walks.length} walk(s) passed` : `${failed} failure(s)`);
  return failed === 0 ? 0 : 1;
};
