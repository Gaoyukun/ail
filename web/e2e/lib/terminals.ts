import { ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import { press } from "./drive.ts";
import type { Instance } from "./instance.ts";
import type { Page } from "./page.ts";
import { controlJson } from "./sessions.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;

const Terminals = z.looseObject({ items: z.array(z.looseObject({ id: z.string() })) });

export const listedTerminals = async (instance: Instance): Promise<string[]> =>
  Terminals.parse(await controlJson(instance, "GET", "/api/terminals")).items.map((item) => item.id);

export const closeAllTerminals = async (instance: Instance): Promise<void> => {
  for (const id of await listedTerminals(instance)) {
    const answer = await instance.control("DELETE", `/api/terminals/${id}`, undefined);
    strictEqual(answer.status, 204, `closing terminal ${id} before the walk: ${answer.text}`);
  }
};

export const terminalIn = (id: string, kind: string): string =>
  `document.querySelector('[data-terminal-head="${id}"][data-terminal-state="${kind}"]')`;

export const terminalShows = (id: string, mark: string, times: number): string =>
  `(document.querySelector('[data-terminal-screen="${id}"] .xterm-rows')?.textContent ?? "").split(${JSON.stringify(mark)}).length - 1 >= ${times}`;

export const typeLine = async (page: Page, id: string, text: string): Promise<void> => {
  const focused = await page.evaluate(
    `(() => {
      const input = document.querySelector('[data-terminal-screen="${id}"] .xterm-helper-textarea');
      if (input === null) throw new Error("the terminal has no input element");
      input.focus();
      return document.activeElement === input;
    })()`,
    z.boolean(),
  );
  ok(focused, "the terminal input takes focus");
  await page.send("Input.insertText", { text });
  await press(page, "Enter", "Enter", 13);
};

export const reload = async (page: Page): Promise<void> => {
  await page.evaluate("(() => { window.__e2eBeforeReload = true; return true; })()", z.literal(true));
  await page.send("Page.reload", {});
  await page.waitFor(`!window.__e2eBeforeReload && ${OPEN}`, 30_000);
};
