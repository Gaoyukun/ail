import { clearTimeout as cancel, setTimeout as schedule } from "node:timers";
import { setTimeout as delay } from "node:timers/promises";

export const within = <T>(promise: Promise<T>, ms: number, what: string): Promise<T> => {
  const { promise: limited, resolve, reject } = Promise.withResolvers<T>();
  const timer = schedule(() => reject(new Error(`${what} did not happen within ${ms} ms`)), ms);
  promise.then(
    (value) => {
      cancel(timer);
      resolve(value);
    },
    (error: unknown) => {
      cancel(timer);
      reject(error instanceof Error ? error : new Error(String(error)));
    },
  );
  return limited;
};

export const poll = async <T>(what: string, timeoutMs: number, probe: () => Promise<T | null>): Promise<T> => {
  const deadline = Date.now() + timeoutMs;
  let last = "";
  for (;;) {
    try {
      const value = await probe();
      if (value !== null) {
        return value;
      }
    } catch (error) {
      last = `: ${error instanceof Error ? error.message : JSON.stringify(error)}`;
    }
    if (Date.now() > deadline) {
      throw new Error(`${what} did not happen within ${timeoutMs} ms${last}`);
    }
    await delay(100);
  }
};
