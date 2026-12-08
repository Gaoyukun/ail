import type { TimerHandle, TimersPort } from "../../src/domain/ports.ts";

interface Timer {
  readonly id: TimerHandle;
  readonly callback: () => void;
  readonly every: number | null;
  at: number;
}

export interface ManualClock extends TimersPort {
  readonly advance: (ms: number) => void;
  readonly advanceTo: (at: number) => void;
  readonly pending: () => number;
  readonly runFrames: () => void;
}

export const createManualClock = (start: number): ManualClock => {
  let now = start;
  let nextId = 1;
  const timers = new Map<TimerHandle, Timer>();
  const frames = new Map<number, () => void>();

  const schedule = (callback: () => void, ms: number, every: number | null): TimerHandle => {
    const id = nextId;
    nextId += 1;
    timers.set(id, { id, callback, every, at: now + Math.max(0, ms) });
    return id;
  };

  const nextDue = (end: number): Timer | undefined =>
    [...timers.values()].filter((timer) => timer.at <= end).sort((a, b) => a.at - b.at || a.id - b.id)[0];

  const advanceTo = (end: number): void => {
    if (end < now) {
      throw new Error(`the manual clock cannot go back from ${now} to ${end}`);
    }
    for (let due = nextDue(end); due !== undefined; due = nextDue(end)) {
      now = due.at;
      if (due.every === null) {
        timers.delete(due.id);
      } else {
        due.at += Math.max(1, due.every);
      }
      due.callback();
    }
    now = end;
  };

  const runFrames = (): void => {
    const due = [...frames.values()];
    frames.clear();
    for (const callback of due) {
      callback();
    }
  };

  return Object.freeze({
    now: () => now,
    setTimeout: (callback: () => void, ms: number) => schedule(callback, ms, null),
    clearTimeout: (handle: TimerHandle) => {
      timers.delete(handle);
    },
    setInterval: (callback: () => void, ms: number) => schedule(callback, ms, ms),
    clearInterval: (handle: TimerHandle) => {
      timers.delete(handle);
    },
    frame: (callback: () => void) => {
      const id = nextId;
      nextId += 1;
      frames.set(id, callback);
      return () => {
        frames.delete(id);
      };
    },
    advance: (ms: number) => advanceTo(now + ms),
    advanceTo,
    pending: () => timers.size,
    runFrames,
  });
};
