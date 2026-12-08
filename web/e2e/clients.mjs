import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { createHash } from "node:crypto";
import { z } from "zod";
import { attributeOf, click, count, exists, fill } from "./lib/drive.ts";
import { MAIN_CLIENT } from "./lib/instance.ts";
import { controlJson } from "./lib/sessions.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const PANEL = '[data-page="config"] [data-config-section="clients"]';
const ITEM = `${PANEL} tr[data-client="${MAIN_CLIENT}"]`;
const HARNESSES = `${PANEL} tr[data-client-harnesses="${MAIN_CLIENT}"]`;
const HISTORY = `${PANEL} [data-switches="${MAIN_CLIENT}"]`;
const SWITCH_FORM = `${PANEL} form[data-switch-form="${MAIN_CLIENT}"]`;
const UPLOAD = `${PANEL} form[data-upload]`;
const FAKE_ARTIFACT = "fake ail build";

const PICK_FILE = `(() => {
  const input = document.querySelector('${UPLOAD} input[data-field="file"]');
  if (input === null) throw new Error("the upload form has no file input");
  const transfer = new DataTransfer();
  transfer.items.add(new File(["${FAKE_ARTIFACT}"], "ail"));
  input.files = transfer.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
  return true;
})()`;

const Clients = z.looseObject({
  items: z.array(z.looseObject({ name: z.string(), version: z.string(), os: z.string(), arch: z.string() })),
});
const Switches = z.looseObject({
  items: z.array(z.looseObject({ id: z.number(), phase: z.string(), error: z.string().nullable() })),
});

export const clients = defineWalk("clients", async ({ instance, open, log }) => {
  const me = Clients.parse(await controlJson(instance, "GET", "/api/clients")).items.find((item) => item.name === MAIN_CLIENT);
  if (me === undefined) {
    throw new Error(`/api/clients does not list ${MAIN_CLIENT}`);
  }
  const history = async () => Switches.parse(await controlJson(instance, "GET", `/api/clients/${MAIN_CLIENT}/switches`)).items;
  const before = await history();

  const page = await open(`${instance.urls.control}#view=config`);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(exists(`${ITEM}[data-status="online"]`), 15_000);
  ok((await count(page, `${ITEM} [data-capability]`)) > 0, `${MAIN_CLIENT} shows its capability bits`);
  await page.waitFor(exists(`${HARNESSES} [data-harness="claude"] input[type="checkbox"]:not([disabled])`), 15_000);
  log(`clients: ${MAIN_CLIENT} is online with capability bits and harnesses`);

  await click(page, `${PANEL} button[data-write="clients.join_code"]`);
  await page.waitFor(exists(`${PANEL} [data-join-code]`), 10_000);
  const code = await attributeOf(page, `${PANEL} [data-join-code]`, "data-join-code");
  ok(code !== null && code.length > 0, "the join code is shown");
  log("clients: a join code was created and shown");

  await page.waitFor(exists(`${UPLOAD} input[data-field="file"]`), 10_000);
  await page.evaluate(PICK_FILE, z.literal(true));
  await fill(page, `${UPLOAD} input[data-field="version"]`, me.version);
  await fill(page, `${UPLOAD} input[data-field="os"]`, me.os);
  await fill(page, `${UPLOAD} input[data-field="arch"]`, me.arch);
  await click(page, `${UPLOAD} button[data-upload-submit]`);
  const sha256 = createHash("sha256").update(FAKE_ARTIFACT, "utf8").digest("hex");
  await page.waitFor(exists(`${PANEL} tr[data-artifact="${sha256}"]`), 15_000);
  strictEqual(await count(page, `${PANEL} [data-artifacts] [role=alert]`), 0, "the upload raised no alert");
  log(`clients: a ${FAKE_ARTIFACT.length}-byte artifact for ${me.os}/${me.arch} ${me.version} was uploaded and listed`);

  await page.waitFor(exists(`${SWITCH_FORM} option[value="${sha256}"]`), 10_000);
  await fill(page, `${SWITCH_FORM} select[data-field="artifact"]`, sha256);
  page.expectProblem(`status of 422 (Unprocessable Entity) ${new URL(`/api/clients/${MAIN_CLIENT}/switch-version`, instance.urls.control).href}`);
  await click(page, `${SWITCH_FORM} button[data-switch-version]`);
  await page.waitFor(exists("[role='dialog'] button[data-variant='primary']"), 5_000);
  await click(page, "[role='dialog'] button[data-variant='primary']");
  await page.waitFor(exists(`${SWITCH_FORM} [role=alert][data-code="SWITCH_NOT_SUPERVISED"]`), 30_000);
  const after = await history();
  strictEqual(after.length, before.length + 1, "the refused switch is recorded");
  const recorded = after[0];
  ok(
    recorded !== undefined && recorded.phase === "failed" && (recorded.error ?? "").startsWith("SWITCH_NOT_SUPERVISED"),
    `the refused switch is recorded as failed: ${JSON.stringify(recorded)}`,
  );
  await page.waitFor(exists(`${HISTORY} tr[data-switch="${recorded.id}"][data-phase="failed"]`), 15_000);
  await page.waitFor(exists(`${ITEM}[data-status="online"]`), 15_000);
  ok((await count(page, `${PANEL} [data-write]`)) > 0, "the control clients panel renders write controls");
  log("clients: the foreground daemon refused the switch with SWITCH_NOT_SUPERVISED and the history shows it as failed");

  const readonly = await open(`${instance.urls.readonly}#view=config`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists(`${ITEM}[data-status="online"]`), 15_000);
  await readonly.waitFor(exists(`${HISTORY} tr[data-switch="${recorded.id}"][data-phase="failed"]`), 15_000);
  strictEqual(await count(readonly, `${HARNESSES} [data-harness="claude"]`), 1, `readonly lists ${MAIN_CLIENT}'s claude harness`);
  strictEqual(await count(readonly, `${HARNESSES} input`), 0, "readonly shows the harnesses without switches");
  strictEqual(await count(readonly, `${PANEL} [data-write]`), 0, "the readonly clients panel renders no write controls");
  deepStrictEqual(
    readonly
      .requests()
      .map(pathOf)
      .filter((path) => path.startsWith("/api/artifacts")),
    [],
    "the readonly plane requested /api/artifacts",
  );
  log("clients: readonly lists the clients and their switch history with no write controls and no /api/artifacts requests");
});
