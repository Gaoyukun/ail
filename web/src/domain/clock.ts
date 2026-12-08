import type { ReadStore } from "./live.ts";
import type { TimerHandle, TimersPort } from "./ports.ts";

export type ClockGranularity = "second" | "minute";

const periods: Readonly<Record<ClockGranularity, number>> = Object.freeze({ second: 1_000, minute: 60_000 });

export const createClock = (timers: TimersPort, granularity: ClockGranularity): ReadStore<number> => {
  const period = periods[granularity];
  const listeners = new Set<() => void>();
  let handle: TimerHandle | null = null;

  const getState = (): number => Math.floor(timers.now() / period) * period;

  const schedule = (): void => {
    handle = timers.setTimeout(() => {
      for (const listener of listeners) {
        listener();
      }
      schedule();
    }, period - (timers.now() % period));
  };

  const subscribe = (listener: () => void): (() => void) => {
    listeners.add(listener);
    if (handle === null) {
      schedule();
    }
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0 && handle !== null) {
        timers.clearTimeout(handle);
        handle = null;
      }
    };
  };

  return Object.freeze({ subscribe, getState });
};
