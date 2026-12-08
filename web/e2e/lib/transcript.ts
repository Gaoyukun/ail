import { z } from "zod";
import type { Instance } from "./instance.ts";
import type { Page } from "./page.ts";
import { controlJson, startUserSession, waitForTurn } from "./sessions.ts";
import { poll } from "./time.ts";

const BATCH = 16;
const BUILD_TIMEOUT_MS = 300_000;

const Blocks = z.looseObject({ items: z.array(z.looseObject({ seq: z.number() })) });

const post = (instance: Instance, sessionId: string, text: string): Promise<unknown> =>
  controlJson(instance, "POST", `/api/sessions/${sessionId}/messages`, { text });

export const streamPlan = (label: string): readonly unknown[] => [
  { agent_message_chunk: `${label} streaming part one. ` },
  { after_ms: 1500, agent_message_chunk: `${label} streaming part two.` },
  { after_ms: 3000, end: "end_turn" },
];

export const streamSteps = (label: string): string => JSON.stringify(streamPlan(label));

export const longSession = async (instance: Instance, messages: number): Promise<{ readonly id: string; readonly lastSeq: number }> => {
  const id = await startUserSession(instance, ["workspace_read"]);
  await post(instance, id, JSON.stringify([{ on_cancel: { end: "cancelled" } }]));
  const hold = await waitForTurn(instance, id, "holding its first turn open", (turn) => turn.ended_at === null);
  await post(instance, id, JSON.stringify([{ end: "end_turn" }]));
  for (let start = 1; start < messages; start += BATCH) {
    const batch = Array.from({ length: Math.min(BATCH, messages - start) }, (_, offset) => `message ${start + offset}`);
    await Promise.all(batch.map((text) => post(instance, id, text)));
  }
  await controlJson(instance, "POST", `/api/sessions/${id}/cancel`);
  await waitForTurn(instance, id, "delivering the queued messages", (turn) => turn.seq > hold.seq && turn.ended_at !== null);
  const lastSeq = await poll(`session ${id} holding ${messages} blocks`, BUILD_TIMEOUT_MS, async () => {
    const tail = Blocks.parse(await controlJson(instance, "GET", `/api/sessions/${id}/blocks?tail=true&limit=1`));
    const seq = tail.items[0]?.seq ?? 0;
    return seq >= messages ? seq : null;
  });
  return { id, lastSeq };
};

const scroller = (sessionId: string): string => `document.querySelector('[data-chat="${sessionId}"] [role=log]')`;

const FRAMES = "new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))";

const Metrics = z.strictObject({
  distance: z.number(),
  pinned: z.boolean(),
  rows: z.number(),
  blocks: z.number(),
  lastSeq: z.number(),
  scrollTop: z.number(),
});

export type Metrics = z.output<typeof Metrics>;

export const metricsOf = (page: Page, sessionId: string): Promise<Metrics> =>
  page.evaluate(
    `(async () => {
      await ${FRAMES};
      const log = ${scroller(sessionId)};
      if (log === null) throw new Error("no transcript for ${sessionId}");
      const seqs = [...log.querySelectorAll("article[data-seq]")].map((element) => Number(element.getAttribute("data-seq")));
      return {
        distance: Math.abs(log.scrollHeight - log.clientHeight - log.scrollTop),
        pinned: log.getAttribute("data-pinned") === "true",
        rows: log.querySelectorAll("[data-index]").length,
        blocks: seqs.length,
        lastSeq: Math.max(0, ...seqs),
        scrollTop: log.scrollTop,
      };
    })()`,
    Metrics,
  );

const Stream = z.strictObject({ samples: z.array(z.number()), sawDelta: z.boolean() });

export const streamDistances = (page: Page, sessionId: string, timeoutMs: number): Promise<z.output<typeof Stream>> =>
  page.evaluate(
    `(async () => {
      const log = ${scroller(sessionId)};
      const distance = () => Math.abs(log.scrollHeight - log.clientHeight - log.scrollTop);
      const deadline = Date.now() + ${timeoutMs};
      const samples = [];
      let sawDelta = false;
      const observer = new ResizeObserver(() => {
        if (log.querySelector("[data-delta]") !== null) {
          samples.push(distance());
        }
      });
      observer.observe(log.firstElementChild);
      while (Date.now() < deadline) {
        await new Promise((resolve) => requestAnimationFrame(resolve));
        const delta = log.querySelector("[data-delta]") !== null;
        if (delta) {
          sawDelta = true;
        } else if (sawDelta) {
          break;
        }
      }
      await ${FRAMES};
      observer.disconnect();
      samples.push(distance());
      return { samples, sawDelta };
    })()`,
    Stream,
  );

const Anchor = z.strictObject({ seq: z.string(), offset: z.number(), scrollTop: z.number() });

export const scrollUp = (page: Page, sessionId: string, px: number): Promise<z.output<typeof Anchor>> =>
  page.evaluate(
    `(async () => {
      const log = ${scroller(sessionId)};
      log.dispatchEvent(new WheelEvent("wheel", { deltaY: -${px}, bubbles: true }));
      log.scrollTop = Math.max(0, log.scrollTop - ${px});
      await ${FRAMES};
      const top = log.getBoundingClientRect().top;
      const cards = [...log.querySelectorAll("article[data-seq]")];
      const anchor = cards.find((element) => element.getBoundingClientRect().top >= top) ?? cards[0];
      if (anchor === undefined) throw new Error("no block is mounted after scrolling up");
      return { seq: anchor.getAttribute("data-seq"), offset: anchor.getBoundingClientRect().top - top, scrollTop: log.scrollTop };
    })()`,
    Anchor,
  );

export const anchorOffset = (page: Page, sessionId: string, seq: string): Promise<number | null> =>
  page.evaluate(
    `(async () => {
      await ${FRAMES};
      const log = ${scroller(sessionId)};
      const element = log.querySelector('article[data-seq="${seq}"]');
      return element === null ? null : element.getBoundingClientRect().top - log.getBoundingClientRect().top;
    })()`,
    z.number().nullable(),
  );

export const watchAnchor = (page: Page, sessionId: string, seq: string): Promise<true> =>
  page.evaluate(
    `(() => {
      const log = ${scroller(sessionId)};
      const offset = () => {
        const element = log.querySelector('article[data-seq="${seq}"]');
        return element === null ? null : element.getBoundingClientRect().top - log.getBoundingClientRect().top;
      };
      const before = offset();
      if (before === null) throw new Error("anchor ${seq} is not mounted");
      const watch = { jumps: [], drifts: [], height: log.scrollHeight, top: log.scrollTop, running: true };
      const frame = () => {
        if (!watch.running) return;
        const now = offset();
        watch.jumps.push(now === null ? -1 : Math.abs(now - before));
        watch.drifts.push(Math.abs(log.scrollTop - watch.top));
        requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
      window.__anchorWatch = watch;
      return true;
    })()`,
    z.literal(true),
  );

const Watch = z.strictObject({
  frames: z.number(),
  maxJumpPx: z.number(),
  missingFrames: z.number(),
  maxDriftPx: z.number(),
  grewPx: z.number(),
});

export type Watch = z.output<typeof Watch>;

export const stopWatch = (page: Page, sessionId: string): Promise<Watch> =>
  page.evaluate(
    `(async () => {
      await ${FRAMES};
      const watch = window.__anchorWatch;
      if (watch === undefined) throw new Error("no anchor watch is running");
      watch.running = false;
      delete window.__anchorWatch;
      const log = ${scroller(sessionId)};
      const seen = watch.jumps.filter((jump) => jump >= 0);
      return {
        frames: watch.jumps.length,
        maxJumpPx: Math.max(0, ...seen),
        missingFrames: watch.jumps.length - seen.length,
        maxDriftPx: Math.max(0, ...watch.drifts),
        grewPx: log.scrollHeight - watch.height,
      };
    })()`,
    Watch,
  );

const Round = z.strictObject({
  seq: z.string(),
  errorPx: z.number(),
  maxJumpPx: z.number(),
  missingFrames: z.number(),
  grewPx: z.number(),
});

export type Round = z.output<typeof Round>;

export const pagingRounds = (page: Page, sessionId: string, rounds: number): Promise<readonly Round[]> =>
  page.evaluate(
    `(async () => {
      const log = ${scroller(sessionId)};
      const button = () => log.closest("[data-session-id]").querySelector("[data-load-older]");
      const results = [];
      for (let round = 0; round < ${rounds}; round += 1) {
        log.dispatchEvent(new WheelEvent("wheel", { deltaY: -100, bubbles: true }));
        log.scrollTop = 600;
        await ${FRAMES};
        const top = log.getBoundingClientRect().top;
        const cards = [...log.querySelectorAll("article[data-seq]")];
        const anchor = cards.find((element) => element.getBoundingClientRect().top >= top);
        if (anchor === undefined) throw new Error("no block is mounted at the top of the viewport");
        const seq = anchor.getAttribute("data-seq");
        const before = anchor.getBoundingClientRect().top - top;
        const height = log.scrollHeight;
        const jumps = [];
        let tracking = true;
        const track = () => {
          const element = log.querySelector('article[data-seq="' + seq + '"]');
          jumps.push(element === null ? -1 : Math.abs(element.getBoundingClientRect().top - log.getBoundingClientRect().top - before));
          if (tracking) requestAnimationFrame(track);
        };
        requestAnimationFrame(track);
        const more = button();
        if (more === null || more.disabled) throw new Error("the transcript offers no older page to load");
        more.click();
        const deadline = Date.now() + 15000;
        while (log.scrollHeight === height) {
          if (Date.now() > deadline) throw new Error("the older page did not arrive");
          await new Promise((resolve) => setTimeout(resolve, 20));
        }
        await ${FRAMES};
        await ${FRAMES};
        tracking = false;
        const element = log.querySelector('article[data-seq="' + seq + '"]');
        const after = element === null ? null : element.getBoundingClientRect().top - top;
        results.push({
          seq,
          errorPx: after === null ? 9999 : Math.abs(after - before),
          maxJumpPx: Math.max(0, ...jumps.filter((jump) => jump >= 0)),
          missingFrames: jumps.filter((jump) => jump < 0).length,
          grewPx: log.scrollHeight - height,
        });
      }
      return results;
    })()`,
    z.array(Round),
  );
