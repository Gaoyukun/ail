import { ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { boxOf, click, count, exists, fill } from "./lib/drive.ts";
import { routerEvent, routerSchedulable, sendFrom } from "./lib/router.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PANEL = "[data-router-panel]";
const COMPOSER = `${PANEL} textarea[data-composer="router"]`;
const SEND = `${PANEL} form[data-write="router.messages"] button[data-send]`;
const HISTORY = `${PANEL} details[data-router-history]`;
const TAKE_BACK_REASON = "taken back to the composer";

export const router = defineWalk("router", async ({ instance, open, log }) => {
  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '[data-right-tab="router"]');
  await page.waitFor(exists(COMPOSER), 15_000);
  await sendFrom(page, COMPOSER, SEND, JSON.stringify([{ agent_message_chunk: "walk router first" }, { end: "end_turn" }]));
  const first = await routerEvent(instance, "walk router first", "delivered");
  await page.waitFor(exists(`${HISTORY} [data-queue-group="delivered"] [data-event="${first.id}"] [data-consumed]`), 15_000);
  await page.waitFor(exists(`${PANEL}[data-router-session]:not([data-router-session=""])`), 15_000);
  const routerId = await page.evaluate(`document.querySelector('${PANEL}').getAttribute("data-router-session")`, z.string().min(1));
  await page.waitFor(
    `[...document.querySelectorAll('${PANEL} [data-chat="${routerId}"] article[data-kind="assistant_message"]')].some((element) => element.textContent.includes("walk router first"))`,
    30_000,
  );
  strictEqual(await page.evaluate(`document.querySelector('${HISTORY}').open`, z.boolean()), false, "the history starts collapsed");
  const column = await boxOf(page, '[data-right-panel="router"]');
  const panelBox = await boxOf(page, PANEL);
  ok(
    Math.abs(panelBox.y - column.y) < 2 && Math.abs(panelBox.y + panelBox.height - (column.y + column.height)) < 2,
    `the Router fills the whole column: ${JSON.stringify({ column, panelBox })}`,
  );
  log(`router: the first message was delivered to ${routerId}, the reply shows in the full-height panel and the history is folded`);

  await click(page, `${PANEL} [data-open-router]`);
  const tab = `[data-session-tab="${routerId}"]`;
  await page.waitFor(exists(`${tab} button[data-write="session.takeover"]:not(:disabled)`), 15_000);
  await click(page, `${tab} button[data-write="session.takeover"]`);
  await routerSchedulable(instance, routerId, false);
  await page.waitFor(exists(`${tab} [data-taken-over]`), 15_000);

  await sendFrom(page, COMPOSER, SEND, "walk router taken");
  const taken = await routerEvent(instance, "walk router taken", "pending");
  await page.waitFor(exists(`${PANEL} [data-router-queue] [data-event="${taken.id}"] button[data-take="${taken.id}"]`), 15_000);
  await click(page, `${PANEL} button[data-take="${taken.id}"]`);
  const back = await routerEvent(instance, "walk router taken", "dropped");
  strictEqual(back.drop_reason, TAKE_BACK_REASON);
  await page.waitFor(`document.querySelector('${COMPOSER}').value === "walk router taken"`, 10_000);
  await page.waitFor(`document.querySelector('${PANEL} [data-router-queue] [data-event="${taken.id}"]') === null`, 10_000);
  log(`router: taken over; the queued message ${taken.id} was taken back into the composer`);

  await sendFrom(page, COMPOSER, SEND, "walk router held");
  const held = await routerEvent(instance, "walk router held", "pending");
  await click(page, `${HISTORY} > summary`);
  const pending = `${HISTORY} [data-queue-group="pending"] [data-event="${held.id}"]`;
  await page.waitFor(exists(pending), 15_000);
  strictEqual(
    await page.evaluate(`document.querySelector('${PANEL} button[data-drop="${held.id}"]').disabled`, z.boolean()),
    true,
    "dropping waits for a reason",
  );
  await fill(page, `${PANEL} input[data-drop-reason="${held.id}"]`, "walk drop");
  await click(page, `${PANEL} button[data-drop="${held.id}"]`);
  const dropped = await routerEvent(instance, "walk router held", "dropped");
  strictEqual(dropped.drop_reason, "walk drop");
  const droppedRow = `${HISTORY} [data-queue-group="dropped"] [data-event="${held.id}"]`;
  await page.waitFor(exists(droppedRow), 15_000);
  ok(
    (await page.evaluate(`document.querySelector('${droppedRow}').textContent`, z.string())).includes("walk drop"),
    "the dropped group shows the reason",
  );
  log(`router: a held message ${held.id} stayed pending and was dropped with its reason`);

  await page.waitFor(exists(`${tab} button[data-write="session.handback"]:not(:disabled)`), 15_000);
  await click(page, `${tab} button[data-write="session.handback"]`);
  await routerSchedulable(instance, routerId, true);
  ok((await count(page, "[data-write]")) > 0, "the control plane renders write controls");

  const readonly = await open(instance.urls.readonly);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists(droppedRow), 15_000);
  await readonly.waitFor(exists(`${PANEL} [data-chat="${routerId}"]`), 15_000);
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly Router panel renders no write controls");
  log("router: handed back; the readonly plane shows the Router without write controls");
});
