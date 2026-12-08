import { ok, strictEqual } from "node:assert/strict";
import { click, count, fill, goalEnd, hashParam } from "./lib/drive.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const LAUNCH = "[data-launch]";
const BOARD = "[data-board]";
const ARCHIVE = `${BOARD} [data-board-section="archive"]`;
const ENDED = `${BOARD} [data-board-section="ended"]`;

export const board = defineWalk("board", async ({ instance, open, log }) => {
  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '[data-right-tab="board"]');
  await click(page, '[data-launch-goal="right:board"]');
  await click(page, '[data-launch-kind="Playbook"]');
  await page.waitFor(
    `document.querySelector('${LAUNCH} select[name="project"] option[value="main"]') && document.querySelector('${LAUNCH} select[name="template"] option[value="tools/two-step"]')`,
    30_000,
  );
  await fill(page, `${LAUNCH} select[name="project"]`, "main");
  await fill(page, `${LAUNCH} select[name="template"]`, "tools/two-step");
  await fill(page, `${LAUNCH} input[name="title"]`, "e2e board playbook");
  strictEqual(await count(page, "[data-schema-unsupported]"), 0, "tools/two-step has a supported input schema");
  await click(page, '[data-write="goal.create"]');
  await page.waitFor(`location.hash.startsWith("#view=goal&goal_id=")`, 15_000);
  const goal = await hashParam(page, "goal_id");
  ok(goal !== null, "launching opens the new goal tab");
  await page.waitFor(`document.querySelector('[data-goal="${goal}"] [data-goal-header]')`, 15_000);
  log(`board: the board's launch dialog started Playbook goal ${goal}`);

  strictEqual(await goalEnd(instance, goal, 120_000), "completed", `goal ${goal} ends completed`);
  await page.waitFor(`!document.querySelector('${BOARD} [data-board-tree="${goal}"]')`, 15_000);
  await click(page, `${ARCHIVE} > summary`);
  const pending = `${ARCHIVE} [data-board-tree="${goal}"]`;
  await page.waitFor(`document.querySelectorAll('${pending} [data-workflow-card]').length === 2`, 15_000);
  await page.waitFor(`document.querySelector('[data-left-list="done"] [data-left-goal="${goal}"]')`, 10_000);
  log("board: the ended goal leaves the live board and waits in 待归档 with both runs");

  await click(page, `${pending} [data-write="board.archive"]`);
  await page.waitFor(`!document.querySelector('${pending}')`, 10_000);
  await click(page, `${ENDED} > summary`);
  const stowed = `${ENDED} [data-board-tree="${goal}"]`;
  await page.waitFor(`document.querySelector('${stowed} [data-write="board.unarchive"]')`, 15_000);
  log("board: 收纳 moves the tree from 待归档 into 已结束");

  await click(page, `${ENDED} [data-board-earlier]`);
  await page.waitFor(`document.querySelector('[data-class="goal"] [data-goal-list]')`, 10_000);
  await click(page, '[data-class="goal"] [data-list-state="archived"]');
  await page.waitFor(`document.querySelector('[data-goal-row="${goal}"] [data-goal-state="archived"]')`, 10_000);
  log("board: the 已结束 link opens the Goal list, whose 已归档 filter lists the goal");

  await click(page, `${stowed} [data-write="board.unarchive"]`);
  await page.waitFor(`document.querySelector('${pending} [data-write="board.archive"]')`, 10_000);
  log("board: unarchiving puts the tree back in 待归档");

  ok((await count(page, "[data-write]")) > 0, "the control plane renders write controls");
  const viewer = await open(`${instance.urls.readonly}#view=goal&goal_id=${goal}`);
  await viewer.waitFor(OPEN, 30_000);
  await viewer.waitFor(`document.querySelector('${ARCHIVE}') && document.querySelector('[data-goal-header]')`, 15_000);
  await click(viewer, `${ARCHIVE} > summary`);
  await viewer.waitFor(`document.querySelectorAll('${pending} [data-workflow-card]').length === 2`, 15_000);
  strictEqual(await count(viewer, "[data-write]"), 0, "the readonly plane renders no write controls on the board and goal");
  log("board: readonly plane shows the board without write controls");
});
