import type { Goal } from "../../runtime/reads.tsx";

export const LIST_STATES = Object.freeze(["running", "completed", "archived", "all"] as const);

export type ListState = (typeof LIST_STATES)[number];

export const LIST_RANGES = Object.freeze(["7", "30", "90", "all"] as const);

export type ListRange = (typeof LIST_RANGES)[number];

export const LIST_PAGE = 50;

const DAY_MS = 86_400_000;

const inState = (goal: Goal, state: ListState, archived: ReadonlySet<string>): boolean => {
  switch (state) {
    case "running":
      return goal.finished_at === null && !archived.has(goal.id);
    case "completed":
      return goal.finished_at !== null && !archived.has(goal.id);
    case "archived":
      return archived.has(goal.id);
    case "all":
      return true;
  }
};

export const goalRows = (
  goals: readonly Goal[],
  state: ListState,
  range: ListRange,
  archived: ReadonlySet<string>,
  now: number,
): readonly Goal[] =>
  goals.filter((goal) => inState(goal, state, archived) && (range === "all" || goal.created_at >= now - Number(range) * DAY_MS));

export const isListRange = (value: string): value is ListRange => (LIST_RANGES as readonly string[]).includes(value);
