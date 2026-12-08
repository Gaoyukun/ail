import { ok, strictEqual } from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { z } from "zod";
import { NARROW, attributeOf, boxOf, click, count, exists, fill, hashParam, press } from "./lib/drive.ts";
import { MAIN_CLIENT } from "./lib/instance.ts";
import { controlJson, homeOf, openedSession, runSteps, waitForTurn } from "./lib/sessions.ts";
import {
  anchorOffset,
  longSession,
  metricsOf,
  pagingRounds,
  scrollUp,
  stopWatch,
  streamDistances,
  streamPlan,
  streamSteps,
  watchAnchor,
} from "./lib/transcript.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const BIG_SESSION_MESSAGES = 5000;
const MOUNTED_ROWS_LIMIT = 60;
const USER_PERMISSIONS = 12;
const LONG_REPLY_PARAGRAPHS = 40;

const longReply = () => Array.from({ length: LONG_REPLY_PARAGRAPHS }, (_, index) => `walk paragraph ${index + 1}.`).join("\n\n");

export const session = defineWalk("session", async ({ instance, open, log }) => {
  const folder = join(await homeOf(instance, MAIN_CLIENT), "walk-folder");
  mkdirSync(join(folder, "inner"), { recursive: true });

  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  await click(page, '.flexlayout__tab_button [data-class-tab="session"]');
  const picker = "[data-session-new] [data-machine-folder-picker]";
  await page.waitFor(exists(`${picker} [data-machine="${MAIN_CLIENT}"]`), 15_000);
  strictEqual(await count(page, `${picker} [data-machine][data-chosen="true"]`), 0, "no machine is picked before the person picks one");
  await click(page, `${picker} [data-machine="${MAIN_CLIENT}"]`);
  await page.waitFor(exists(`${picker} [data-folder="walk-folder"]`), 15_000);
  await click(page, `${picker} [data-folder="walk-folder"]`);
  await page.waitFor(`document.querySelector("${picker} [data-listing]")?.getAttribute("data-listing")?.endsWith("walk-folder")`, 15_000);
  strictEqual(await count(page, `${picker} [data-folder="inner"]`), 1, "browsing into the folder lists its subfolder");
  await page.waitFor(exists(`${picker} [data-harness="claude"]`), 15_000);
  await click(page, `${picker} [data-harness="claude"]`);
  await page.waitFor(exists(`${picker} form[data-launch-form] button[data-create]`), 5_000);
  await click(page, `${picker} form[data-launch-form] button[data-create]`);
  await page.waitFor(`location.hash.startsWith("#view=session")`, 30_000);
  const id = await hashParam(page, "session_id");
  if (id === null) {
    throw new Error("creating the session opened no session tab");
  }
  const created = await openedSession(instance, id);
  ok(created.cwd.endsWith("walk-folder"), `the session runs in the chosen folder: ${created.cwd}`);
  strictEqual(created.permissions.length, USER_PERMISSIONS, `the session carries the user column: ${created.permissions.join(" ")}`);
  strictEqual(created.owner, "user");
  log(`session: ${id} created through machine, folder and Harness steps in ${created.cwd}`);

  const tab = `[data-session-tab="${id}"]`;
  const chat = `[data-chat="${id}"]`;
  const composer = `textarea[data-composer="session:${id}"]`;
  await page.waitFor(exists(composer), 15_000);
  strictEqual(await count(page, "[data-session-panel]"), 0, "the session page has no side panel");
  await fill(page, composer, streamSteps("first"));
  await click(page, `${tab} form[data-write="session.messages"] button[data-send]`);
  const streamed = await streamDistances(page, id, 20_000);
  ok(streamed.sawDelta, "the streaming delta shows up");
  ok(Math.max(...streamed.samples) === 0, `the transcript stays pinned while streaming: ${streamed.samples.join(",")}`);
  await page.waitFor(exists(`${chat} article[data-kind="assistant_message"]`), 15_000);
  strictEqual(await count(page, `${chat} [data-delta]`), 0, "the persisted block replaces the delta");
  ok(
    (await page.evaluate(`[...document.querySelectorAll('${chat} article[data-seq]')].at(-1)?.textContent ?? ""`, z.string())).includes(
      "first streaming part two.",
    ),
    "the last row is the persisted reply",
  );
  ok((await metricsOf(page, id)).distance === 0, "the transcript is pinned after the reply lands");
  strictEqual(await page.evaluate(`document.querySelector('${composer}').value`, z.string()), "", "the draft is cleared once sent");
  await page.waitFor(exists(`${chat} [data-turn-footer][data-outcome="completed"] [data-copy-reply]`), 15_000);
  log(`session: streaming stayed pinned over ${streamed.samples.length} frame(s); the ended turn shows its footer`);

  const userBlock = `${chat} article[data-kind="user_message"]`;
  strictEqual(await attributeOf(page, userBlock, "data-folded"), "false", "user messages show their text");
  strictEqual(await count(page, `${userBlock} [data-fold]`), 0, "messages fold by lines, not behind a fold line");
  strictEqual(
    await count(page, `${chat} article[data-kind="context_injection"][data-folded="false"], ${chat} article[data-kind="event_envelope"][data-folded="false"], ${chat} article[data-kind="system_info"][data-folded="false"]`),
    0,
    "context injections, envelopes and system info start folded",
  );
  await runSteps(instance, id, [{ agent_message_chunk: longReply() }, { end: "end_turn" }]);
  const lineFold = `${chat} button[data-line-fold]`;
  await page.waitFor(exists(lineFold), 15_000);
  strictEqual(await attributeOf(page, lineFold, "aria-expanded"), "false", "a long reply starts folded by lines");
  await click(page, lineFold);
  strictEqual(await attributeOf(page, lineFold, "aria-expanded"), "true");
  await page.waitFor(exists(`${chat} [data-outline-rail]`), 5_000);
  const ticks = await count(page, `${chat} [data-outline-rail] [role="tab"]`);
  ok(ticks >= 2, `the outline lists one tick per turn: ${ticks}`);
  await click(page, `${chat} [data-raw]`);
  await page.waitFor(`(document.querySelector("[data-raw-turn] pre")?.textContent ?? "").length > 0`, 15_000);
  await press(page, "Escape", "Escape", 27);
  await page.waitFor(`document.querySelector("[data-raw-turn]") === null`, 5_000);
  log(`session: messages fold by lines, the outline shows ${ticks} turns and the raw turn opens in a dialog`);

  await controlJson(instance, "POST", `/api/sessions/${id}/messages`, { text: JSON.stringify([{ on_cancel: { end: "cancelled" } }]) });
  await page.waitFor(exists(`${tab} button[data-stop]`), 15_000);
  strictEqual(await count(page, `${tab} button[data-send]`), 0, "stop takes the place of send while a turn runs");
  await click(page, `${tab} button[data-stop]`);
  await waitForTurn(instance, id, "cancelling from the stop button", (turn) => turn.outcome === "cancelled");
  await page.waitFor(exists(`${chat} [data-turn-footer][data-outcome="cancelled"]`), 15_000);
  await page.waitFor(exists(`${tab} button[data-send]`), 15_000);
  log("session: the stop button cancelled the running turn");

  const phone = await open(`${instance.urls.control}#view=session&session_id=${id}`, NARROW);
  await phone.waitFor(OPEN, 30_000);
  await phone.waitFor(exists(`${chat} article[data-kind="assistant_message"]`), 30_000);
  const narrowLog = await boxOf(phone, `${chat} [role=log]`);
  ok(narrowLog.height > NARROW.height / 3, `the narrow message area has room: ${JSON.stringify(narrowLog)}`);
  const lastRow = await phone.evaluate(
    `(() => {
      const rows = [...document.querySelectorAll('${chat} article[data-seq]')];
      const rect = rows.at(-1)?.getBoundingClientRect();
      return rect === undefined ? 0 : Math.min(rect.bottom, innerHeight) - Math.max(rect.top, 0);
    })()`,
    z.number(),
  );
  ok(lastRow > 0, `the latest message is on the narrow screen: ${lastRow}px`);
  strictEqual(await count(phone, `${chat} [data-outline-rail]`), 0, "the narrow screen has no outline rail");
  log(`session: narrow screen shows the messages in a ${Math.round(narrowLog.height)}px area`);

  const readonly = await open(`${instance.urls.readonly}#view=session&session_id=${id}`);
  await readonly.waitFor(exists(tab), 30_000);
  await readonly.waitFor(exists(`${chat} article[data-kind="assistant_message"]`), 15_000);
  strictEqual(await count(readonly, "[data-write]"), 0, "the readonly session page renders no write controls");
  strictEqual(await count(readonly, `${tab} textarea`), 0, "the readonly session page has no composer");
  ok((await count(page, "[data-write]")) > 0, "the control session page renders write controls");
  log("session: readonly page has no write controls, control page has them");

  const started = Date.now();
  const big = await longSession(instance, BIG_SESSION_MESSAGES);
  log(`session: ${big.id} holds ${big.lastSeq} blocks, built through the routes in ${Date.now() - started} ms`);
  const bench = await open(`${instance.urls.control}#view=session&session_id=${big.id}`);
  const bigChat = `[data-chat="${big.id}"]`;
  await bench.waitFor(exists(`${bigChat} article[data-seq="${big.lastSeq}"]`), 30_000);
  const opened = await metricsOf(bench, big.id);
  ok(opened.pinned && opened.distance === 0, `the long session opens pinned to the bottom: ${JSON.stringify(opened)}`);
  ok(opened.rows < MOUNTED_ROWS_LIMIT, `only the visible rows are mounted: ${opened.rows}`);

  await controlJson(instance, "POST", `/api/sessions/${big.id}/messages`, { text: streamSteps("pinned") });
  const pinned = await streamDistances(bench, big.id, 20_000);
  ok(pinned.sawDelta && Math.max(...pinned.samples) === 0, `streaming keeps the long session pinned: ${pinned.samples.join(",")}`);

  const anchor = await scrollUp(bench, big.id, 1500);
  await bench.waitFor(`document.querySelector('${bigChat} [role=log]').getAttribute("data-pinned") === "false"`, 5_000);
  await bench.waitFor(exists(`${bigChat} button[data-latest]`), 5_000);
  await watchAnchor(bench, big.id, anchor.seq);
  await runSteps(instance, big.id, streamPlan("background"));
  await bench.waitFor(exists(`[data-session-tab="${big.id}"] button[data-send]`), 15_000);
  const background = await stopWatch(bench, big.id);
  ok(background.grewPx > 0, `the background reply arrives while scrolled up: ${JSON.stringify(background)}`);
  ok(
    background.maxJumpPx === 0 && background.missingFrames === 0 && background.maxDriftPx === 0,
    `the background reply does not move the reader: ${JSON.stringify(background)}`,
  );
  const after = await anchorOffset(bench, big.id, anchor.seq);
  ok(after !== null && after === anchor.offset, `scrolling up is not disturbed: ${anchor.offset} -> ${after}`);
  const still = await metricsOf(bench, big.id);
  ok(!still.pinned && still.scrollTop === anchor.scrollTop, `the scroll position holds: ${JSON.stringify(still)}`);

  const rounds = await pagingRounds(bench, big.id, 3);
  for (const round of rounds) {
    ok(round.grewPx > 0, `an older page arrived: ${JSON.stringify(round)}`);
    ok(round.errorPx === 0 && round.maxJumpPx === 0 && round.missingFrames === 0, `paging up stays anchored: ${JSON.stringify(round)}`);
  }
  const paged = await metricsOf(bench, big.id);
  ok(paged.rows < MOUNTED_ROWS_LIMIT, `paging up still mounts only visible rows: ${paged.rows}`);

  await click(bench, `${bigChat} button[data-latest]`);
  await bench.waitFor(`document.querySelector('${bigChat} [role=log]').getAttribute("data-pinned") === "true"`, 5_000);
  ok((await metricsOf(bench, big.id)).distance === 0, "back to latest pins the bottom again");
  ok(
    (await bench.evaluate(`[...document.querySelectorAll('${bigChat} article[data-seq]')].at(-1)?.textContent ?? ""`, z.string())).includes(
      "background streaming part two.",
    ),
    "the reply that arrived while scrolled up is at the bottom",
  );
  log(
    `session: F.6 ${big.lastSeq} blocks; open distance ${opened.distance}px with ${opened.rows} rows mounted; stream max ${Math.max(...pinned.samples)}px; ` +
      `scrolled-up drift ${Math.abs((after ?? 0) - anchor.offset)}px, max jump ${background.maxJumpPx}px over ${background.frames} frames; ` +
      `paging errors ${rounds.map((round) => round.errorPx).join("/")}px, ` +
      `max jump ${Math.max(...rounds.map((round) => round.maxJumpPx))}px; ${paged.rows} rows after paging`,
  );
});
