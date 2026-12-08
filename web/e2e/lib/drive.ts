import { setTimeout as delay } from "node:timers/promises";
import { z } from "zod";
import type { Instance } from "./instance.ts";
import type { Page } from "./page.ts";
import { poll } from "./time.ts";

export const NARROW = Object.freeze({ width: 390, height: 844, mobile: true });

const Box = z.strictObject({ x: z.number(), y: z.number(), width: z.number(), height: z.number() });

export type Box = z.output<typeof Box>;

const quote = (value: string): string => JSON.stringify(value);

export const boxOf = async (page: Page, selector: string): Promise<Box> => {
  const box = await page.evaluate(
    `(() => {
      const element = document.querySelector(${quote(selector)});
      if (element === null) return null;
      const rect = element.getBoundingClientRect();
      return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
    })()`,
    Box.nullable(),
  );
  if (box === null) {
    throw new Error(`${selector} is not on ${page.url()}`);
  }
  return box;
};

export const attributeOf = (page: Page, selector: string, name: string): Promise<string | null> =>
  page.evaluate(
    `document.querySelector(${quote(selector)})?.getAttribute(${quote(name)}) ?? null`,
    z.string().nullable(),
  );

export const count = (page: Page, selector: string): Promise<number> =>
  page.evaluate(`document.querySelectorAll(${quote(selector)}).length`, z.number());

export const click = async (page: Page, selector: string): Promise<void> => {
  await page.evaluate(
    `(() => {
      const element = document.querySelector(${quote(selector)});
      if (element === null) throw new Error("no element matches " + ${quote(selector)});
      element.click();
      return true;
    })()`,
    z.literal(true),
  );
  await delay(50);
};

export const fill = async (page: Page, selector: string, value: string): Promise<void> => {
  await page.evaluate(
    `(() => {
      const element = document.querySelector(${quote(selector)});
      if (element === null) throw new Error("no element matches " + ${quote(selector)});
      const prototype = element instanceof HTMLSelectElement
        ? HTMLSelectElement.prototype
        : element instanceof HTMLTextAreaElement
          ? HTMLTextAreaElement.prototype
          : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(prototype, "value").set.call(element, ${quote(value)});
      element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
      return true;
    })()`,
    z.literal(true),
  );
  await delay(50);
};

export const setHash = async (page: Page, hash: string): Promise<void> => {
  await page.evaluate(`(() => { location.hash = ${quote(hash)}; return true; })()`, z.literal(true));
  await delay(50);
};

export const altDigit = async (page: Page, digit: number): Promise<void> => {
  if (![1, 2, 3].includes(digit)) {
    throw new Error(`Alt+${digit} is not a region shortcut`);
  }
  for (const type of ["keyDown", "keyUp"]) {
    await page.send("Input.dispatchKeyEvent", {
      type,
      modifiers: 1,
      key: String(digit),
      code: `Digit${digit}`,
      windowsVirtualKeyCode: 48 + digit,
    });
  }
  await delay(50);
};

export const swipe = async (page: Page, selector: string, dx: number): Promise<void> => {
  const box = await boxOf(page, selector);
  const x = Math.round(box.x + box.width / 2);
  const y = Math.round(box.y + Math.min(box.height / 2, 24));
  const point = (offset: number) => [{ x: x + offset, y, id: 1 }];
  await page.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: point(0) });
  await page.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: point(Math.round(dx / 2)) });
  await page.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: point(dx) });
  await page.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await delay(50);
};

export const mouseDrag = async (page: Page, selector: string, dx: number): Promise<void> => {
  const box = await boxOf(page, selector);
  const x = Math.round(box.x + box.width / 2);
  const y = Math.round(box.y + box.height / 2);
  await page.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
  for (const step of [0.25, 0.5, 0.75, 1]) {
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x + Math.round(dx * step), y, button: "left", buttons: 1 });
  }
  await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x + dx, y, button: "left", buttons: 0, clickCount: 1 });
  await delay(100);
};

const fireDrag = (target: string, type: string, at: string): string => `(() => {
  const element = ${target};
  if (element === null || element === undefined) throw new Error("no drag target for ${type}");
  const point = ${at};
  element.dispatchEvent(new DragEvent(${quote(type)}, {
    bubbles: true,
    cancelable: true,
    composed: true,
    dataTransfer: window.__e2eDrag,
    clientX: point.x,
    clientY: point.y,
  }));
  return true;
})()`;

const TAB_BUTTON = ".flexlayout__tab_button, .flexlayout__tab_button_stretch";

export const dragTabToRightEdge = async (page: Page, marker: string, contentExpression: string): Promise<void> => {
  const inside = TAB_BUTTON.split(", ")
    .map((button) => `${button} ${marker}`)
    .join(", ");
  const tab = `document.querySelector(${quote(inside)})?.closest(${quote(TAB_BUTTON)})`;
  const edge = `(() => {
    const rect = (${contentExpression}).getBoundingClientRect();
    return { x: Math.round(rect.right - 6), y: Math.round(rect.top + rect.height / 2) };
  })()`;
  const start = `(() => {
    const rect = ${tab}.getBoundingClientRect();
    return { x: Math.round(rect.x + rect.width / 2), y: Math.round(rect.y + rect.height / 2) };
  })()`;
  const under = `document.elementFromPoint(${edge}.x, ${edge}.y)`;
  await page.evaluate("(() => { window.__e2eDrag = new DataTransfer(); return true; })()", z.literal(true));
  await page.evaluate(fireDrag(tab, "dragstart", start), z.literal(true));
  await delay(100);
  await page.evaluate(fireDrag(under, "dragenter", edge), z.literal(true));
  await page.evaluate(fireDrag(under, "dragover", edge), z.literal(true));
  await delay(100);
  await page.evaluate(fireDrag(under, "dragover", edge), z.literal(true));
  await page.evaluate(fireDrag(under, "drop", edge), z.literal(true));
  await page.evaluate(fireDrag(tab, "dragend", edge), z.literal(true));
  await delay(100);
};

export const captureOpens = (page: Page): Promise<true> =>
  page.evaluate(
    `(() => {
      window.__e2eOpened = [];
      window.open = (url) => {
        window.__e2eOpened.push(String(url));
        return null;
      };
      return true;
    })()`,
    z.literal(true),
  );

export const openedUrls = (page: Page): Promise<string[]> => page.evaluate("window.__e2eOpened ?? []", z.array(z.string()));

export const reduceMotion = async (page: Page, reduce: boolean): Promise<void> => {
  await page.send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-reduced-motion", value: reduce ? "reduce" : "no-preference" }],
  });
  await delay(50);
};

export const press = async (page: Page, key: string, code: string, keyCode: number): Promise<void> => {
  for (const type of ["keyDown", "keyUp"]) {
    await page.send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode: keyCode });
  }
  await delay(50);
};

export const exists = (selector: string): string => `document.querySelector(${quote(selector)})`;

export const hashParam = async (page: Page, name: string): Promise<string | null> =>
  new URLSearchParams((await page.evaluate("location.hash", z.string())).slice(1)).get(name);

const Launched = z.looseObject({ goal_id: z.string(), workflow_ids: z.array(z.string()) });

const GoalBody = z.looseObject({ state: z.string() });

export interface LaunchedGoal {
  readonly goal: string;
  readonly workflow: string;
}

export const launchPlaybook = async (instance: Instance, title: string): Promise<LaunchedGoal> => {
  const answer = await instance.control("POST", "/api/goals", {
    kind: "Playbook",
    project: "main",
    title,
    template: "tools/two-step",
    inputs: {},
  });
  if (answer.status !== 200) {
    throw new Error(`launching tools/two-step answered ${answer.status}: ${answer.text}`);
  }
  const body: unknown = JSON.parse(answer.text);
  const { goal_id, workflow_ids } = Launched.parse(body);
  const [workflow] = workflow_ids;
  if (workflow === undefined) {
    throw new Error(`launching tools/two-step created no workflow: ${answer.text}`);
  }
  return { goal: goal_id, workflow };
};

export const goalEnd = (instance: Instance, goal: string, timeoutMs: number): Promise<string> =>
  poll(`goal ${goal} ending`, timeoutMs, async () => {
    const answer = await instance.control("GET", `/api/goals/${goal}`, undefined);
    const body: unknown = JSON.parse(answer.text);
    const { state } = GoalBody.parse(body);
    return ["completed", "failed", "terminated"].includes(state) ? state : null;
  });

export const styleOf = (page: Page, selector: string, property: string): Promise<string> =>
  page.evaluate(
    `(() => {
      const element = document.querySelector(${quote(selector)});
      if (element === null) throw new Error("no element matches " + ${quote(selector)});
      return getComputedStyle(element).getPropertyValue(${quote(property)});
    })()`,
    z.string(),
  );
