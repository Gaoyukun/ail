import { strictEqual } from "node:assert/strict";
import { z } from "zod";
import { click, count, exists, fill, goalEnd, launchPlaybook, setHash } from "./lib/drive.ts";
import { poll } from "./lib/time.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PANEL = '[data-page="telemetry"] [data-telemetry-panel]';
const ENTRIES = `[...document.querySelectorAll("a, button, [role=tab], [role=menuitem]")].filter((item) =>
  [item.textContent ?? "", item.getAttribute("aria-label") ?? "", item.getAttribute("title") ?? ""].some((text) => /^(观测|telemetry)/i.test(text.trim())) ||
  (item.getAttribute("href") ?? "").includes("view=telemetry")).length`;

export const telemetry = defineWalk("telemetry", async ({ instance, open, log }) => {
  const { goal } = await launchPlaybook(instance, "e2e telemetry");
  strictEqual(await goalEnd(instance, goal, 120_000), "completed", `goal ${goal} ends completed`);
  const waterfall = `/api/telemetry/goals/${goal}/waterfall`;

  for (const { plane, url } of [
    { plane: "control", url: `${instance.urls.control}#view=telemetry` },
    { plane: "readonly", url: `${instance.urls.readonly}#view=telemetry` },
  ]) {
    const page = await open(url);
    const reads = (prefix = "/api/telemetry") => page.requests().map(pathOf).filter((path) => path.startsWith(prefix)).length;
    await page.waitFor(OPEN, 30_000);
    await page.waitFor(exists(`${PANEL} [data-toggle="diagnose"]`), 15_000);
    strictEqual(reads(), 0, `${plane}: no section is queried before it opens`);

    await click(page, `${PANEL} [data-toggle="panel"]`);
    await page.waitFor(exists(`${PANEL} [data-telemetry-result="panel"] [data-bucket]`), 15_000);
    strictEqual(reads(), 1, `${plane}: opening the panel section queries once`);
    log(`telemetry: ${plane} panel loads`);

    await click(page, `${PANEL} [data-toggle="waterfall"]`);
    await page.waitFor(exists(`${PANEL} select[data-field="waterfall.goal_id"] option[value="${goal}"]`), 15_000);
    await fill(page, `${PANEL} select[data-field="waterfall.goal_id"]`, goal);
    await page.waitFor(exists(`${PANEL} [data-telemetry-result="waterfall"][data-goal="${goal}"] [data-lane] [data-kind]`), 15_000);
    const lanes = await count(page, `${PANEL} [data-telemetry-result="waterfall"] [data-lane]`);
    strictEqual(reads(waterfall), 1);
    await click(page, `${PANEL} [data-refresh="waterfall"]`);
    await poll(`${plane}: refreshing the waterfall queries again`, 10_000, () =>
      Promise.resolve(reads(waterfall) === 2 ? true : null),
    );
    log(`telemetry: ${plane} waterfall of ${goal} shows ${lanes} session lane(s); refresh queries again`);

    await click(page, `${PANEL} [data-toggle="diagnose"]`);
    await fill(page, `${PANEL} input[data-field="diagnose.target"]`, goal);
    await click(page, `${PANEL} button[data-diagnose]`);
    await page.waitFor(exists(`${PANEL} [data-telemetry-result="diagnose"][data-target="${goal}"]`), 15_000);
    log(`telemetry: ${plane} diagnosis of ${goal} has a result`);

    strictEqual(await count(page, `[data-page="telemetry"] [data-write]`), 0, `${plane}: the telemetry page has no write control`);
    if (plane === "readonly") {
      strictEqual(await count(page, "[data-write]"), 0, "the readonly plane renders no write controls");
    }
  }

  const desk = await open(instance.urls.control);
  await desk.waitFor(OPEN, 30_000);
  await desk.waitFor(exists('[data-region="right"] [data-right-tab="board"]'), 15_000);
  strictEqual(await desk.evaluate(ENTRIES, z.number()), 0, "the three columns offer no telemetry entry");
  await setHash(desk, "#view=config");
  await desk.waitFor(exists('[data-page="config"] [data-config-section="plugins"]'), 15_000);
  strictEqual(await desk.evaluate(ENTRIES, z.number()), 0, "the config page offers no telemetry entry");
  log("telemetry: #view=telemetry is reachable while neither the three columns nor the config page link to it");
});
