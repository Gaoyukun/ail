import { z } from "zod";
import { click, fill } from "./drive.ts";
import type { Instance } from "./instance.ts";
import type { Page } from "./page.ts";
import { controlJson } from "./sessions.ts";
import { poll } from "./time.ts";

const EVENT_TIMEOUT_MS = 60_000;

const Event = z.looseObject({ id: z.number(), summary: z.string(), state: z.string(), drop_reason: z.string().nullable() });
const Events = z.looseObject({ items: z.array(Event) });
const RouterSessions = z.looseObject({ items: z.array(z.looseObject({ id: z.string(), schedulable: z.boolean() })) });

export type RouterEvent = z.output<typeof Event>;

export const routerEvent = (instance: Instance, text: string, state: string): Promise<RouterEvent> =>
  poll(`a router event "${text}" ${state}`, EVENT_TIMEOUT_MS, async () => {
    const events = Events.parse(await controlJson(instance, "GET", "/api/events?target=router&limit=50"));
    return events.items.find((event) => event.summary.includes(text) && event.state === state) ?? null;
  });

export const routerSchedulable = (instance: Instance, id: string, wanted: boolean): Promise<string> =>
  poll(`the Router ${id} schedulable = ${wanted}`, EVENT_TIMEOUT_MS, async () => {
    const sessions = RouterSessions.parse(await controlJson(instance, "GET", "/api/sessions?owner=server&limit=1"));
    return sessions.items.some((item) => item.id === id && item.schedulable === wanted) ? id : null;
  });

export const sendFrom = async (page: Page, composer: string, send: string, text: string): Promise<void> => {
  await fill(page, composer, text);
  await click(page, send);
  await page.waitFor(`document.querySelector(${JSON.stringify(composer)}).value === ""`, 10_000);
};
