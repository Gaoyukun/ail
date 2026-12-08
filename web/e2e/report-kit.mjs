import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { z } from "zod";
import { click, count, fill } from "./lib/drive.ts";
import { pushedReport, reportVersion, shareVersion } from "./lib/reports.ts";
import { runSteps, startUserSession, waitForTurn } from "./lib/sessions.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const PERMISSIONS = Object.freeze(["workspace_read", "report_review", "report_present"]);
const READY = "window.desk.ready.then(() => true)";
const COMPOSER = "document.querySelector('.review-composer')";
const WRITES = ".review-composer, .review-skip, .review-submit, .present-feedback";
const KIT_DRAFTS = `Object.keys(localStorage).filter((key) => key.startsWith("ail.review.") || key.startsWith("ail.feedback."))`;

const QUESTION = Object.freeze({
  title: "export format",
  ask: "Pick the export format; the export is built in it.",
  question: "Which format?",
  options: [
    { name: "CSV", effect: "opens in a spreadsheet" },
    { name: "JSON", effect: "keeps nesting" },
  ],
  recommend: "CSV",
  reason: "every reader opens exports in a spreadsheet",
});

const REVIEW_PAGE = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>walk review</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/review.css">
</head>
<body>
<main class="review">
  <header class="review-head"><h1>Storage</h1><p class="review-ask">Pick the store; it is set up next.</p></header>
  <section class="question" data-id="store">
    <h2>Which store?</h2>
    <div class="choices">
      <label data-value="sqlite" data-recommended>SQLite<small>one file</small></label>
      <label data-value="postgres">PostgreSQL<small>a server to run</small></label>
    </div>
    <input data-answer="days" placeholder="30">
  </section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/review.js"></script>
</body>
</html>
`;

const DECK_PAGE = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>walk deck</title>
<link rel="stylesheet" href="/plugins/shell/static/kit/present.css">
</head>
<body>
<main class="deck">
  <section class="slide"><h1>Exports work</h1><aside class="notes">Say why.</aside></section>
  <section class="slide" data-feedback><h2>Tell me what to change</h2><p>Anything about the format.</p></section>
</main>
<script src="/plugins/shell/static/sdk.js"></script>
<script src="/plugins/shell/static/kit/present.js"></script>
</body>
</html>
`;

export const reportKit = defineWalk("report-kit", async ({ instance, open, log }) => {
  const folder = mkdtempSync(join(tmpdir(), "ail-e2e-report-kit-"));
  try {
    mkdirSync(join(folder, "review"));
    writeFileSync(join(folder, "review", "index.html"), REVIEW_PAGE);
    mkdirSync(join(folder, "deck"));
    writeFileSync(join(folder, "deck", "index.html"), DECK_PAGE);

    const asker = await startUserSession(instance, PERMISSIONS);
    await runSteps(instance, asker, [
      { mcp_call: { name: "report_review", arguments: { question: QUESTION } } },
      { end: "end_turn" },
    ]);
    const skipper = await startUserSession(instance, PERMISSIONS);
    await runSteps(instance, skipper, [
      { mcp_call: { name: "report_review", arguments: { title: "walk review", path: join(folder, "review") } } },
      { end: "end_turn" },
    ]);
    const presenter = await startUserSession(instance, PERMISSIONS);
    await runSteps(instance, presenter, [
      { mcp_call: { name: "report_present", arguments: { title: "walk deck", path: join(folder, "deck") } } },
      { end: "end_turn" },
    ]);
    const card = await pushedReport(instance, asker, "review");
    const review = await pushedReport(instance, skipper, "review");
    const deck = await pushedReport(instance, presenter, "presentation");
    log(`report-kit: pushed ${card.id} (question card), ${review.id} (review page), ${deck.id} (deck with feedback)`);

    for (const report of [card, review, deck]) {
      const page = await open(new URL(report.page, instance.urls.readonly).href);
      strictEqual(await page.evaluate(READY, z.literal(true)), true);
      strictEqual(await count(page, WRITES), 0, `the readonly ${report.id} page mounts no answer bar or feedback box`);
      if ((await count(page, "[data-answer]")) > 0) {
        await fill(page, "[data-answer]", "7");
      }
      deepStrictEqual(await page.evaluate(KIT_DRAFTS, z.array(z.string())), [], "the readonly plane keeps no drafts");
    }
    log("report-kit: readonly pages mount no answer bar or feedback box and keep no drafts");

    for (const report of [review, deck]) {
      const path = await shareVersion(instance, report);
      const page = await open(new URL(path, instance.urls.share).href);
      strictEqual(await page.evaluate(READY, z.literal(true)), true);
      strictEqual(await count(page, WRITES), 0, `the shared ${report.id} page mounts no answer bar or feedback box`);
      const api = page.requests().map(pathOf).filter((item) => item.startsWith("/api/"));
      deepStrictEqual(api, [], `the shared ${report.id} page makes no API request`);
    }
    log("report-kit: shared pages make zero API requests");

    const cardUrl = new URL(card.page, instance.urls.control).href;
    const answering = await open(cardUrl);
    await answering.waitFor(COMPOSER, 15_000);
    await click(answering, '.choices input[value="o1"]');
    await click(answering, ".review-submit");
    await answering.waitFor(`document.querySelector('.review-banner[data-state="answered"]')`, 15_000);
    strictEqual(await count(answering, ".review-composer"), 0, "the answer bar goes once the answer is in");
    strictEqual((await reportVersion(instance, card.id, card.version)).state, "answered");
    await waitForTurn(instance, asker, "receiving the answer", (turn) => turn.trigger === "report_reply");
    await answering.navigate(cardUrl);
    await answering.waitFor(`document.querySelector('.review-banner[data-state="answered"]')`, 15_000);
    strictEqual(await count(answering, ".review-composer"), 0, "an answered version opens frozen");
    strictEqual(await count(answering, ".choices input:not(:disabled)"), 0, "an answered version's choices are disabled");
    log(`report-kit: ${card.id} answered, delivered to ${asker} and frozen on reopening`);

    const skipping = await open(new URL(review.page, instance.urls.control).href);
    await skipping.waitFor(COMPOSER, 15_000);
    await fill(skipping, ".review-comment", "answered in the chat");
    await click(skipping, ".review-skip");
    await skipping.waitFor(`document.querySelector('.review-banner[data-state="skipped"]')`, 15_000);
    strictEqual((await reportVersion(instance, review.id, review.version)).state, "skipped");
    await waitForTurn(instance, skipper, "receiving the skip", (turn) => turn.trigger === "report_reply");
    deepStrictEqual(await skipping.evaluate(KIT_DRAFTS, z.array(z.string())), [], "the skip clears the draft");
    log(`report-kit: ${review.id} skipped with a note, delivered to ${skipper}`);

    const presenting = await open(new URL(deck.page, instance.urls.control).href);
    await presenting.waitFor("document.querySelector('.present-feedback textarea')", 15_000);
    await fill(presenting, ".present-feedback textarea", "make the header bold");
    ok((await presenting.evaluate(KIT_DRAFTS, z.array(z.string()))).length === 1, "the feedback draft is kept while typing");
    await click(presenting, ".present-feedback-submit");
    await presenting.waitFor(`document.querySelector('.present-feedback-status[data-kind="done"]')`, 15_000);
    const feedback = (await reportVersion(instance, deck.id, deck.version)).feedback.map((item) => item.text);
    deepStrictEqual(feedback, ["make the header bold"]);
    await waitForTurn(instance, presenter, "receiving the feedback", (turn) => turn.trigger === "report_reply");
    deepStrictEqual(await presenting.evaluate(KIT_DRAFTS, z.array(z.string())), [], "the sent feedback clears the draft");
    log(`report-kit: feedback on ${deck.id} delivered to ${presenter}`);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
