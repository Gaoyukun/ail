import { ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { NARROW, attributeOf, click, count, exists, fill, hashParam, swipe } from "./lib/drive.ts";
import { MAIN_CLIENT } from "./lib/instance.ts";
import { closeAllTerminals, listedTerminals, reload, terminalIn, terminalShows, typeLine } from "./lib/terminals.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const SCREENS = "[data-screen]";
const PANEL = '[data-right-panel="terminals"]:not([hidden])';
const NEW = `${PANEL} [data-new-terminal]`;

export const terminals = defineWalk("terminals", async ({ instance, open, log }) => {
  await closeAllTerminals(instance);
  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '[data-right-tab="terminals"]');
  await page.waitFor(exists(`${PANEL} [data-machine-terminals="${MAIN_CLIENT}"]`), 15_000);
  strictEqual(await count(page, `${PANEL} [data-terminal]`), 0, "no terminal is listed before the walk opens one");
  await page.waitFor(exists(`${NEW} [data-machine="${MAIN_CLIENT}"]:not([disabled])`), 15_000);
  strictEqual(await count(page, `${NEW} [data-machine][data-chosen="true"]`), 0, "no machine is chosen before the walk picks one");
  await click(page, `${NEW} [data-machine="${MAIN_CLIENT}"]`);
  await page.waitFor(exists(`${NEW} [data-machine="${MAIN_CLIENT}"][data-chosen="true"]`), 15_000);
  await page.waitFor(exists(`${NEW} button[data-shell]:not([disabled])`), 30_000);
  const shell = await attributeOf(page, `${NEW} button[data-shell]:not([disabled])`, "data-shell");
  if (shell === null) {
    throw new Error("the new terminal step offers no shell");
  }
  await click(page, `${NEW} button[data-shell="${shell}"]`);
  await page.waitFor(`location.hash.startsWith("#view=terminal&")`, 15_000);
  const id = await hashParam(page, "terminal_id");
  if (id === null) {
    throw new Error("creating a terminal opened no terminal tab");
  }
  await page.waitFor(exists(`[data-terminal-screen="${id}"] .xterm`), 15_000);
  await page.waitFor(terminalIn(id, "live"), 30_000);
  await page.waitFor(exists(`${PANEL} [data-machine-terminals="${MAIN_CLIENT}"] [data-terminal="${id}"][data-shown="true"]`), 15_000);
  await page.waitFor(exists(`[data-terminal-head="${id}"] [data-terminal-size]:not([data-terminal-size=""])`), 15_000);
  log(`terminals: opened a ${shell} terminal ${id} on ${MAIN_CLIENT} from the Bash tab; it is listed under its machine and shown`);

  const mark = `e2emark${Date.now().toString(36)}`;
  await typeLine(page, id, `echo ${mark}`);
  await page.waitFor(terminalShows(id, mark, 2), 30_000);
  log("terminals: the echoed mark shows in the terminal");

  const find = `[data-terminal-head="${id}"] input[data-terminal-find]`;
  await fill(page, find, `${mark}missing`);
  await click(page, `[data-terminal-head="${id}"] button[data-find="next"]`);
  await page.waitFor(exists(`[data-terminal-head="${id}"] [data-terminal-not-found]`), 5_000);
  await fill(page, find, mark);
  await click(page, `[data-terminal-head="${id}"] button[data-find="previous"]`);
  strictEqual(await count(page, `[data-terminal-head="${id}"] [data-terminal-not-found]`), 0, "searching for the mark finds it");
  log("terminals: the page search in the second row finds the mark and reports a missing text");

  await reload(page);
  await page.waitFor(terminalIn(id, "live"), 30_000);
  await page.waitFor(terminalShows(id, mark, 2), 15_000);
  log("terminals: after a reload the replay still holds the mark");

  const second = await open(`${instance.urls.control}#view=terminal&terminal_id=${id}`);
  await second.waitFor(terminalIn(id, "live"), 30_000);
  await page.waitFor(terminalIn(id, "replaced"), 15_000);
  await click(page, `[data-terminal-head="${id}"] button[data-reconnect]`);
  await page.waitFor(terminalIn(id, "live"), 30_000);
  await second.waitFor(terminalIn(id, "replaced"), 15_000);
  log("terminals: a second page takes the terminal over and reconnecting takes it back");

  const third = await open(instance.urls.control);
  await third.waitFor(OPEN, 30_000);
  await click(third, '[data-right-tab="terminals"]');
  await third.waitFor(exists(`${PANEL} [data-terminal="${id}"][data-attached="true"][data-shown="false"]`), 15_000);
  await click(third, `${PANEL} button[data-open-terminal="${id}"]`);
  await third.waitFor(exists("[role='dialog'] button[data-variant='primary']"), 5_000);
  strictEqual(await count(third, `[data-terminal-head="${id}"]`), 0, "attaching waits for the answer");
  await click(third, "[role='dialog'] button[data-variant='primary']");
  await third.waitFor(terminalIn(id, "live"), 30_000);
  await page.waitFor(terminalIn(id, "replaced"), 15_000);
  log("terminals: attaching from the Bash list asks first when another page holds the terminal");

  const tablet = await open(instance.urls.control, NARROW);
  await tablet.waitFor(OPEN, 30_000);
  strictEqual(await attributeOf(tablet, SCREENS, "data-screen"), "center");
  await click(tablet, '[data-screen-slot="center"] [data-toggle="right"]');
  await click(tablet, '[data-screen-slot="right"] [data-right-tab="terminals"]');
  await tablet.waitFor(exists(`${PANEL} [data-terminal="${id}"][data-attached="true"][data-shown="false"]`), 15_000);
  strictEqual(await attributeOf(tablet, SCREENS, "data-screen"), "right", "switching the right tab stays on the right screen");
  await click(tablet, `${PANEL} button[data-open-terminal="${id}"]`);
  await tablet.waitFor(exists("[role='dialog'] button[data-variant='primary']"), 5_000);
  await click(tablet, "[role='dialog'] button[data-variant='primary']");
  await tablet.waitFor(terminalIn(id, "live"), 30_000);
  strictEqual(await attributeOf(tablet, SCREENS, "data-screen"), "center", "attaching from the right overlay returns to the center screen");
  await tablet.waitFor(`document.activeElement?.matches('[data-terminal-screen="${id}"] textarea.xterm-helper-textarea') === true`, 5_000);
  log("terminals: on narrow, attaching from the right overlay returns to the center screen and the terminal's textarea has the focus");

  const phone = await open(`${instance.urls.control}#view=terminal&terminal_id=${id}`, NARROW);
  await phone.waitFor(OPEN, 30_000);
  await phone.waitFor(terminalIn(id, "live"), 30_000);
  strictEqual(await attributeOf(phone, SCREENS, "data-screen"), "center");
  for (const dx of [-120, 120]) {
    await swipe(phone, `[data-terminal-screen="${id}"] .xterm`, dx);
    strictEqual(await attributeOf(phone, SCREENS, "data-screen"), "center", `a ${dx}px swipe on the terminal stays on the center screen`);
  }
  log("terminals: narrow swipes on the terminal do not switch screens");

  ok((await count(page, "[data-write]")) > 0, "the control terminal view renders write controls");
  await click(page, `[data-terminal-head="${id}"] button[data-end-terminal="${id}"]`);
  await page.waitFor(exists(`${PANEL} [data-machine-terminals="${MAIN_CLIENT}"]`), 15_000);
  await page.waitFor(`document.querySelector('[data-terminal="${id}"]') === null`, 15_000);
  strictEqual((await listedTerminals(instance)).length, 0, "ending the terminal empties the list");
  await phone.waitFor(terminalIn(id, "exited"), 15_000);
  log("terminals: 结束 in the second row ends the terminal, empties the list and ends the attached tab");

  const readonly = await open(`${instance.urls.readonly}#view=terminal&terminal_id=${id}`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists("[data-terminal-readonly]"), 15_000);
  strictEqual(await readonly.evaluate(`document.querySelector("[data-terminal-readonly]").textContent`, z.string()), "只读面不提供终端");
  strictEqual(await count(readonly, '[data-right-tab="terminals"]'), 0, "the readonly plane has no Bash right tab");
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly terminal view renders no write controls");
  strictEqual(
    readonly.requests().filter((url) => new URL(url).pathname.startsWith("/api/terminals")).length,
    0,
    "the readonly plane makes no terminal request",
  );
  log("terminals: the readonly plane shows only the notice and makes no terminal request");
});
