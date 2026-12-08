import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { z } from "zod";
import { NARROW, attributeOf, click, count, exists, fill, setHash, swipe } from "./lib/drive.ts";
import {
  KIT_WRITES,
  clickInFrame,
  inScopedFrame,
  kitWritesIn,
  pushReport,
  pushedReport,
  reportVersion,
  typeInFrame,
} from "./lib/reports.ts";
import { startUserSession, waitForTurn } from "./lib/sessions.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PERMISSIONS = Object.freeze(["workspace_read", "report_review", "report_present"]);
const READY = "window.desk.ready.then(() => true)";
const RECALL = "[data-reports-panel]";
const REVIEW = '[data-class="review"]';
const PRESENT = '[data-class="presentation"]';
const ENTRY = '[data-entry-menu="review"]';
const STUB_CLIPBOARD = `(() => {
  window.__copied = [];
  navigator.clipboard.writeText = (text) => {
    window.__copied.push(text);
    return Promise.resolve();
  };
  return true;
})()`;

const QUESTION = Object.freeze({
  title: "walk export",
  ask: "Pick the export format; the export is built in it.",
  question: "Which format?",
  options: [
    { name: "CSV", effect: "opens in a spreadsheet" },
    { name: "JSON", effect: "keeps nesting" },
  ],
  recommend: "CSV",
  reason: "every reader opens exports in a spreadsheet",
});

const PLAN = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>walk plan</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/review.css">
</head>
<body>
<main class="review">
  <header class="review-head"><h1>Plan</h1><p class="review-ask">Pick the store; it is set up next.</p></header>
  <section class="question" data-id="store">
    <h2>Which store?</h2>
    <div class="choices">
      <label data-value="sqlite" data-recommended>SQLite<small>one file</small></label>
      <label data-value="postgres">PostgreSQL<small>a server to run</small></label>
    </div>
  </section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/review.js"></script>
</body>
</html>
`;

const DECK = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>walk deck</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/present.css">
</head>
<body>
<main class="deck">
  <section class="slide"><h1>Exports work</h1><p>CSV for spreadsheets, JSON for nesting.</p></section>
  <section class="slide" data-feedback><h2>Tell me what to change</h2><p>Anything about the format.</p></section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/present.js"></script>
</body>
</html>
`;

export const reports = defineWalk("reports", async ({ instance, open, log }) => {
  const folder = mkdtempSync(join(tmpdir(), "ail-e2e-reports-"));
  try {
    mkdirSync(join(folder, "plan"));
    writeFileSync(join(folder, "plan", "index.html"), PLAN);
    mkdirSync(join(folder, "deck"));
    writeFileSync(join(folder, "deck", "index.html"), DECK);
    const asker = await startUserSession(instance, PERMISSIONS);
    await pushReport(instance, asker, "report_review", { title: "walk plan", path: join(folder, "plan") });
    await pushReport(instance, asker, "report_review", { question: QUESTION });
    const skipper = await startUserSession(instance, PERMISSIONS);
    await pushReport(instance, skipper, "report_review", { title: "walk skip", path: join(folder, "plan") });
    const presenter = await startUserSession(instance, PERMISSIONS);
    await pushReport(instance, presenter, "report_present", { title: "walk deck", path: join(folder, "deck") });
    const card = await pushedReport(instance, asker, "review");
    strictEqual(card.version, 2, "the question card is the second version of the asker's review");
    const skip = await pushedReport(instance, skipper, "review");
    const deck = await pushedReport(instance, presenter, "presentation");
    log(`reports: ${card.id} has a withdrawn page and a waiting card, ${skip.id} waits, ${deck.id} presents`);

    const page = await open(instance.urls.control);
    await page.waitFor(OPEN, 30_000);
    await click(page, '[data-right-tab="reports"]');
    await page.waitFor(exists(`${RECALL} [data-recall-section="waiting"] [data-report-item="${skip.id}"]`), 15_000);
    strictEqual(await count(page, `${RECALL} [data-recall-section="waiting"] [data-report-item="${card.id}"]`), 1, "the waiting card is under 等回答");
    strictEqual(await count(page, `${RECALL} [data-recall-section="presentations"] [data-report-item="${deck.id}"]`), 1, "the deck is archived under 展示报告");
    await fill(page, `${RECALL} [data-filter="kind"]`, "presentation");
    await page.waitFor(
      `(() => {
        const rows = [...document.querySelectorAll('${RECALL} [data-report-item]')];
        return rows.some((row) => row.getAttribute("data-report-item") === "${deck.id}")
          && rows.every((row) => row.querySelector("[data-kind]")?.getAttribute("data-kind") === "presentation");
      })()`,
      15_000,
    );
    await fill(page, `${RECALL} [data-filter="kind"]`, "");
    await page.waitFor(exists(`${RECALL} [data-report-item="${card.id}"]`), 15_000);
    log("reports: the recall tab puts waiting reviews above the archive and filters by kind");

    await click(page, `${RECALL} [data-report-item="${card.id}"]`);
    await page.waitFor(exists(`${REVIEW} [data-report-tab="${card.id}"] iframe[data-report-frame="2"]`), 15_000);
    strictEqual(await attributeOf(page, `${REVIEW} iframe[data-report-frame="2"]`, "src"), `${card.page}?lang=zh`, "the frame carries the language and no style on the default theme");
    strictEqual(await attributeOf(page, `${REVIEW} [data-report-state]`, "data-report-state"), "waiting");
    await page.waitFor(exists(`${RECALL} [data-report-item="${card.id}"] [data-mark="shown"]`), 5_000);
    const entry = await page.evaluate(`document.querySelector('${ENTRY}').textContent`, z.string());
    ok(entry.startsWith(`${asker}-R`) && Number(entry.slice(`${asker}-R`.length)) >= 2, `the entry menu names the shown report and counts the waiting entries: ${entry}`);
    for (const mark of ["[data-version-menu]", "[data-share-menu]", "[data-reply-toggle]", "[data-open-alone]", "[data-to-session]"]) {
      strictEqual(await count(page, `${REVIEW} ${mark}`), 1, `row two has ${mark}`);
    }
    log("reports: a recall row shows its report in the R class with a 显示中 mark and the row-two controls");

    await click(page, `${REVIEW} [data-version-menu]`);
    await page.waitFor(exists('[data-versions] [data-version="1"]'), 5_000);
    strictEqual(await attributeOf(page, '[data-versions] [data-version="1"]', "data-state"), "withdrawn");
    await click(page, '[data-versions] [data-version="1"]');
    await page.waitFor(`location.hash.includes("version=1")`, 5_000);
    await page.waitFor(exists(`${REVIEW} iframe[data-report-frame="1"]`), 15_000);
    strictEqual(await attributeOf(page, `${REVIEW} [data-report-state]`, "data-report-state"), "withdrawn");
    await click(page, `${REVIEW} [data-version-menu]`);
    await page.waitFor(exists('[data-versions] [data-version="2"]'), 5_000);
    await click(page, '[data-versions] [data-version="2"]');
    await page.waitFor(`location.hash.includes("version=2")`, 5_000);
    await page.waitFor(exists(`${REVIEW} iframe[data-report-frame="2"]`), 15_000);
    log("reports: the version menu switches the frame and the deep link");

    strictEqual(await page.evaluate(STUB_CLIPBOARD, z.literal(true)), true);
    strictEqual(await attributeOf(page, `${REVIEW} [data-share-menu]`, "data-shared"), "false");
    await click(page, `${REVIEW} [data-share-menu]`);
    await page.waitFor(`(document.querySelector("button[data-copy-share]")?.getAttribute("data-copy-share") ?? "") !== ""`, 15_000);
    strictEqual(await attributeOf(page, `${REVIEW} [data-share-menu]`, "data-shared"), "true", "opening the share menu shares the version");
    await click(page, "button[data-copy-share]");
    const [copied] = await page.evaluate("window.__copied", z.array(z.string()));
    if (copied === undefined) {
      throw new Error("copying the share link wrote nothing");
    }
    strictEqual(new URL(copied).origin, new URL(instance.urls.share).origin, "the copied link points at the share plane");
    const shared = await open(copied);
    strictEqual(await shared.evaluate(READY, z.literal(true)), true);
    deepStrictEqual(shared.requests().map(pathOf).filter((path) => path.startsWith("/api/")), [], "the shared page makes no API request");
    strictEqual(await count(shared, `[data-write], ${KIT_WRITES}`), 0, "the shared page has no write control, answer bar or feedback box");
    await click(page, "[data-unshare]");
    await page.waitFor(`document.querySelector('${REVIEW} [data-share-menu]')?.getAttribute("data-shared") === "false"`, 15_000);
    await page.waitFor(`document.querySelector("[data-share-panel]") === null`, 5_000);
    log("reports: the share menu shares, copies a share-plane link and stops sharing");

    await page.waitFor(inScopedFrame(REVIEW, 2, `(doc) => doc.querySelector('.choices input[value="o1"]')`), 15_000);
    await page.evaluate(clickInFrame(REVIEW, 2, '.choices input[value="o1"]'), z.literal(true));
    const late = await startUserSession(instance, PERMISSIONS);
    await pushReport(instance, late, "report_review", { question: { ...QUESTION, title: "walk late" } });
    const arrived = await pushedReport(instance, late, "review");
    await page.waitFor(`document.querySelector('${ENTRY}')?.getAttribute("data-fresh") === "true"`, 15_000);
    strictEqual(await attributeOf(page, '.flexlayout__tab_button [data-class-tab="review"]', "data-fresh"), "true", "the R class lights 新");
    strictEqual(await count(page, `${REVIEW} [data-report-tab="${card.id}"] iframe[data-report-frame="2"]`), 1, "the card being answered stays in front");
    strictEqual(
      await page.evaluate(inScopedFrame(REVIEW, 2, `(doc) => doc.querySelector('.choices input[value="o1"]').checked`), z.boolean()),
      true,
      "the half-made answer survives the arrival",
    );
    await click(page, ENTRY);
    await page.waitFor(exists(`[data-entry-list="review"] [data-recent-item*="${arrived.id}"]`), 5_000);
    ok(
      (await page.evaluate(`document.querySelector('[data-entry-list="review"] [data-recent-item*="${arrived.id}"]').textContent`, z.string())).includes("新"),
      "the arrival is marked 新 in the recent list",
    );
    strictEqual(await count(page, `[data-entry-list="review"] [data-entry-report="${arrived.id}"]`), 1, "the arrival is listed under 全部入口");
    await click(page, ENTRY);
    await page.waitFor(`document.querySelector('[data-entry-list="review"]') === null`, 5_000);
    log(`reports: ${arrived.id} arrives behind the card being answered and is marked 新`);

    await page.evaluate(clickInFrame(REVIEW, 2, ".review-submit"), z.literal(true));
    await page.waitFor(exists(`${REVIEW} [data-report-state="answered"]`), 15_000);
    await waitForTurn(instance, asker, "receiving the answer", (turn) => turn.trigger === "report_reply");
    await page.waitFor(exists(`${REVIEW} [data-reply-toggle="1"]`), 15_000);
    await click(page, `${REVIEW} [data-reply-toggle]`);
    await page.waitFor(exists(`${REVIEW} [data-replies] [data-reply="answer"]`), 5_000);
    await click(page, `${REVIEW} [data-reply-toggle]`);
    log("reports: answering in the frame turns the tab answered and the drawer lists the answer");

    await click(page, ENTRY);
    await page.waitFor(exists(`[data-entry-list="review"] [data-entry-report="${skip.id}"]`), 5_000);
    await click(page, `[data-entry-list="review"] [data-entry-report="${skip.id}"]`);
    await page.waitFor(exists(`${REVIEW} [data-report-tab="${skip.id}"] iframe[data-report-frame="1"]`), 15_000);
    await page.waitFor(inScopedFrame(REVIEW, 1, `(doc) => doc.querySelector(".review-comment")`), 15_000);
    await page.evaluate(typeInFrame(REVIEW, 1, ".review-comment", "answered in the chat"), z.literal(true));
    await page.evaluate(clickInFrame(REVIEW, 1, ".review-skip"), z.literal(true));
    await page.waitFor(exists(`${REVIEW} [data-report-state="skipped"]`), 15_000);
    await waitForTurn(instance, skipper, "receiving the skip", (turn) => turn.trigger === "report_reply");
    await page.waitFor(exists(`${REVIEW} [data-reply-toggle="1"]`), 15_000);
    await click(page, `${REVIEW} [data-reply-toggle]`);
    await page.waitFor(exists(`${REVIEW} [data-replies] [data-reply="skip"]`), 5_000);
    ok(
      (await page.evaluate(`document.querySelector('${REVIEW} [data-reply="skip"]').textContent`, z.string())).includes("answered in the chat"),
      "the drawer lists the skip with its note",
    );
    log("reports: the entry menu opens another review, skipping it lists the note in the drawer");

    await pushReport(instance, presenter, "report_present", { title: "walk deck again", path: join(folder, "deck") });
    await page.waitFor(`document.querySelector('.flexlayout__tab_button [data-class-tab="presentation"]')?.getAttribute("data-fresh") === "true"`, 15_000);
    strictEqual(await count(page, `${REVIEW} [data-report-tab="${skip.id}"]`), 1, "the R class keeps its report");
    await click(page, '.flexlayout__tab_button [data-class-tab="presentation"]');
    await page.waitFor(exists(`${PRESENT} [data-report-tab="${deck.id}"] iframe[data-report-frame="2"]`), 15_000);
    await page.waitFor(`document.querySelector('.flexlayout__tab_button [data-class-tab="presentation"]')?.getAttribute("data-fresh") === "false"`, 5_000);
    log("reports: a new presentation version swaps in behind, lights 新 and goes out once looked at");

    await click(page, `${PRESENT} [data-reply-toggle]`);
    await page.waitFor(exists(`${PRESENT} [data-feedback-box]`), 5_000);
    await fill(page, `${PRESENT} [data-feedback-box]`, "tighten slide two");
    await click(page, `${PRESENT} [data-write="reports.feedback"]`);
    await page.waitFor(exists(`${PRESENT} [data-replies] [data-reply="feedback"]`), 15_000);
    deepStrictEqual((await reportVersion(instance, deck.id, 2)).feedback.map((item) => item.text), ["tighten slide two"]);
    await waitForTurn(instance, presenter, "receiving the feedback", (turn) => turn.trigger === "report_reply");
    log("reports: feedback written in the drawer reaches the presenter");

    ok((await count(page, "[data-write]")) > 0, "the control plane renders write controls");
    const readonly = await open(`${instance.urls.readonly}#view=report&report_id=${arrived.id}`);
    await readonly.waitFor(OPEN, 30_000);
    await readonly.waitFor(inScopedFrame(REVIEW, 1, "(doc) => true"), 15_000);
    strictEqual(await readonly.evaluate(kitWritesIn(REVIEW, 1), z.number()), 0, "the readonly waiting card has no answer bar");
    strictEqual(await count(readonly, "[data-write], [data-share-menu]"), 0, "the readonly report tab has no write control and no share menu");
    await setHash(readonly, `#view=report&report_id=${deck.id}`);
    await readonly.waitFor(inScopedFrame(PRESENT, 2, "(doc) => true"), 15_000);
    strictEqual(await readonly.evaluate(kitWritesIn(PRESENT, 2), z.number()), 0, "the readonly deck has no feedback box");
    await click(readonly, `${PRESENT} [data-reply-toggle]`);
    await readonly.waitFor(exists(`${PRESENT} [data-replies] [data-reply="feedback"]`), 5_000);
    strictEqual(await count(readonly, "[data-write], [data-feedback-box]"), 0, "the readonly drawer lists feedback without a box");
    log("reports: the readonly plane shows reports and replies without write controls, answer bar or feedback box");

    const phone = await open(`${instance.urls.control}#view=report&report_id=${deck.id}`, NARROW);
    await phone.waitFor(OPEN, 30_000);
    const slide = inScopedFrame(PRESENT, 2, `(doc) => [...doc.querySelectorAll(".slide")].findIndex((item) => item.hasAttribute("data-current"))`);
    await phone.waitFor(`${slide} === 0`, 15_000);
    await swipe(phone, `${PRESENT} iframe[data-report-frame="2"]`, -120);
    await phone.waitFor(`${slide} === 1`, 5_000);
    strictEqual(await attributeOf(phone, "[data-screen]", "data-screen"), "center", "a swipe on the deck pages inside and stays on the center screen");
    log("reports: a narrow swipe on the deck turns its page without switching screens");
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
