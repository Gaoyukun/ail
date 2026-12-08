import { ok, strictEqual } from "node:assert/strict";
import { NARROW, attributeOf, click, count, goalEnd, hashParam, launchPlaybook, press, swipe } from "./lib/drive.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const DAG = "[data-dag]";
const SUMMARY = '[data-dag-summary="goal/execute"]';
const DEPENDS_ON = '.react-flow__edge[data-id^="depends_on:"]';
const FULL = "[data-fullscreen]";
const RUNS = "[data-goal-runs]";

export const goal = defineWalk("goal", async ({ instance, open, log }) => {
  const { goal: id, workflow } = await launchPlaybook(instance, "e2e goal graph");
  strictEqual(await goalEnd(instance, id, 120_000), "completed", `goal ${id} ends completed`);
  const link = `#view=goal&goal_id=${id}`;

  const page = await open(`${instance.urls.control}${link}`);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(`document.querySelector('${DAG} ${SUMMARY}')`, 30_000);
  strictEqual(await count(page, `${DAG} [data-dag-summary]`), 1, "one summary node");
  strictEqual(await count(page, `${DAG} [data-dag-node]`), 0, "both finished branches fold into the summary");
  strictEqual(await count(page, `${DAG} [data-lane]`), 2, "the map keeps the explore and execute lanes");
  strictEqual(await count(page, `${RUNS} [data-workflow-card]`), 2, "every run of the goal has a card below the map");
  ok((await attributeOf(page, "[data-budgets]", "open")) === null, "budgets and escalations start folded");
  await click(page, `${DAG} ${SUMMARY}`);
  await page.waitFor(`document.querySelectorAll('${DAG} [data-dag-node]').length === 2 && document.querySelector('${DEPENDS_ON}')`, 10_000);
  strictEqual(await count(page, DEPENDS_ON), 1, "the two Playbook nodes are joined by one depends_on edge");
  strictEqual(await attributeOf(page, `${DAG} ${SUMMARY}`, "data-expanded"), "true");
  await click(page, "[data-fold-all]");
  await page.waitFor(`document.querySelectorAll('${DAG} [data-dag-node]').length === 0`, 10_000);
  await click(page, "[data-expand-all]");
  await page.waitFor(`document.querySelectorAll('${DAG} [data-dag-node]').length === 2`, 10_000);
  log("goal: the summary expands into two nodes and a depends_on edge; fold and expand all follow the bar");

  await click(page, `${DAG} [data-dag-node="${workflow}"]`);
  strictEqual(await hashParam(page, "workflow_id"), workflow, "selecting a node deep-links the workflow");
  const detail = `${RUNS} [data-workflow-detail="${workflow}"]`;
  await page.waitFor(`document.querySelector('${detail} [data-chain-node="run"]')`, 10_000);
  await page.waitFor(`document.querySelector('${detail} [data-chain] [data-session-link]')`, 10_000);
  strictEqual(await attributeOf(page, `${DAG} [data-dag-node="${workflow}"]`, "data-selected"), "true");
  strictEqual(await attributeOf(page, `${RUNS} [data-workflow-card="${workflow}"]`, "data-selected"), "true");
  ok((await count(page, "[data-write]")) > 0, "the control plane renders goal and workflow write controls");
  log("goal: the selected run opens its card with the chain and its sessions");

  const phone = await open(`${instance.urls.control}${link}`, NARROW);
  await phone.waitFor(OPEN, 30_000);
  await phone.waitFor(`document.querySelector('[data-layers] ${SUMMARY}')`, 30_000);
  strictEqual(await count(phone, DAG), 0, "the narrow goal tab starts with the layered list");
  await click(phone, `[data-layers] ${SUMMARY}`);
  await phone.waitFor(`document.querySelectorAll('[data-layers] [data-dag-node]').length === 2`, 10_000);
  await click(phone, "[data-fullscreen-open]");
  await phone.waitFor(`document.querySelector('${FULL} ${DAG} ${SUMMARY}')`, 15_000);
  for (const dx of [-120, 120]) {
    await swipe(phone, `${FULL} .react-flow`, dx);
    strictEqual(await attributeOf(phone, "[data-screen]", "data-screen"), "center", `a ${dx}px swipe on the full-screen graph stays put`);
  }
  await press(phone, "Escape", "Escape", 27);
  await phone.waitFor(`!document.querySelector('${FULL}')`, 5_000);
  strictEqual(await attributeOf(phone, "[data-screen]", "data-screen"), "center");
  log("goal: the narrow list folds and expands; the full-screen graph keeps swipes inside and closes on Escape");

  const viewer = await open(`${instance.urls.readonly}${link}&workflow_id=${workflow}`);
  await viewer.waitFor(OPEN, 30_000);
  await viewer.waitFor(`document.querySelector('[data-workflow-detail="${workflow}"]') && document.querySelector('${DAG} ${SUMMARY}')`, 30_000);
  strictEqual(await count(viewer, "[data-write]"), 0, "the readonly goal tab renders no write controls");
  log("goal: readonly plane shows the goal without write controls");
});
