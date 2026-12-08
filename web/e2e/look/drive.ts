import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { z } from "zod";
import type { Page } from "../lib/page.ts";

interface Scope {
  readonly within?: Target;
  readonly near?: Target;
}

export type Target =
  | (Scope & {
      readonly role: string;
      readonly name: string;
      readonly exact?: boolean;
      readonly selected?: boolean;
      readonly expanded?: boolean;
    })
  | (Scope & { readonly text: string; readonly exact?: boolean })
  | (Scope & { readonly flex: string; readonly text?: string; readonly selected?: boolean });

export type Screen = "left" | "right";

export interface Driver {
  readonly open: (hash: string) => Promise<void>;
  readonly ready: () => Promise<void>;
  readonly screen: (screen: Screen) => Promise<void>;
  readonly leave: (screen: Screen) => Promise<void>;
  readonly centerTab: (label: string) => Promise<void>;
  readonly rightTab: (label: string) => Promise<void>;
  readonly click: (target: Target) => Promise<void>;
  readonly see: (target: Target) => Promise<void>;
  readonly reveal: (target: Target) => Promise<void>;
  readonly settle: () => Promise<void>;
}

export interface Failure {
  readonly step: number;
  readonly action: string;
  readonly reason: string;
}

const WAIT_MS = 15_000;
const QUIET_MS = 500;

const LOCATE = String.raw`(spec) => {
  const norm = (value) => (value ?? "").replace(/\s+/g, " ").trim();
  const FROM_CONTENT = new Set(["button", "link", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "heading",
    "cell", "columnheader", "rowheader", "row", "treeitem", "checkbox", "radio", "switch", "tooltip"]);
  const INPUTS = { button: "button", submit: "button", reset: "button", image: "button", checkbox: "checkbox", radio: "radio",
    search: "searchbox", range: "slider", number: "spinbutton", text: "textbox", email: "textbox", url: "textbox", tel: "textbox", password: "textbox" };
  const named = (element) => element.hasAttribute("aria-label") || element.hasAttribute("aria-labelledby");
  const implicit = (element) => {
    const tag = element.localName;
    if (tag === "a") return element.hasAttribute("href") ? "link" : null;
    if (tag === "button" || tag === "summary") return "button";
    if (tag === "input") return INPUTS[(element.getAttribute("type") ?? "text").toLowerCase()] ?? null;
    if (tag === "textarea") return "textbox";
    if (tag === "select") return element.multiple || element.size > 1 ? "listbox" : "combobox";
    if (/^h[1-6]$/.test(tag)) return "heading";
    const roles = { option: "option", tr: "row", td: "cell", th: "columnheader", table: "table", ul: "list", ol: "list", li: "listitem",
      nav: "navigation", main: "main", aside: "complementary", article: "article", dialog: "dialog", details: "group", img: "img",
      hr: "separator", output: "status" };
    if (tag in roles) return roles[tag];
    if (tag === "section") return named(element) ? "region" : null;
    if (tag === "form") return named(element) ? "form" : null;
    return null;
  };
  const roleOf = (element) => norm(element.getAttribute("role")).split(" ")[0] || implicit(element);
  const shown = (element) => element.checkVisibility({ checkVisibilityCSS: true });
  const hidden = (element) => !shown(element) || element.closest("[inert], [aria-hidden='true']") !== null;
  const content = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return node.textContent;
    if (node.nodeType !== Node.ELEMENT_NODE || node.getAttribute("aria-hidden") === "true" || !shown(node)) return "";
    if (["style", "script", "template"].includes(node.localName)) return "";
    const label = norm(node.getAttribute("aria-label"));
    if (label) return " " + label + " ";
    if (node.localName === "img") return " " + norm(node.getAttribute("alt")) + " ";
    return [...node.childNodes].map(content).join(" ");
  };
  const nameOf = (element) => {
    const labelledby = norm(element.getAttribute("aria-labelledby"));
    if (labelledby) {
      return norm(labelledby.split(" ").map((id) => element.ownerDocument.getElementById(id)).filter(Boolean).map(content).join(" "));
    }
    const label = norm(element.getAttribute("aria-label"));
    if (label) return label;
    if (["input", "textarea", "select"].includes(element.localName)) {
      const labels = norm([...(element.labels ?? [])].map(content).join(" "));
      if (labels) return labels;
    }
    const role = roleOf(element);
    if (role !== null && FROM_CONTENT.has(role)) {
      const text = norm(content(element));
      if (text) return text;
    }
    if (element.localName === "img") return norm(element.getAttribute("alt"));
    return norm(element.getAttribute("title") ?? element.getAttribute("placeholder"));
  };
  const documents = (root) => [root, ...[...root.querySelectorAll("iframe")].flatMap((frame) => frame.contentDocument ? documents(frame.contentDocument) : [])];
  const matches = (wanted, actual, exact) => exact === false ? actual.includes(wanted) : actual === wanted;
  const find = (target) => {
    const scope = target.within ? find(target.within) : null;
    if (scope !== null && scope.length === 0) return [];
    const all = documents(document).flatMap((doc) => [...doc.querySelectorAll("*")]);
    const inside = (element) => scope === null || scope.some((parent) => parent.contains(element));
    let found;
    if ("role" in target) {
      found = all.filter((element) => roleOf(element) === target.role && !hidden(element) && inside(element)
        && matches(target.name, nameOf(element), target.exact)
        && (target.selected === undefined || (element.getAttribute("aria-selected") === "true") === target.selected)
        && (target.expanded === undefined || (element.getAttribute("aria-expanded") === "true") === target.expanded));
    } else if ("flex" in target) {
      const name = "flexlayout__" + target.flex;
      found = all.filter((element) => element.classList.contains(name) && !hidden(element) && inside(element)
        && (target.text === undefined || norm(element.innerText) === target.text)
        && (target.selected === undefined || element.classList.contains(name + "--selected") === target.selected));
    } else {
      const fits = (element) => norm(element.textContent).includes(target.text) && matches(target.text, norm(element.innerText), target.exact);
      const fitting = all.filter((element) => !["script", "style", "template", "head", "html", "body"].includes(element.localName) && fits(element));
      found = fitting.filter((element) => !hidden(element) && inside(element) && ![...element.children].some((child) => fits(child)));
    }
    if (target.near && found.length > 1) {
      const anchors = find(target.near);
      const distance = (element) => Math.min(...anchors.map((anchor) => {
        const up = new Map();
        let steps = 0;
        for (let node = element; node; node = node.parentElement) up.set(node, steps++);
        steps = 0;
        for (let node = anchor; node; node = node.parentElement, steps++) if (up.has(node)) return up.get(node) + steps;
        return Infinity;
      }));
      const scored = found.map((element) => [element, distance(element)]);
      const best = Math.min(...scored.map(([, score]) => score));
      found = scored.filter(([, score]) => score === best).map(([element]) => element);
    }
    return found;
  };
  const describe = (element) => {
    const role = roleOf(element);
    return "<" + element.localName + (role ? " role=" + role : "") + "> " + JSON.stringify(nameOf(element) || norm(element.innerText).slice(0, 60));
  };
  return { find, describe };
}`;

const quote = (value: unknown): string => JSON.stringify(value);

const show = (target: Target): string => {
  const own =
    "role" in target
      ? `${target.role} ${quote(target.name)}${target.exact === false ? " (contains)" : ""}${target.selected === undefined ? "" : target.selected ? " selected" : " not selected"}${target.expanded === undefined ? "" : target.expanded ? " expanded" : " collapsed"}`
      : "flex" in target
        ? `flexlayout__${target.flex}${target.text === undefined ? "" : ` ${quote(target.text)}`}${target.selected === undefined ? "" : target.selected ? " selected" : " not selected"}`
        : `text ${quote(target.text)}${target.exact === false ? " (contains)" : ""}`;
  const near = target.near === undefined ? own : `${own} nearest ${show(target.near)}`;
  return target.within === undefined ? near : `${near} in ${show(target.within)}`;
};

const Count = z.strictObject({ count: z.number(), seen: z.array(z.string()) });
const Aimed = z.union([z.strictObject({ x: z.number(), y: z.number() }), z.strictObject({ error: z.string() })]);
const Shot = z.looseObject({ data: z.string() });
const Settled = z.strictObject({ fonts: z.boolean(), animating: z.number(), mutedMs: z.number() });

const counting = (target: Target): string => `(() => {
  const { find, describe } = (${LOCATE})();
  const found = find(${quote(target)});
  return { count: found.length, seen: found.slice(0, 5).map(describe) };
})()`;

const aiming = (target: Target): string => `(() => {
  const { find, describe } = (${LOCATE})();
  const found = find(${quote(target)});
  if (found.length !== 1) {
    return { error: found.length + " elements match " + ${quote(show(target))} + (found.length ? ": " + found.slice(0, 5).map(describe).join(", ") : "") };
  }
  const element = found[0];
  if (element.ownerDocument !== document) return { error: "the element is inside a frame" };
  element.scrollIntoView({ block: "center", inline: "center" });
  const box = element.getBoundingClientRect();
  const left = Math.max(box.left, 0);
  const right = Math.min(box.right, innerWidth - 1);
  const top = Math.max(box.top, 0);
  const bottom = Math.min(box.bottom, innerHeight - 1);
  const points = [[(left + right) / 2, (top + bottom) / 2]];
  for (const fy of [0.5, 0.25, 0.75]) for (const fx of [0.1, 0.25, 0.4, 0.6, 0.75, 0.9]) points.push([left + (right - left) * fx, top + (bottom - top) * fy]);
  const covers = [];
  for (const [x, y] of points) {
    const hit = document.elementFromPoint(x, y);
    if (hit !== null && (hit === element || element.contains(hit))) return { x, y };
    covers.push(hit === null ? "nothing" : describe(hit));
  }
  return { error: describe(element) + " is covered everywhere, by " + [...new Set(covers)].join(", ") };
})()`;

const revealing = (target: Target): string => `(() => {
  const { find } = (${LOCATE})();
  const found = find(${quote(target)});
  found[0]?.scrollIntoView({ block: "start", inline: "nearest" });
  return found.length > 0;
})()`;

const SETTLING = `(async () => {
  if (window.__lookMutatedAt === undefined) {
    window.__lookMutatedAt = performance.now();
    new MutationObserver(() => { window.__lookMutatedAt = performance.now(); })
      .observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  }
  await document.fonts.ready;
  const animating = document.getAnimations().filter((animation) =>
    animation.playState === "running" && animation.effect?.getComputedTiming().iterations !== Infinity).length;
  await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  return { fonts: document.fonts.status === "loaded", animating, mutedMs: performance.now() - window.__lookMutatedAt };
})()`;

const CONNECTED_TEXT = "和 Desk 连着";
const CONNECTED = `[...document.querySelectorAll('[role="status"]')].some((element) => element.textContent.includes("${CONNECTED_TEXT}"))`;

export interface Drive {
  readonly driver: Driver;
  readonly trail: () => readonly string[];
  readonly failure: (error: unknown) => Failure;
  readonly screenshot: (file: string) => Promise<void>;
}

export const drive = (page: Page, base: string, narrow: boolean): Drive => {
  const trail: string[] = [];

  const step = async (action: string, work: () => Promise<void>): Promise<void> => {
    const index = trail.push(action) - 1;
    const before = page.dialogs().length;
    try {
      await work();
    } finally {
      const accepted = page.dialogs().slice(before);
      if (accepted.length > 0) {
        trail[index] = `${action}, accepting ${accepted.join(", ")}`;
      }
    }
  };

  const count = (target: Target) => page.evaluate(counting(target), Count);

  const waitSeen = async (target: Target): Promise<void> => {
    const deadline = Date.now() + WAIT_MS;
    for (;;) {
      const { count: found } = await count(target);
      if (found > 0) {
        return;
      }
      if (Date.now() > deadline) {
        throw new Error(`nothing matches ${show(target)} within ${WAIT_MS} ms`);
      }
      await delay(100);
    }
  };

  const press = async (target: Target): Promise<void> => {
    await waitSeen(target);
    const aimed = await page.evaluate(aiming(target), Aimed);
    if ("error" in aimed) {
      throw new Error(aimed.error);
    }
    const { x, y } = aimed;
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
    await delay(50);
  };

  const settle = async (): Promise<void> => {
    const deadline = Date.now() + WAIT_MS;
    let last = "";
    for (;;) {
      const state = await page.evaluate(SETTLING, Settled);
      const network = page.networkQuietMs();
      if (state.fonts && state.animating === 0 && state.mutedMs >= QUIET_MS && network >= QUIET_MS) {
        return;
      }
      last = `fonts ${state.fonts ? "loaded" : "loading"}, ${state.animating} finite animation(s) running, DOM quiet ${Math.round(state.mutedMs)} ms, network quiet ${network} ms`;
      if (Date.now() > deadline) {
        throw new Error(`the page did not settle within ${WAIT_MS} ms: ${last}`);
      }
      await delay(100);
    }
  };

  const panel = (screen: Screen, expanded: boolean): Target => ({
    role: "button",
    name: `${expanded ? "收起" : "展开"}${screen === "left" ? "左" : "右"}侧面板`,
  });

  const driver: Driver = Object.freeze({
    open: (hash: string) =>
      step(`open ${quote(hash === "" ? "/" : hash)}`, async () => {
        await page.navigate(`${base}${hash}`);
      }),
    ready: () =>
      step(`wait for a status saying ${quote(CONNECTED_TEXT)}`, async () => {
        const deadline = Date.now() + WAIT_MS;
        while (!(await page.evaluate(CONNECTED, z.boolean()))) {
          if (Date.now() > deadline) {
            throw new Error(`no role=status element says ${quote(CONNECTED_TEXT)} within ${WAIT_MS} ms`);
          }
          await delay(100);
        }
      }),
    screen: (screen: Screen) =>
      step(`show the ${screen} screen`, async () => {
        if (narrow) {
          await press(panel(screen, false));
          await waitSeen(panel(screen, true));
          await settle();
        }
      }),
    leave: (screen: Screen) =>
      step(`leave the ${screen} screen`, async () => {
        if (narrow) {
          await settle();
          if ((await count(panel(screen, true))).count > 0) {
            await press(panel(screen, true));
          }
          await waitSeen(panel(screen, false));
          await settle();
        }
      }),
    centerTab: (label: string) =>
      step(`center tab ${quote(label)}`, async () => {
        await press({ flex: "tab_button", text: label });
        await waitSeen({ flex: "tab_button", text: label, selected: true });
      }),
    rightTab: (label: string) =>
      step(`right tab ${quote(label)}`, async () => {
        const tablist: Target = { role: "tablist", name: "右栏视图" };
        await press({ role: "tab", name: label, within: tablist });
        await waitSeen({ role: "tab", name: label, selected: true, within: tablist });
      }),
    click: (target: Target) => step(`click ${show(target)}`, () => press(target)),
    see: (target: Target) => step(`see ${show(target)}`, () => waitSeen(target)),
    reveal: (target: Target) =>
      step(`scroll to ${show(target)}`, async () => {
        await waitSeen(target);
        if (!(await page.evaluate(revealing(target), z.boolean()))) {
          throw new Error(`${show(target)} disappeared before scrolling`);
        }
      }),
    settle: () =>
      step("move the pointer off the page and settle", async () => {
        await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: -1, y: -1 });
        await settle();
      }),
  });

  return {
    driver,
    trail: () => [...trail],
    failure: (error: unknown) => ({
      step: trail.length,
      action: trail.at(-1) ?? "open a browser page",
      reason: error instanceof Error ? error.message : String(error),
    }),
    screenshot: async (file: string) => {
      const { data } = Shot.parse(await page.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false }));
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, Buffer.from(data, "base64"));
    },
  };
};
