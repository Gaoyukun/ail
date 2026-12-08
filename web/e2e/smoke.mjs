import { deepStrictEqual } from "node:assert/strict";
import { z } from "zod";
import { poll } from "./lib/time.ts";
import { defineWalk, pathOf } from "./lib/walk.ts";

const ShellState = z.strictObject({
  connection: z.string().nullable(),
  accessMode: z.string().nullable(),
  newVersion: z.boolean(),
  alert: z.boolean(),
  lang: z.string(),
  theme: z.string().nullable(),
  title: z.string(),
});

const readShell = `(() => ({
  connection: document.querySelector("[data-connection]")?.getAttribute("data-connection") ?? null,
  accessMode: document.querySelector("[data-access-mode]")?.getAttribute("data-access-mode") ?? null,
  newVersion: document.querySelector('[data-notice^="version:"]') !== null,
  alert: document.querySelector("[role=alert]") !== null,
  lang: document.documentElement.lang,
  theme: document.documentElement.getAttribute("data-theme"),
  title: document.title,
}))()`;

export const smoke = defineWalk("smoke", async ({ instance, open, log }) => {
  const planes = [
    { mode: "control", url: instance.urls.control },
    { mode: "readonly", url: instance.urls.readonly },
  ];
  for (const plane of planes) {
    const page = await open(plane.url);
    await page.waitFor(`document.querySelector('[data-connection="open"]')`, 30_000);
    const shell = await page.evaluate(readShell, ShellState);
    deepStrictEqual(shell, {
      connection: "open",
      accessMode: plane.mode,
      newVersion: false,
      alert: false,
      lang: "zh",
      theme: "default",
      title: "aiL",
    });
    const reads = plane.mode === "control" ? 3 : 0;
    await poll(`${reads} preference read(s) on the ${plane.mode} plane`, 10_000, () =>
      Promise.resolve(page.requests().filter((url) => pathOf(url).startsWith("/api/state")).length >= reads ? true : null),
    );
    const paths = page.requests().map(pathOf);
    const stateOrConfig = paths.filter((path) => path.startsWith("/api/state") || path.startsWith("/api/cfg"));
    deepStrictEqual(
      ["/api/capabilities", "/api/live"].filter((path) => !paths.includes(path)),
      [],
      `${plane.mode} did not request the capabilities and the live socket: ${paths.join(" ")}`,
    );
    if (plane.mode === "readonly") {
      deepStrictEqual(stateOrConfig, [], "the readonly plane touched /api/state or /api/cfg");
    } else {
      deepStrictEqual(
        [...stateOrConfig].sort(),
        ["/api/state/shell?objects=board", "/api/state/shell?objects=global", "/api/state/shell?objects=layout"],
        "the control plane reads exactly the shell, layout and board preferences",
      );
    }
    log(`smoke: ${plane.mode} shell open, ${paths.length} same-origin request(s)`);
  }
});
