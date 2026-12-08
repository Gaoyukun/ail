import { describe, expect, it } from "vitest";
import { budgetBody, goalControls } from "../../../src/views/goal/controls.ts";
import { goal, scope, workflow } from "./fixtures.ts";

describe("f_9_goal_enable_rules", () => {
  it("f_9_goal_commands_follow_the_goal_state", () => {
    expect(goalControls(goal())).toEqual({ terminate: true, architectReplace: false, budget: false });
    expect(goalControls(goal({ scope_budgets: [scope()] })).budget).toBe(true);
    expect(goalControls(goal({ state: "completed" })).terminate).toBe(false);
    expect(goalControls(goal({ explicitly_terminated: true, state: "terminated", scope_budgets: [scope()] }))).toEqual({
      terminate: false,
      architectReplace: false,
      budget: false,
    });
    const architect = workflow("arch", { role_class: "architect", state: "running" });
    expect(goalControls(goal({ kind: "Epic", workflows: [architect] })).architectReplace).toBe(true);
    expect(
      goalControls(goal({ kind: "Epic", workflows: [{ ...architect, closing_state: "done", state: "done" }] })).architectReplace,
    ).toBe(false);
  });
});

describe("f_9_goal_request_bodies", () => {
  it("f_9_budget_body_only_raises_limits_of_the_chosen_scope", () => {
    const top = scope();
    const module = scope({ scope_id: "scope-api", module_name: "api" });
    expect(budgetBody(top, { explore: "", execute: "" })).toEqual({ ok: false, error: "empty" });
    expect(budgetBody(top, { explore: "2.5", execute: "" })).toEqual({ ok: false, error: "integer" });
    expect(budgetBody(top, { explore: "3", execute: "" })).toEqual({ ok: false, error: "not_higher" });
    expect(budgetBody(top, { explore: "4", execute: "" })).toEqual({ ok: true, body: { explore_limit: 4 } });
    expect(budgetBody(module, { explore: "", execute: " 9 " })).toEqual({
      ok: true,
      body: { module_name: "api", execute_limit: 9 },
    });
  });
});
