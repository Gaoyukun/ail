import { ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { click, count, exists, fill, goalEnd, hashParam, launchPlaybook } from "./lib/drive.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const TAB = '[data-view="journal"] [data-journal-tab]';
const BAR = '[data-view="journal"] [data-control-bar]';
const ENTRIES = `${TAB} [data-journal-entry]`;
const NOTE = "walk journal note";

export const journal = defineWalk("journal", async ({ instance, open, log }) => {
  const { goal } = await launchPlaybook(instance, "e2e journal");
  strictEqual(await goalEnd(instance, goal, 120_000), "completed", `goal ${goal} ends completed`);

  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '[data-class-tab="goal"]');
  await page.waitFor(exists('[data-class="goal"] [data-goal-switch="journal"]'), 15_000);
  await click(page, '[data-class="goal"] [data-goal-switch="journal"]');
  strictEqual(await page.evaluate("location.hash", z.string()), "#view=journal", "the Goal class switch opens the journal");
  await page.waitFor(exists(`${TAB} [data-open-goal="${goal}"]`), 15_000);
  log(`journal: the Goal class switch opens the journal with entries of ${goal}`);

  await page.waitFor(exists(`${BAR} select[data-field="filter.goal_id"] option[value="${goal}"]`), 15_000);
  await fill(page, `${BAR} select[data-field="filter.goal_id"]`, goal);
  await page.waitFor(
    `document.querySelectorAll('${ENTRIES}').length > 0 && [...document.querySelectorAll('${ENTRIES}')].every((entry) => entry.querySelector('[data-open-goal="${goal}"]'))`,
    15_000,
  );
  ok(
    page.requests().some((url) => pathOf(url).startsWith("/api/journal?") && new URL(url).searchParams.get("goal_id") === goal),
    "the filter is sent as goal_id",
  );
  log(`journal: filtering by ${goal} leaves only its ${await count(page, ENTRIES)} entries`);

  await click(page, `${TAB} [data-journal-entry] [data-open-goal="${goal}"]`);
  strictEqual(await hashParam(page, "view"), "goal");
  strictEqual(await hashParam(page, "goal_id"), goal, "an entry's goal opens its goal tab");
  await page.waitFor(exists(`[data-view="goal"] [data-goal-header]`), 15_000);
  log("journal: an entry's goal opens the goal tab");

  const writer = await open(`${instance.urls.control}#view=journal`);
  const appendPosts = () => writer.requests().map(pathOf).filter((path) => path === "/api/journal").length;
  await writer.waitFor(OPEN, 30_000);
  await writer.waitFor(exists(`${TAB} form[data-write="journal.append"]`), 15_000);
  ok((await count(writer, "[data-write]")) > 0, "the control plane renders the append form");
  await fill(writer, `${TAB} textarea[data-field="append.summary"]`, NOTE);
  await fill(writer, `${TAB} textarea[data-field="append.detail"]`, "{walk: journal}");
  await click(writer, `${TAB} button[data-append]`);
  await writer.waitFor(exists(`${TAB} [data-detail-invalid]`), 5_000);
  strictEqual(appendPosts(), 0, "detail that is not JSON is not sent");
  await fill(writer, `${TAB} textarea[data-field="append.detail"]`, '{"walk": "journal"}');
  await click(writer, `${TAB} button[data-append]`);
  await writer.waitFor(`document.querySelector('${ENTRIES}')?.textContent.includes(${JSON.stringify(NOTE)})`, 15_000);
  strictEqual(appendPosts(), 1);
  strictEqual(await writer.evaluate(`document.querySelector('${TAB} textarea[data-field="append.summary"]').value`, z.string()), "");
  log("journal: invalid detail is refused in the form; a manual entry arrives on top by push");

  const readonly = await open(`${instance.urls.readonly}#view=journal`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(`document.querySelector('${ENTRIES}')?.textContent.includes(${JSON.stringify(NOTE)})`, 15_000);
  strictEqual(await count(readonly, `${TAB} form`), 0, "the readonly journal has no append form");
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly plane renders no write controls");
  log("journal: readonly plane shows the journal without the append form");
});
