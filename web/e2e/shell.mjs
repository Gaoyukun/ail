import { deepStrictEqual, ok, strictEqual } from "node:assert/strict";
import { z } from "zod";
import {
  NARROW,
  altDigit,
  attributeOf,
  boxOf,
  captureOpens,
  click,
  count,
  dragTabToRightEdge,
  exists,
  launchPlaybook,
  mouseDrag,
  openedUrls,
  reduceMotion,
  setHash,
  styleOf,
  swipe,
} from "./lib/drive.ts";
import { controlJson, startUserSession } from "./lib/sessions.ts";
import { contentOf, near, tabsetsOf, widthOf } from "./lib/layout.ts";
import { reload } from "./lib/terminals.ts";
import { poll } from "./lib/time.ts";
import { defineWalk } from "./lib/walk.ts";

const OPEN = `document.querySelector('[data-connection="open"]')`;
const SCREEN = "[data-screen]";
const GOAL = '[data-class="goal"]';
const JOURNAL = `${GOAL}[data-view="journal"] [data-journal-tab]`;
const SWITCHER = "nav > button[data-switch]";
const WRITE_CONTROLS = "[data-write]";
const FOCUSED_REGION = `document.activeElement?.getAttribute("data-region") ?? null`;
const HASH = "location.hash";
const COLUMNS = Object.freeze({ left: { width: 260, open: true }, right: { width: 400, open: true } });
const CLASS_SPLITTER = '[data-layer="classes"] .flexlayout__splitter:not([data-layer="chats"] *)';
const OVERFLOW = '[data-layer="classes"] .flexlayout__tab_button_overflow';
const SOLO_ABSENT = Object.freeze([
  { selector: "[data-desk]", what: "desk" },
  { selector: '[data-region="left"]', what: "left column" },
  { selector: '[data-region="right"]', what: "right column" },
  { selector: "[data-open-alone]", what: "↗ of its own" },
]);
const Column = z.looseObject({ width: z.number(), open: z.boolean() });
const Stored = z.looseObject({ value: z.looseObject({ left: Column, right: Column }) });

const INJECT_OWNERS = `(() => {
  const host = document.querySelector('${JOURNAL}');
  if (host === null) throw new Error("the journal is not rendered");
  const code = document.createElement("pre");
  code.id = "e2e-code";
  code.style.cssText = "overflow-x: auto; white-space: pre; margin: 0; height: 48px";
  code.textContent = "x".repeat(400);
  host.prepend(code);
  for (const name of ["react-flow", "xterm"]) {
    const block = document.createElement("div");
    block.id = "e2e-" + name;
    block.className = name;
    block.style.height = "48px";
    block.textContent = name;
    host.prepend(block);
  }
  const frame = document.createElement("iframe");
  frame.id = "e2e-iframe";
  frame.style.cssText = "display: block; width: 100%; height: 48px; border: 0";
  host.prepend(frame);
  return true;
})()`;

const SELECT_JOURNAL = `(() => {
  const host = document.querySelector('${JOURNAL}');
  window.getSelection().selectAllChildren(host);
  return window.getSelection().toString() !== "";
})()`;

export const shell = defineWalk("shell", async ({ instance, open, log }) => {
  const { goal, workflow } = await launchPlaybook(instance, "e2e shell");
  const link = `#view=goal&goal_id=${goal}`;
  const page = await open(instance.urls.control);
  await page.waitFor(OPEN, 30_000);
  const focused = () => page.evaluate(FOCUSED_REGION, z.string().nullable());

  const left = await boxOf(page, 'aside[data-side="left"]');
  const center = await boxOf(page, '[data-region="center"]');
  const right = await boxOf(page, 'aside[data-side="right"]');
  ok(left.x < center.x && center.x < right.x, `three columns side by side: ${JSON.stringify({ left, center, right })}`);
  near(left.width, COLUMNS.left.width, "the left column starts at its default width");
  near(right.width, COLUMNS.right.width, "the right column starts at its default width");
  strictEqual(await count(page, SWITCHER), 0, "the desktop has no bottom switcher");
  for (const side of ["left", "right"]) {
    await click(page, `[data-region="center"] [data-toggle="${side}"]`);
    strictEqual(await widthOf(page, `aside[data-side="${side}"]`), 0, `the ${side} column collapses`);
    ok((await widthOf(page, '[data-region="center"]')) > center.width, `the center widens when ${side} collapses`);
    await click(page, `[data-region="center"] [data-toggle="${side}"]`);
    near(await widthOf(page, `aside[data-side="${side}"]`), side === "left" ? left.width : right.width, `the ${side} column comes back`);
  }
  log("shell: desktop three columns collapse and expand");

  await mouseDrag(page, '[data-resizer="left"]', 80);
  near(await widthOf(page, 'aside[data-side="left"]'), left.width + 80, "dragging the left edge widens the left column");
  await mouseDrag(page, '[data-resizer="right"]', -60);
  near(await widthOf(page, 'aside[data-side="right"]'), right.width + 60, "dragging the right edge widens the right column");
  await click(page, '[data-region="center"] [data-toggle="right"]');
  await poll("the dragged columns reach the server", 10_000, async () => {
    const answer = await instance.control("GET", "/api/state/shell/layout/columns", undefined);
    if (answer.status !== 200) {
      return null;
    }
    const { value } = Stored.parse(JSON.parse(answer.text));
    return Math.abs(value.left.width - (left.width + 80)) <= 2 && !value.right.open ? true : null;
  });
  await reload(page);
  near(await widthOf(page, 'aside[data-side="left"]'), left.width + 80, "the left width survives a reload");
  strictEqual(await widthOf(page, 'aside[data-side="right"]'), 0, "the collapsed right column stays collapsed after a reload");
  await click(page, '[data-region="center"] [data-toggle="right"]');
  near(await widthOf(page, 'aside[data-side="right"]'), right.width + 60, "the right column reopens at its dragged width");
  log("shell: dragged widths and the collapsed column survive a reload");

  await click(page, '[data-region="center"] [data-toggle="left"]');
  await altDigit(page, 1);
  ok((await widthOf(page, 'aside[data-side="left"]')) > 0, "Alt+1 expands the left column");
  strictEqual(await focused(), "left");
  await altDigit(page, 3);
  strictEqual(await focused(), "right");
  await altDigit(page, 2);
  strictEqual(await focused(), "center");
  log("shell: desktop Alt+1/2/3 open and focus the regions");

  await setHash(page, "#view=journal");
  await page.waitFor(exists(JOURNAL), 15_000);
  await setHash(page, link);
  await page.waitFor(exists(`${GOAL}[data-view="goal"] [data-goal-header]`), 15_000);
  await setHash(page, `${link}&workflow_id=${workflow}`);
  await page.waitFor(exists(`${GOAL} [data-workflow-detail="${workflow}"]`), 15_000);
  strictEqual(await count(page, ".flexlayout__tab_button [data-class-tab]"), 5, "objects open inside the five classes, no new tabs");
  strictEqual(await count(page, `${GOAL} [data-entry-menu]`), 0, "the goal class's row 2 has no entry menu: only R and P have one");
  strictEqual(
    await page.evaluate(`document.querySelector('${GOAL} [data-control-bar="goal"]').parentElement.firstElementChild.getAttribute("data-control-bar")`, z.string()),
    "goal",
    "the goal class's row 2 starts with its own controls",
  );
  await click(page, '.flexlayout__tab_button [data-class-tab="session"]');
  strictEqual(await page.evaluate(HASH, z.string()), "", "the empty session class clears the hash");
  await click(page, '.flexlayout__tab_button [data-class-tab="goal"]');
  strictEqual(await page.evaluate(HASH, z.string()), `${link}&workflow_id=${workflow}`, "going back to the goal class restores its hash");
  log("shell: deep links land in their class, whose row 2 has no shell entry menu");

  await click(page, "[data-open-config]");
  await page.waitFor(exists('[data-page="config"] [data-config-section]'), 15_000);
  strictEqual(await page.evaluate(HASH, z.string()), "#view=config");
  ok((await page.evaluate(`document.querySelector("[data-desk]").closest("[hidden]") !== null`, z.boolean())), "the config page covers the desk");
  await click(page, "[data-back-desk]");
  await page.waitFor(`document.querySelector('[data-page="config"]') === null`, 5_000);
  strictEqual(await page.evaluate(HASH, z.string()), `${link}&workflow_id=${workflow}`, "back from the config page returns to the goal");
  log("shell: the config page opens from the gear and goes back to the desk");

  await captureOpens(page);
  await click(page, `${GOAL} [data-open-alone]`);
  const [solo] = await openedUrls(page);
  strictEqual(solo, `?solo${link}&workflow_id=${workflow}`, "↗ opens the goal alone");
  const alone = await open(new URL(solo, instance.urls.control).href);
  await alone.waitFor(exists(`${GOAL} [data-goal-header]`), 30_000);
  strictEqual(await count(alone, "[data-desk]"), 0, "the solo window has no desk");
  strictEqual(await count(alone, "[data-open-alone]"), 0, "the solo window offers no ↗ of its own");

  await click(page, '.flexlayout__tab_button [data-class-tab="session"]');
  await click(page, '[data-layer="chats"] [data-open-alone="session"]');
  strictEqual((await openedUrls(page)).at(-1), "?solo=session", "↗ on the new-session page opens the session class alone");
  const newChat = await open(new URL("?solo=session", instance.urls.control).href);
  await newChat.waitFor(exists('[data-layer="chats"] [data-chat="chat-new"] [data-session-new]'), 30_000);
  for (const { selector, what } of SOLO_ABSENT) {
    strictEqual(await count(newChat, selector), 0, `the new-session window has no ${what}`);
  }
  strictEqual(await count(newChat, "[data-chat-plus]"), 1, "the new-session window keeps its + on row 2");
  const fresh = await open(instance.urls.control);
  await fresh.waitFor(OPEN, 30_000);
  await captureOpens(fresh);
  await click(fresh, '.flexlayout__tab_button [data-class-tab="goal"]');
  await click(fresh, `${GOAL} [data-open-alone="goal"]`);
  strictEqual((await openedUrls(fresh)).at(-1), "?solo=goal", "↗ on the goal list opens the goal class alone");
  const list = await open(new URL("?solo=goal", instance.urls.control).href);
  await list.waitFor(exists(`${GOAL}:not([data-view]) [data-list-state="all"]`), 30_000);
  await click(list, `${GOAL} [data-list-state="all"]`);
  await list.waitFor(exists(`${GOAL}:not([data-view]) [data-quick-goal="${goal}"]`), 30_000);
  for (const { selector, what } of SOLO_ABSENT) {
    strictEqual(await count(list, selector), 0, `the goal list window has no ${what}`);
  }
  strictEqual(await count(list, `${GOAL} [data-control-bar="goal"]`), 1, "the goal list window keeps its row 2");
  await click(list, `[data-quick-goal="${goal}"]`);
  await list.waitFor(exists(`${GOAL}[data-view="goal"] [data-goal-header]`), 15_000);
  strictEqual(await list.evaluate(HASH, z.string()), link, "a row of the goal list window opens the goal in the same window");
  strictEqual(await count(list, "[data-desk]"), 0, "the goal list window still has no desk");
  log("shell: the new-session page and the goal list open alone");

  await click(page, '[data-right-tab="router"]');
  strictEqual(await attributeOf(page, '[data-right-tab="router"]', "aria-selected"), "true");
  strictEqual(await attributeOf(page, '[data-right-tab="board"]', "aria-selected"), "false");
  strictEqual(await page.evaluate(`document.querySelector('[data-right-panel="board"]').hidden`, z.boolean()), true, "one right tab at a time");
  await click(page, '[data-open-panel="router"]');
  strictEqual((await openedUrls(page)).at(-1), "?panel=router");
  const panel = await open(new URL("?panel=router", instance.urls.control).href);
  await panel.waitFor(exists('[data-panel-alone="router"] [data-router-panel]'), 30_000);
  strictEqual(await count(panel, "[data-desk]"), 0, "the panel window has no desk");
  await click(page, '[data-right-tab="board"]');
  await page.send("Page.bringToFront", {});
  log("shell: solo goal window, single-choice right tabs and the router panel window");

  const chats = [await startUserSession(instance, []), await startUserSession(instance, [])];
  for (const id of chats) {
    await setHash(page, `#view=session&session_id=${id}`);
    await page.waitFor(exists(`[data-chat-tab="${id}"]`), 15_000);
  }
  await dragTabToRightEdge(page, `[data-chat-tab="${chats[1]}"]`, contentOf("[data-chat-tab]"));
  await page.waitFor(`${tabsetsOf("[data-chat-tab]")} === 2`, 5_000);
  ok((await boxOf(page, `[data-chat="${chats[0]}"]`)).x < (await boxOf(page, `[data-chat="${chats[1]}"]`)).x, "the two chats sit side by side");
  await dragTabToRightEdge(page, '[data-class-tab="goal"]', contentOf('[data-class-tab="session"]'));
  await page.waitFor(`${tabsetsOf("[data-class-tab]")} === 2`, 5_000);
  ok((await boxOf(page, '[data-layer="chats"]')).x < (await boxOf(page, GOAL)).x, "the goal class sits beside the session class");
  log("shell: a chat sub-tab and a class tab split into side-by-side panes");

  const squeezed = await page.evaluate(`${contentOf('[data-class-tab="session"]')}.getBoundingClientRect().width`, z.number());
  await mouseDrag(page, CLASS_SPLITTER, -(squeezed - 120));
  await page.waitFor(exists(OVERFLOW), 5_000);
  await click(page, OVERFLOW);
  await page.waitFor(exists(".flexlayout__popup_menu_item [data-class-tab]"), 5_000);
  const hidden = await attributeOf(page, ".flexlayout__popup_menu_item [data-class-tab]", "data-class-tab");
  await click(page, ".flexlayout__popup_menu_item");
  await page.waitFor(`document.querySelector(".flexlayout__popup_menu_item") === null`, 5_000);
  strictEqual(await attributeOf(page, `.flexlayout__tab_button [data-class-tab="${hidden}"]`, "data-class-tab"), hidden);
  ok(
    await page.evaluate(`document.querySelector('.flexlayout__tab_button [data-class-tab="${hidden}"]').closest(".flexlayout__tab_button").classList.contains("flexlayout__tab_button--selected")`, z.boolean()),
    "the overflow menu selects the hidden class",
  );
  log("shell: the tab overflow menu of a squeezed pane opens and selects without an error");

  const phone = await open(`${instance.urls.control}#view=journal`, NARROW);
  await phone.waitFor(OPEN, 30_000);
  await phone.waitFor(exists(JOURNAL), 15_000);
  const screen = () => attributeOf(phone, SCREEN, "data-screen");
  strictEqual(await attributeOf(phone, "[data-viewport]", "data-viewport"), "narrow");
  strictEqual(await screen(), "center", "the center screen is the default");
  strictEqual(await count(phone, SWITCHER), 0, "the narrow shell has no bottom bar");
  const narrowCenter = await boxOf(phone, '[data-region="center"]');
  ok(Math.abs(narrowCenter.x) < 1 && Math.abs(narrowCenter.width - NARROW.width) < 1, `the center fills the width: ${JSON.stringify(narrowCenter)}`);
  ok(Math.abs(narrowCenter.y) < 1 && Math.abs(narrowCenter.height - NARROW.height) < 1, `the center fills the height: ${JSON.stringify(narrowCenter)}`);
  await click(phone, '[data-screen-slot="center"] [data-toggle="left"]');
  strictEqual(await screen(), "left", "the left toggle opens the left overlay");
  await phone.waitFor(`Math.abs(document.querySelector('[data-screen-slot="left"]').getBoundingClientRect().x) < 1`, 2_000);
  await click(phone, '[data-screen-slot="left"] [data-toggle="left"]');
  strictEqual(await screen(), "center", "the toggle inside the overlay closes it");
  for (const step of [
    { dx: -120, from: JOURNAL, to: "right" },
    { dx: 120, from: '[data-screen-slot="right"] [data-region="right"]', to: "center" },
    { dx: 120, from: JOURNAL, to: "left" },
    { dx: -120, from: '[data-screen-slot="left"] [data-region="left"]', to: "center" },
  ]) {
    await swipe(phone, step.from, step.dx);
    strictEqual(await screen(), step.to, `swiping ${step.dx}px on ${step.from}`);
    await phone.waitFor(`Math.abs(document.querySelector('[data-region="${step.to}"]').getBoundingClientRect().x) < 1`, 2_000);
  }
  log("shell: narrow overlays open by toggle and by swipe");

  await phone.evaluate(INJECT_OWNERS, z.literal(true));
  for (const owner of [".flexlayout__tabset_tabbar_outer", "#e2e-code", "#e2e-react-flow", "#e2e-xterm", "#e2e-iframe"]) {
    await swipe(phone, owner, -120);
    strictEqual(await screen(), "center", `a swipe on ${owner} stays on the center screen`);
  }
  strictEqual(await phone.evaluate(SELECT_JOURNAL, z.boolean()), true);
  await swipe(phone, JOURNAL, -120);
  strictEqual(await screen(), "center", "a swipe while text is selected stays on the center screen");
  await phone.evaluate("(() => { window.getSelection().removeAllRanges(); return true; })()", z.literal(true));
  log("shell: swipes on the tab bar, code, DAG, terminal, report frame and a selection stay inside");

  for (const step of [
    { digit: 1, region: "left" },
    { digit: 3, region: "right" },
    { digit: 2, region: "center" },
  ]) {
    await altDigit(phone, step.digit);
    strictEqual(await screen(), step.region, `Alt+${step.digit}`);
    strictEqual(await phone.evaluate(FOCUSED_REGION, z.string().nullable()), step.region);
  }
  log("shell: narrow Alt+1/2/3 switch screens and focus them");

  const overlay = '[data-screen-slot="left"]';
  ok(!(await styleOf(phone, overlay, "transition-duration")).split(",").every((part) => part.trim() === "0s"), "overlays slide without reduced motion");
  await reduceMotion(phone, true);
  ok((await styleOf(phone, overlay, "transition-duration")).split(",").every((part) => part.trim() === "0s"), "reduced motion drops the slide");
  await altDigit(phone, 1);
  strictEqual(Math.round((await boxOf(phone, overlay)).x), 0, "the left overlay is in place at once");
  await reduceMotion(phone, false);
  log("shell: reduced motion opens overlays without a transition");

  const readonly = await open(instance.urls.readonly);
  await readonly.waitFor(OPEN, 30_000);
  deepStrictEqual(
    await readonly.evaluate(`[...document.querySelectorAll("[data-region]")].map((element) => element.getAttribute("data-region"))`, z.array(z.string())),
    ["left", "center", "right"],
  );
  strictEqual(await count(readonly, WRITE_CONTROLS), 0, "the readonly plane renders no write controls");
  strictEqual(await count(readonly, '[data-class-tab="bash"]'), 0, "the readonly plane has no Bash class");
  strictEqual(await count(readonly, '[data-right-tab="terminals"], [data-right-tab="shortcuts"]'), 0, "the readonly plane has no Bash or Script right tab");
  log("shell: readonly plane has the three regions, no write controls and no Bash or Script");

  await controlJson(instance, "PUT", "/api/state/shell/layout/columns", { value: COLUMNS });
  await controlJson(instance, "PUT", "/api/state/shell/layout/right_tab", { value: "board" });
});
