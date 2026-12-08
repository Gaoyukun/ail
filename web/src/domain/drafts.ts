import { z } from "zod";
import { createStore } from "zustand/vanilla";
import { ContractError, issuesOf } from "./errors.ts";
import type { ReadStore } from "./live.ts";
import type { Platform } from "./ports.ts";

export const DRAFTS_KEY = "ail.drafts.v1";
export const DRAFTS_LIMIT = 200;

const DraftTarget = z.union([
  z.literal("router"),
  z.string().regex(/^session:.+$/),
  z.string().regex(/^workflow:.+$/),
  z.string().regex(/^report:.+:[1-9]\d*$/),
]);

const DraftEntry = z.strictObject({ target: DraftTarget, text: z.string().min(1), updated_at: z.number().int() });

const DraftsFile = z.strictObject({ entries: z.array(DraftEntry).max(DRAFTS_LIMIT) });

export type DraftTarget = z.output<typeof DraftTarget>;
export type DraftEntry = z.output<typeof DraftEntry>;

export interface DraftsState {
  readonly entries: readonly DraftEntry[];
}

export interface Drafts {
  readonly store: ReadStore<DraftsState>;
  readonly text: (target: DraftTarget) => string;
  readonly set: (target: DraftTarget, text: string) => void;
  readonly remove: (target: DraftTarget) => void;
}

const load = (platform: Pick<Platform, "storage" | "log">): readonly DraftEntry[] => {
  const stored = platform.storage.get(DRAFTS_KEY);
  if (stored === null) {
    return [];
  }
  const fail = (issues: ContractError["issues"]): ContractError => {
    const error = new ContractError(`local storage ${DRAFTS_KEY}`, issues);
    platform.log("error", "drafts.contract_violation", { key: DRAFTS_KEY, issues });
    return error;
  };
  let raw: unknown;
  try {
    raw = JSON.parse(stored);
  } catch (error) {
    throw fail([{ path: "", message: `not JSON: ${String(error)}` }]);
  }
  const parsed = DraftsFile.safeParse(raw);
  if (!parsed.success) {
    throw fail(issuesOf(parsed.error));
  }
  return parsed.data.entries;
};

export const createDrafts = (platform: Pick<Platform, "storage" | "timers" | "log">): Drafts => {
  const store = createStore<DraftsState>(() => ({ entries: load(platform) }));

  const commit = (entries: readonly DraftEntry[]): void => {
    if (entries.length === 0) {
      platform.storage.remove(DRAFTS_KEY);
    } else {
      platform.storage.set(DRAFTS_KEY, JSON.stringify({ entries }));
    }
    store.setState({ entries });
  };

  const remove = (target: DraftTarget): void => {
    const entries = store.getState().entries;
    if (entries.some((entry) => entry.target === target)) {
      commit(entries.filter((entry) => entry.target !== target));
    }
  };

  const set = (target: DraftTarget, text: string): void => {
    DraftTarget.parse(target);
    if (text === "") {
      remove(target);
      return;
    }
    const others = store.getState().entries.filter((entry) => entry.target !== target);
    const kept = others.slice(Math.max(0, others.length - (DRAFTS_LIMIT - 1)));
    commit([...kept, { target, text, updated_at: platform.timers.now() }]);
  };

  const text = (target: DraftTarget): string => store.getState().entries.find((entry) => entry.target === target)?.text ?? "";

  return Object.freeze({ store, text, set, remove });
};
