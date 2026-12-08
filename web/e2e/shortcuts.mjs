import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { click, count, exists } from "./lib/drive.ts";
import { MAIN_CLIENT, WALK_SHORTCUT } from "./lib/instance.ts";
import { controlJson } from "./lib/sessions.ts";
import { poll } from "./lib/time.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PANEL = '[data-right-panel="shortcuts"]';
const COMMAND = `${PANEL} [data-shortcut-host="${MAIN_CLIENT}"] [data-shortcut="${WALK_SHORTCUT}"]`;
const Sessions = z.looseObject({ items: z.array(z.looseObject({ id: z.string(), role: z.string(), project: z.string().nullable() })) });

export const shortcuts = defineWalk("shortcuts", async ({ instance, open, log }) => {
  const runs = async () =>
    Sessions.parse(await controlJson(instance, "GET", "/api/sessions")).items.filter((session) => session.role === `shortcut:${WALK_SHORTCUT}`);
  const before = (await runs()).length;
  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '[data-right-tab="shortcuts"]');
  await page.waitFor(exists(COMMAND), 15_000);
  ok((await count(page, `${PANEL} [data-write]`)) > 0, "the control plane renders the run buttons");
  log(`shortcuts: ${WALK_SHORTCUT} from the main repo is listed under ${MAIN_CLIENT}`);

  const hash = await page.evaluate("location.hash", z.string());
  await click(page, `${COMMAND} button[data-run="${WALK_SHORTCUT}"]`);
  const ran = await poll(`a new ${WALK_SHORTCUT} session`, 15_000, async () => {
    const now = await runs();
    return now.length > before ? now : null;
  });
  strictEqual(ran.every((session) => session.project === "main"), true, "the shortcut runs in the main project");
  await page.waitFor(exists(`${COMMAND}[data-run-state="done"] [data-last-line]`), 30_000);
  strictEqual(
    await page.evaluate(`document.querySelector('${COMMAND} [data-last-line]').textContent`, z.string()),
    "walk shortcut ran",
    "the last line of the output shows under the command",
  );
  strictEqual(await page.evaluate("location.hash", z.string()), hash, "running a shortcut stays where the page was");
  log(`shortcuts: running ${WALK_SHORTCUT} in place shows its state and its last line without leaving the page`);

  const readonly = await open(instance.urls.readonly);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists('[data-region="right"] [data-right-tab="board"]'), 15_000);
  strictEqual(await count(readonly, '[data-right-tab="shortcuts"]'), 0, "the readonly plane has no Script right tab");
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly plane renders no write controls");
  deepStrictEqual(
    readonly.requests().map(pathOf).filter((path) => path.startsWith("/api/shortcuts")),
    [],
    "the readonly plane never asks for shortcuts",
  );
  log("shortcuts: readonly plane has no Shortcuts panel and makes no /api/shortcuts request");
});
