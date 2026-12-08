import { z } from "zod";
import { attributeOf } from "./drive.ts";
import type { Instance } from "./instance.ts";
import type { Page } from "./page.ts";
import { controlJson, runSteps } from "./sessions.ts";
import type { Turn } from "./sessions.ts";
import { poll } from "./time.ts";

export const LONG_LINES = 1500;

const WINDOWS = process.platform === "win32";

export const TICKING = WINDOWS
  ? 'for ($i = 1; $i -le 600; $i++) { "tick $i"; Start-Sleep -Milliseconds 200 }'
  : 'for i in $(seq 1 600); do echo "tick $i"; sleep 0.2; done';

export const LONG = WINDOWS
  ? `1..${LONG_LINES} | ForEach-Object { 'row {0:D4} of the long job log' -f $_ }`
  : `for i in $(seq -w 1 ${LONG_LINES}); do echo "row $i of the long job log"; done`;

export const longRow = (index: number): string => `row ${String(index).padStart(4, "0")} of the long job log`;

const Jobs = z.looseObject({ items: z.array(z.looseObject({ id: z.string(), state: z.string(), command: z.string() })) });

export const startJob = (instance: Instance, session: string, command: string): Promise<Turn> =>
  runSteps(instance, session, [{ mcp_call: { name: "run", arguments: { command, wait_s: 0 } } }, { end: "end_turn" }]);

export const jobIn = (instance: Instance, session: string, command: string, state: string): Promise<string> =>
  poll(`a job of session ${session} running ${command.slice(0, 24)}… reaching ${state}`, 60_000, async () => {
    const jobs = Jobs.parse(await controlJson(instance, "GET", `/api/jobs?session_id=${session}`));
    return jobs.items.find((job) => job.command === command && job.state === state)?.id ?? null;
  });

export const jobLog = (id: string): string => `[data-job-log="${id}"]`;

export const numberOf = async (page: Page, selector: string, name: string): Promise<number> => {
  const value = await attributeOf(page, selector, name);
  if (value === null) {
    throw new Error(`${selector} has no ${name}`);
  }
  return Number(value);
};

export const logGrows = (id: string, from: number): string =>
  `Number(document.querySelector('${jobLog(id)}')?.getAttribute("data-end")) > ${from}`;

const Scroll = z.strictObject({ top: z.number(), height: z.number(), client: z.number(), pinned: z.string().nullable() });

export type Scroll = z.output<typeof Scroll>;

export const logScroll = (page: Page, id: string): Promise<Scroll> =>
  page.evaluate(
    `(() => {
      const element = document.querySelector('${jobLog(id)} [role="log"]');
      if (element === null) throw new Error("the job log has no scroller");
      return { top: element.scrollTop, height: element.scrollHeight, client: element.clientHeight, pinned: element.getAttribute("data-pinned") };
    })()`,
    Scroll,
  );

export const scrollLog = (page: Page, id: string, where: "top" | "bottom"): Promise<true> =>
  page.evaluate(
    `(() => {
      const element = document.querySelector('${jobLog(id)} [role="log"]');
      if (element === null) throw new Error("the job log has no scroller");
      element.scrollTop = ${where === "top" ? "0" : "element.scrollHeight"};
      return true;
    })()`,
    z.literal(true),
  );

export const edgeLine = (id: string, edge: "first" | "last", text: string): string =>
  `(() => {
    const rows = [...document.querySelectorAll('${jobLog(id)} pre[data-line]')].sort((a, b) => Number(a.getAttribute("data-line")) - Number(b.getAttribute("data-line")));
    return rows.${edge === "first" ? "at(0)" : "at(-1)"}?.textContent.trim() === ${JSON.stringify(text)};
  })()`;
