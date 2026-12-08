import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { pluginBundle, text } from "./lib/bundle.ts";
import { click, count, exists, fill } from "./lib/drive.ts";
import { MAIN_CLIENT } from "./lib/instance.ts";
import { controlJson } from "./lib/sessions.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const CONFIG = "#view=config";
const LEFT_LABEL = `(document.querySelector('[data-region="left"]')?.getAttribute("aria-label") ?? "")`;
const SECTIONS = `[...document.querySelectorAll("[data-config-section]")].map((section) => section.getAttribute("data-config-section"))`;
const TAB_WRITES = '[data-page="config"] [data-write]';
const PAGE_SCROLLER = `document.querySelector("[data-config-nav]").closest("[data-config]").parentElement`;
const NAV = `[...document.querySelectorAll("[data-config-group]")].map((group) => [group.getAttribute("data-config-group"), ...[...group.querySelectorAll("[data-config-nav]")].map((item) => item.getAttribute("data-config-nav"))])`;
const ENGLISH = '[data-preference="language"] input[value="en"]';
const PREFS = "[data-preference-form]";
const SAVEBAR = `document.querySelector('${PREFS} [data-savebar]')?.getAttribute("data-open")`;
const CAPACITY = 'form[data-cfg-table="resource-capacity"]';
const CAPACITY_ROW = Object.freeze({ resource: "core:harness:claude", client_name: MAIN_CLIENT, capacity: 2 });

const slateRepo = () => ({
  name: "slate",
  files: pluginBundle(
    {
      schemaVersion: 1,
      id: "slate",
      name: "Slate",
      version: "1.0.0",
      hostApiVersion: "^1.0.0",
      entry: "entry.js",
      contributes: { themes: [{ id: "slate", label: text("石板", "Slate"), layout: "skin", stylesheet: "theme.css" }] },
    },
    { "entry.js": "export function register() {\n  return {};\n}\n", "theme.css": ":root { --slate-theme: on; }\n" },
  ),
});

const Capacity = z.looseObject({ items: z.array(z.looseObject({ resource: z.string(), client_name: z.string(), capacity: z.number() })) });
const Docs = z.looseObject({ items: z.array(z.looseObject({ name: z.string() })) });
const ChatTabs = z.looseObject({ value: z.number() });

export const config = defineWalk("config", async ({ instance, open, log }) => {
  await instance.addPlugins([slateRepo()], ["slate"]);
  const before = Capacity.parse(await controlJson(instance, "GET", "/api/cfg/resource-capacity"));
  const url = `${instance.urls.control}${CONFIG}`;
  const page = await open(url);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(exists(`[data-config] nav [data-config-nav]`), 15_000);
  deepStrictEqual(await page.evaluate(NAV, z.array(z.array(z.string()))), [
    ["prefs", "preferences"],
    ["desk", "clients", "main-repo", "catalog", "cfg", "models"],
    ["records", "docs", "plugins"],
  ]);
  deepStrictEqual(await page.evaluate(SECTIONS, z.array(z.string())), ["preferences", "clients", "main-repo", "catalog", "cfg", "models", "docs", "plugins"]);
  await click(page, '[data-config-nav="plugins"]');
  await page.waitFor(`${PAGE_SCROLLER}.scrollTop > 0`, 10_000);
  await click(page, '[data-config-nav="preferences"]');
  log("config: the directory groups the sections as v0.1.1-rc did and jumps to each");

  await page.waitFor(exists(`${ENGLISH}:not([disabled])`), 15_000);
  strictEqual(await page.evaluate(LEFT_LABEL, z.string()), "左栏");
  await click(page, ENGLISH);
  await page.waitFor(`${LEFT_LABEL} === "Left column"`, 10_000);
  strictEqual(await page.evaluate("document.documentElement.lang", z.string()), "en");
  await page.navigate("about:blank");
  await page.navigate(url);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(`${LEFT_LABEL} === "Left column"`, 15_000);
  strictEqual(await page.evaluate("document.documentElement.lang", z.string()), "en");
  log("config: the language switched to English and stayed English after a reload");

  await page.waitFor(exists('[data-preference="theme"] input[value="slate/slate"]:not([disabled])'), 30_000);
  await click(page, '[data-preference="theme"] input[value="slate/slate"]');
  await page.waitFor(
    `document.head.lastElementChild?.matches('link[rel="stylesheet"][data-ail-plugin="slate"][data-ail-theme="slate"]') === true`,
    15_000,
  );
  strictEqual(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue("--slate-theme").trim()`, z.string()), "on");
  log("config: the theme picker lists slate/slate and choosing it appends its stylesheet last in <head>");

  await page.waitFor(exists(`${PREFS} input[data-field="chat_tabs"]`), 15_000);
  const tabsBefore = Number(await page.evaluate(`document.querySelector('${PREFS} input[data-field="chat_tabs"]').value`, z.string()));
  const tabsAfter = tabsBefore + 1;
  strictEqual(await page.evaluate(SAVEBAR, z.string()), "false");
  await fill(page, `${PREFS} input[data-field="chat_tabs"]`, String(tabsAfter));
  strictEqual(await page.evaluate(SAVEBAR, z.string()), "true");
  await click(page, `${PREFS} button[data-undo]`);
  strictEqual(await page.evaluate(`document.querySelector('${PREFS} input[data-field="chat_tabs"]').value`, z.string()), String(tabsBefore));
  await fill(page, `${PREFS} input[data-field="chat_tabs"]`, String(tabsAfter));
  await click(page, `${PREFS} button[data-save]`);
  await page.waitFor(`${SAVEBAR} === "false"`, 15_000);
  strictEqual(ChatTabs.parse(await controlJson(instance, "GET", "/api/state/shell/global/chat_tabs")).value, tabsAfter);
  await page.navigate("about:blank");
  await page.navigate(url);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(`document.querySelector('${PREFS} input[data-field="chat_tabs"]')?.value === "${tabsAfter}"`, 15_000);
  log(`config: undo drops a preference change, save writes it and it is still there after a reload (chat tabs ${tabsBefore} → ${tabsAfter})`);

  await page.waitFor(exists(`${CAPACITY} [data-add-row]:not([disabled])`), 15_000);
  await click(page, `${CAPACITY} [data-add-row]`);
  const row = `${CAPACITY} tr[data-cfg-row]:last-of-type`;
  await fill(page, `${row} [data-column="resource"]`, CAPACITY_ROW.resource);
  await fill(page, `${row} [data-column="client_name"]`, CAPACITY_ROW.client_name);
  await fill(page, `${row} [data-column="capacity"]`, String(CAPACITY_ROW.capacity));
  await click(page, `${CAPACITY} button[data-save]`);
  await page.waitFor(`document.querySelector('${CAPACITY} button[data-save]')?.disabled === true`, 15_000);
  strictEqual(await count(page, `${CAPACITY} [role=alert]`), 0, "saving resource-capacity raised no alert");
  const saved = Capacity.parse(await controlJson(instance, "GET", "/api/cfg/resource-capacity"));
  deepStrictEqual(saved.items, [...before.items, CAPACITY_ROW]);
  await page.navigate("about:blank");
  await page.navigate(url);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(exists(`${CAPACITY} tr[data-cfg-row]`), 15_000);
  deepStrictEqual(
    await page.evaluate(
      `[...document.querySelectorAll('${CAPACITY} tr[data-cfg-row]')].map((tr) => [...tr.querySelectorAll("[data-column]")].map((cell) => cell.value))`,
      z.array(z.array(z.string())),
    ),
    saved.items.map((item) => [item.resource, item.client_name, String(item.capacity)]),
  );
  log("config: a resource-capacity row saved and is still there after a reload");

  const docs = Docs.parse(await controlJson(instance, "GET", "/api/docs?query=worker"));
  const doc = docs.items[0]?.name;
  if (doc === undefined) {
    throw new Error("/api/docs?query=worker lists no document");
  }
  await fill(page, '[data-filter="docs"]', "worker");
  await page.waitFor(exists(`button[data-doc="${doc}"]`), 15_000);
  await click(page, `button[data-doc="${doc}"]`);
  await page.waitFor(
    `document.querySelector('[data-doc-body="${doc}"] h1, [data-doc-body="${doc}"] h2, [data-doc-body="${doc}"] p') !== null`,
    15_000,
  );
  log(`config: the docs list opened ${doc} and rendered it as Markdown`);

  await page.waitFor(exists('[data-catalog-goal="tools/two-step"]'), 15_000);
  await page.waitFor(exists('[data-main-repo="main"]'), 15_000);
  strictEqual(await count(page, "[data-main-register]"), 0, "a registered main repository offers no registration form");
  ok((await count(page, TAB_WRITES)) > 0, "the control config tab renders write controls");
  log("config: the catalog lists tools/two-step and the main repository shows as registered");

  const readonly = await open(`${instance.urls.readonly}${CONFIG}`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(exists('[data-catalog-goal="tools/two-step"]'), 15_000);
  await readonly.waitFor(exists('[data-main-repo="main"]'), 15_000);
  deepStrictEqual(await readonly.evaluate(SECTIONS, z.array(z.string())), ["clients", "main-repo", "catalog", "docs", "plugins"]);
  deepStrictEqual(await readonly.evaluate(NAV, z.array(z.array(z.string()))), [
    ["desk", "clients", "main-repo", "catalog"],
    ["records", "docs", "plugins"],
  ]);
  strictEqual(await count(readonly, TAB_WRITES), 0, "the readonly config tab renders no write controls");
  deepStrictEqual(
    readonly
      .requests()
      .map(pathOf)
      .filter((path) => path.startsWith("/api/state") || path.startsWith("/api/cfg") || path.startsWith("/api/artifacts")),
    [],
    "the readonly config tab touched /api/state, /api/cfg or /api/artifacts",
  );
  log("config: readonly has five sections, no write controls and no /api/state, /api/cfg or /api/artifacts requests");

  await controlJson(instance, "PUT", "/api/cfg/resource-capacity", { items: before.items });
  await controlJson(instance, "PUT", "/api/state/shell/global/theme", { value: "default" });
  await controlJson(instance, "PUT", "/api/state/shell/global/chat_tabs", { value: tabsBefore });
  await controlJson(instance, "PUT", "/api/state/shell/global/language", { value: "zh" });
  await page.waitFor(`${LEFT_LABEL} === "左栏" && document.querySelector("link[data-ail-theme]") === null`, 15_000);
  log("config: language, theme and resource-capacity restored");
});
