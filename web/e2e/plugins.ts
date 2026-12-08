import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { pluginBundle, text } from "./lib/bundle.ts";
import { click, count, setHash, styleOf } from "./lib/drive.ts";
import type { Instance, PluginRepo } from "./lib/instance.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const AMBER_TAB = "#view=plugin&plugin_id=amber&view_id=main";
const WRITE_CONTROLS = "[data-write]";
const BARE_NAMES = Object.freeze(["react", "react/jsx-runtime", "react-dom", "react-dom/client", "@ail/ui-sdk"]);
const AMBER_INK = "rgb(180, 83, 9)";

const AMBER_ENTRY = `import * as React from "react";
import * as JsxRuntime from "react/jsx-runtime";
import * as ReactDom from "react-dom";
import * as ReactDomClient from "react-dom/client";
import * as Sdk from "@ail/ui-sdk";

export const shared = {
  "react": React,
  "react/jsx-runtime": JsxRuntime,
  "react-dom": ReactDom,
  "react-dom/client": ReactDomClient,
  "@ail/ui-sdk": Sdk,
};

const PREFS = { parse: (value) => value };

function Main() {
  const goals = Sdk.useWorld((world) => world.goals.length);
  const mode = Sdk.useAccessMode();
  const prefs = Sdk.usePluginState("prefs", PREFS, { visits: 0 });
  return JsxRuntime.jsx("section", {
    className: "amber-view",
    "data-amber-view": mode,
    "data-amber-prefs": prefs.status,
    children: "Amber sees " + goals + " goals",
  });
}

function Stats() {
  return React.createElement("p", { className: "amber-slot", "data-amber-slot": Sdk.useViewport() }, "Amber stats");
}

export function register(context) {
  if (context.pluginId !== "amber" || context.hostApiVersion !== Sdk.HOST_API_VERSION) {
    throw new Error("amber got an unexpected register context " + JSON.stringify(context));
  }
  return { views: { main: Main }, shellSlots: { stats: Stats } };
}
`;

const AMBER_STYLE = `.amber-view { color: ${AMBER_INK}; }\n.amber-slot { font-weight: 700; }\n`;

const AMBER_THEME = `:root { --amber-theme: on; --desk-accent: ${AMBER_INK}; }\n`;

const FUTURE_ENTRY = `export function register() {\n  throw new Error("future needs @ail/ui-sdk 2 and must never load");\n}\n`;

const FUTURE_STYLE = ".future { color: red; }\n";

const amberRepo = (): PluginRepo => ({
  name: "amber",
  files: pluginBundle(
    {
      schemaVersion: 1,
      id: "amber",
      name: "Amber",
      version: "1.0.0",
      hostApiVersion: "^1.0.0",
      entry: "entry.js",
      styles: ["style.css"],
      contributes: {
        views: [{ id: "main", title: text("琥珀", "Amber") }],
        themes: [{ id: "amber", label: text("琥珀", "Amber"), layout: "skin", stylesheet: "theme.css" }],
        shellSlots: [{ id: "stats", slot: "right.panel", title: text("琥珀统计", "Amber stats") }],
      },
    },
    { "entry.js": AMBER_ENTRY, "style.css": AMBER_STYLE, "theme.css": AMBER_THEME },
  ),
});

const futureRepo = (): PluginRepo => ({
  name: "future",
  files: pluginBundle(
    {
      schemaVersion: 1,
      id: "future",
      name: "Future",
      version: "2.0.0",
      hostApiVersion: "^2.0.0",
      entry: "entry.js",
      styles: ["style.css"],
      contributes: { views: [{ id: "main", title: text("未来", "Future") }] },
    },
    { "entry.js": FUTURE_ENTRY, "style.css": FUTURE_STYLE },
  ),
});

const Listing = z.looseObject({ plugins: z.array(z.looseObject({ id: z.string(), base_url: z.string() })) });

const baseUrlOf = async (instance: Instance, id: string): Promise<string> => {
  const answer = await instance.control("GET", "/api/ui/plugins", undefined);
  strictEqual(answer.status, 200, `/api/ui/plugins answered ${answer.status}: ${answer.text}`);
  const body: unknown = JSON.parse(answer.text);
  const item = Listing.parse(body).plugins.find((plugin) => plugin.id === id);
  if (item === undefined) {
    throw new Error(`/api/ui/plugins does not list ${id}: ${answer.text}`);
  }
  return item.base_url;
};

const identityOf = (entry: string): string => `(async () => {
  const entry = await import(${JSON.stringify(entry)});
  const same = {};
  for (const name of ${JSON.stringify(BARE_NAMES)}) {
    same[name] = entry.shared[name] === (await import(name));
  }
  return same;
})()`;

const THEME_STATE = `(() => {
  const last = document.head.lastElementChild;
  return {
    preference: document.documentElement.getAttribute("data-theme"),
    lastIsTheme: last !== null && last.matches('link[rel="stylesheet"][data-ail-plugin="amber"][data-ail-theme="amber"]'),
    themeLinks: document.querySelectorAll("link[data-ail-theme]").length,
    styleBeforeTheme: (() => {
      const style = document.querySelector('link[data-ail-plugin="amber"]:not([data-ail-theme])');
      const theme = document.querySelector("link[data-ail-theme]");
      return style !== null && theme !== null && Boolean(style.compareDocumentPosition(theme) & Node.DOCUMENT_POSITION_FOLLOWING);
    })(),
    marker: getComputedStyle(document.documentElement).getPropertyValue("--amber-theme").trim(),
  };
})()`;

const ThemeState = z.strictObject({
  preference: z.string().nullable(),
  lastIsTheme: z.boolean(),
  themeLinks: z.number(),
  styleBeforeTheme: z.boolean(),
  marker: z.string(),
});

const setTheme = async (instance: Instance, value: string): Promise<void> => {
  const answer = await instance.control("PUT", "/api/state/shell/global/theme", { value });
  strictEqual(answer.status, 200, `PUT the theme preference answered ${answer.status}: ${answer.text}`);
};

export const plugins = defineWalk("plugins", async ({ instance, open, log }) => {
  await instance.addPlugins([amberRepo(), futureRepo()], ["amber", "future"]);
  const amberBase = await baseUrlOf(instance, "amber");

  const page = await open(`${instance.urls.control}${AMBER_TAB}`);
  await page.waitFor(OPEN, 30_000);
  await page.waitFor(`document.querySelector('[data-view="plugin"] [data-amber-view="control"][data-amber-prefs="ready"]')`, 30_000);
  strictEqual(await styleOf(page, "[data-amber-view]", "color"), AMBER_INK, "amber's style.css applies to its view");
  await page.waitFor(`document.querySelector('[data-right-tab="amber/stats"]')`, 10_000);
  await click(page, '[data-right-tab="amber/stats"]');
  await page.waitFor(`document.querySelector('[data-region="right"] [data-right-panel="amber/stats"]:not([hidden]) [data-amber-slot="desktop"]')`, 10_000);
  log("plugins: amber view class and right.panel tab mounted with the plugin stylesheet");

  deepStrictEqual(
    await page.evaluate(identityOf(`${amberBase}entry.js`), z.record(z.string(), z.boolean())),
    Object.fromEntries(BARE_NAMES.map((name) => [name, true])),
    "amber's bare imports resolve to the shell's modules through the import map",
  );
  log("plugins: react, react-dom and @ail/ui-sdk are the shell's single instances");

  await setTheme(instance, "amber/amber");
  await page.waitFor(`document.documentElement.getAttribute("data-theme") === "amber/amber" && document.querySelector("link[data-ail-theme]") !== null`, 15_000);
  deepStrictEqual(await page.evaluate(THEME_STATE, ThemeState), {
    preference: "amber/amber",
    lastIsTheme: true,
    themeLinks: 1,
    styleBeforeTheme: true,
    marker: "on",
  });
  log("plugins: the amber skin theme applies through the theme preference, last in <head>");

  await setHash(page, "#view=config");
  await page.waitFor(
    `document.querySelector('[data-config-section="plugins"] [role=alert] [data-plugin-diagnostic="future"][data-stage="compatibility"][data-code="PLUGIN_HOST_API_INCOMPATIBLE"]')`,
    10_000,
  );
  strictEqual(await count(page, '[data-plugin-row="amber"]'), 1, "the config page lists amber as loaded");
  strictEqual(await count(page, '[data-theme-active="amber/amber"]'), 1, "the config page shows amber/amber as the active theme");
  const paths = page.requests().map(pathOf);
  deepStrictEqual(
    paths.filter((path) => path.startsWith("/plugins/future/")),
    [],
    "the incompatible plugin made zero requests",
  );
  for (const file of ["entry.js", "style.css", "theme.css"]) {
    ok(paths.includes(`${amberBase}${file}`), `amber's ${file} was requested: ${paths.join(" ")}`);
  }
  log("plugins: future sits in the diagnostics with zero requests");

  const readonly = await open(`${instance.urls.readonly}${AMBER_TAB}`);
  await readonly.waitFor(OPEN, 30_000);
  await readonly.waitFor(`document.querySelector('[data-view="plugin"] [data-amber-view="readonly"][data-amber-prefs="ready"]')`, 30_000);
  await readonly.waitFor(`document.querySelector('[data-right-panel="amber/stats"] [data-amber-slot]')`, 10_000);
  strictEqual(await count(readonly, WRITE_CONTROLS), 0, "the readonly plane renders no write controls");
  strictEqual(await count(readonly, "link[data-ail-theme]"), 0, "the readonly plane keeps the default theme");
  strictEqual(await readonly.evaluate(`document.documentElement.getAttribute("data-theme")`, z.string().nullable()), "default");
  const readonlyPaths = readonly.requests().map(pathOf);
  deepStrictEqual(
    readonlyPaths.filter((path) => path.startsWith("/api/state") || path.startsWith("/api/cfg") || path.startsWith("/plugins/future/")),
    [],
    "the readonly plane touched /api/state, /api/cfg or the incompatible plugin",
  );
  log("plugins: readonly renders amber with the default theme, no writes and no state requests");

  await setTheme(instance, "default");
  await page.waitFor(`document.querySelector("link[data-ail-theme]") === null && document.documentElement.getAttribute("data-theme") === "default"`, 15_000);
  log("plugins: switching back to default removes the theme stylesheet");
});
