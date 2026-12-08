import { ok, strictEqual } from "node:assert/strict";
import { attributeOf, click, count, exists, setHash } from "./lib/drive.ts";
import { LONG, LONG_LINES, TICKING, edgeLine, jobIn, jobLog, logGrows, logScroll, longRow, numberOf, scrollLog, startJob } from "./lib/jobs.ts";
import { startUserSession } from "./lib/sessions.ts";
import { poll } from "./lib/time.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PERMISSIONS = Object.freeze(["workspace_read", "workspace_write"]);

export const jobs = defineWalk("jobs", async ({ instance, open, log }) => {
  const session = await startUserSession(instance, PERMISSIONS);
  await startJob(instance, session, TICKING);
  const ticking = await jobIn(instance, session, TICKING, "running");
  log(`jobs: session ${session} runs the ticking job ${ticking}`);

  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await setHash(page, `#view=job&job_id=${ticking}`);
  await page.waitFor(exists(`${jobLog(ticking)}[data-status="ready"]`), 15_000);
  await page.waitFor(exists(`[data-control-bar] [data-job-head="${ticking}"][data-job-state="running"] button[data-kill-job="${ticking}"]`), 15_000);
  await page.waitFor(logGrows(ticking, await numberOf(page, jobLog(ticking), "data-end")), 15_000);
  await page.waitFor(`document.querySelectorAll('${jobLog(ticking)} pre[data-line]').length > 20`, 15_000);
  await page.waitFor(logGrows(ticking, await numberOf(page, jobLog(ticking), "data-end")), 15_000);
  const pinned = await logScroll(page, ticking);
  strictEqual(pinned.pinned, "true", "the growing log stays pinned");
  ok(pinned.height - pinned.top - pinned.client <= 40, `the growing log follows its end: ${JSON.stringify(pinned)}`);
  log("jobs: the running job's log grows and stays pinned to its end");

  ok((await count(page, "[data-write]")) > 0, "the control job view renders write controls");
  await click(page, `button[data-kill-job="${ticking}"]:not([disabled])`);
  await page.waitFor(exists(`[data-job-head="${ticking}"] [data-job-status="killed"]`), 30_000);
  await page.waitFor(`document.querySelector('[data-kill-job="${ticking}"]') === null`, 5_000);
  log("jobs: 结束 in the job head ends the job and the head drops the button");

  await startJob(instance, session, LONG);
  const long = await jobIn(instance, session, LONG, "exited");
  await setHash(page, `#view=job&job_id=${long}`);
  await page.waitFor(exists(`${jobLog(long)}[data-status="ready"]`), 15_000);
  ok((await numberOf(page, jobLog(long), "data-start")) > 0, "a long log opens at its tail");
  strictEqual(await count(page, `${jobLog(long)} [data-log-beginning]`), 0);
  await page.waitFor(`document.querySelector('${jobLog(long)} pre[data-line]') !== null`, 5_000);
  await poll("the long log scrolled up to its beginning", 30_000, async () => {
    await scrollLog(page, long, "top");
    return (await attributeOf(page, jobLog(long), "data-start")) === "0" ? true : null;
  });
  await page.waitFor(exists(`${jobLog(long)} [data-log-beginning]`), 5_000);
  strictEqual(await numberOf(page, jobLog(long), "data-lines"), LONG_LINES, "every line is loaded exactly once");
  await scrollLog(page, long, "top");
  await page.waitFor(edgeLine(long, "first", longRow(1)), 5_000);
  await scrollLog(page, long, "bottom");
  await page.waitFor(edgeLine(long, "last", longRow(LONG_LINES)), 5_000);
  log(`jobs: scrolling up the exited job ${long} loads its older lines back to the first`);

  const readonly = await open(`${instance.urls.readonly}#view=job&job_id=${long}`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists(`${jobLog(long)}[data-status="ready"]`), 15_000);
  await readonly.waitFor(exists(`[data-job-head="${long}"] [data-job-status="exited"]`), 5_000);
  strictEqual(await count(readonly, `[data-job-head="${long}"] [data-fact="exit_code"]`), 1, "the job head shows the exit code");
  strictEqual(await count(readonly, "[data-kill-job]"), 0, "the readonly job view has no kill button");
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly job view renders no write controls");
  log("jobs: the readonly plane shows the job without a kill button");
});
