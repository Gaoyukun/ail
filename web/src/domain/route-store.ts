import type { ReadStore } from "./live.ts";
import { checkViewTarget, formatViewHash, parseViewHash } from "./navigation.ts";
import type { ParsedView } from "./navigation.ts";
import type { Platform } from "./ports.ts";

export interface RouteStore extends ReadStore<ParsedView> {
  readonly navigate: (target: unknown) => void;
  readonly clear: () => void;
}

export const createRouteStore = (platform: Pick<Platform, "hash" | "log">): RouteStore => {
  const listeners = new Set<() => void>();
  let detach: (() => void) | null = null;
  let cached: { readonly hash: string; readonly parsed: ParsedView } | null = null;

  const notify = (): void => {
    for (const listener of listeners) {
      listener();
    }
  };

  const getState = (): ParsedView => {
    const hash = platform.hash.read();
    if (cached?.hash !== hash) {
      const parsed = parseViewHash(hash);
      if (parsed.kind === "invalid") {
        platform.log("warn", "navigation.invalid_target", { hash });
      }
      cached = { hash, parsed };
    }
    return cached.parsed;
  };

  const subscribe = (listener: () => void): (() => void) => {
    listeners.add(listener);
    detach ??= platform.hash.subscribe(notify);
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0 && detach !== null) {
        detach();
        detach = null;
      }
    };
  };

  const navigate = (target: unknown): void => {
    platform.hash.write(formatViewHash(checkViewTarget(target)));
    notify();
  };

  const clear = (): void => {
    platform.hash.write("");
    notify();
  };

  return Object.freeze({ subscribe, getState, navigate, clear });
};
