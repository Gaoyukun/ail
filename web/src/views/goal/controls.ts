import type { GoalDetail, ScopeBudget } from "../../runtime/reads.tsx";
import { latestArchitect } from "../../ui/workflow.ts";
import type { BodyResult } from "../../ui/workflow.ts";

export interface GoalControls {
  readonly terminate: boolean;
  readonly architectReplace: boolean;
  readonly budget: boolean;
}

export const goalControls = (goal: GoalDetail): GoalControls => {
  const open = !goal.explicitly_terminated;
  const architect = latestArchitect(goal);
  return {
    terminate: open && goal.state !== "completed",
    architectReplace: open && goal.kind === "Epic" && architect !== null && architect.closing_state !== "done",
    budget: open && goal.scope_budgets.length > 0,
  };
};

export interface BudgetDraft {
  readonly explore: string;
  readonly execute: string;
}

export interface BudgetBody {
  readonly module_name?: string;
  readonly explore_limit?: number;
  readonly execute_limit?: number;
}

export type BudgetError = "empty" | "integer" | "not_higher";

const LIMIT = /^\d+$/;

const raised = (text: string, current: number): { readonly value: number | null; readonly error: BudgetError | null } => {
  const trimmed = text.trim();
  if (trimmed === "") {
    return { value: null, error: null };
  }
  if (!LIMIT.test(trimmed) || !Number.isSafeInteger(Number(trimmed))) {
    return { value: null, error: "integer" };
  }
  const value = Number(trimmed);
  return value > current ? { value, error: null } : { value: null, error: "not_higher" };
};

export const budgetBody = (scope: ScopeBudget, draft: BudgetDraft): BodyResult<BudgetBody, BudgetError> => {
  const explore = raised(draft.explore, scope.explore.limit);
  const execute = raised(draft.execute, scope.execute.limit);
  const error = explore.error ?? execute.error;
  if (error !== null) {
    return { ok: false, error };
  }
  if (explore.value === null && execute.value === null) {
    return { ok: false, error: "empty" };
  }
  return {
    ok: true,
    body: {
      ...(scope.module_name === null ? {} : { module_name: scope.module_name }),
      ...(explore.value === null ? {} : { explore_limit: explore.value }),
      ...(execute.value === null ? {} : { execute_limit: execute.value }),
    },
  };
};
