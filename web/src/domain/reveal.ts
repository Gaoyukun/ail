import { createStore } from "zustand/vanilla";
import type { ReadStore } from "./live.ts";
import type { TimersPort } from "./ports.ts";

export const REVEAL_HORIZON_MS = 150;

export interface RevealSource {
  readonly id: number;
  readonly text: string;
}

export type Revealed = Readonly<Record<number, number>>;

export type RevealTimers = Pick<TimersPort, "now" | "frame">;

const graphemeEnd = (segmenter: Intl.Segmenter, text: string, index: number): number => {
  if (index >= text.length) {
    return text.length;
  }
  const segment = segmenter.segment(text).containing(index);
  return segment === undefined || segment.index === index ? index : segment.index + segment.segment.length;
};

export const revealStep = (backlog: number, elapsedMs: number): number =>
  backlog <= 0 ? 0 : Math.max(1, Math.ceil((backlog * Math.min(elapsedMs, REVEAL_HORIZON_MS)) / REVEAL_HORIZON_MS));

const sameRevealed = (a: Revealed, b: Revealed): boolean => {
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((key) => a[Number(key)] === b[Number(key)]);
};

export const createTextReveal = (source: ReadStore<readonly RevealSource[]>, timers: RevealTimers): ReadStore<Revealed> => {
  const segmenter = new Intl.Segmenter(undefined, { granularity: "grapheme" });
  const store = createStore<Revealed>(() => ({}));
  const listeners = new Set<() => void>();
  let lastFrame = 0;
  let cancelFrame: (() => void) | null = null;
  let offSource: (() => void) | null = null;

  const put = (next: Revealed): void => {
    if (!sameRevealed(next, store.getState())) {
      store.setState(next, true);
    }
  };

  const behind = (shown: Revealed): boolean => source.getState().some((segment) => (shown[segment.id] ?? segment.text.length) < segment.text.length);

  const schedule = (): void => {
    if (cancelFrame === null) {
      cancelFrame = timers.frame(tick);
    }
  };

  const tick = (): void => {
    cancelFrame = null;
    const now = timers.now();
    const elapsed = now - lastFrame;
    lastFrame = now;
    const shown = store.getState();
    const next: Record<number, number> = {};
    for (const segment of source.getState()) {
      const at = Math.min(shown[segment.id] ?? segment.text.length, segment.text.length);
      next[segment.id] = graphemeEnd(segmenter, segment.text, at + revealStep(segment.text.length - at, elapsed));
    }
    put(next);
    if (behind(next)) {
      schedule();
    }
  };

  const sync = (): void => {
    const shown = store.getState();
    const next: Record<number, number> = {};
    for (const segment of source.getState()) {
      next[segment.id] = Math.min(shown[segment.id] ?? segment.text.length, segment.text.length);
    }
    put(next);
    if (behind(next) && cancelFrame === null) {
      lastFrame = timers.now();
      schedule();
    }
  };

  const detach = (): void => {
    offSource?.();
    offSource = null;
    cancelFrame?.();
    cancelFrame = null;
    put({});
  };

  return Object.freeze({
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      const offStore = store.subscribe(listener);
      if (offSource === null) {
        offSource = source.subscribe(sync);
        sync();
      }
      return () => {
        offStore();
        listeners.delete(listener);
        if (listeners.size === 0) {
          detach();
        }
      };
    },
    getState: store.getState,
  });
};
