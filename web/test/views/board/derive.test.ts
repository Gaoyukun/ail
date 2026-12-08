import { describe, expect, it } from "vitest";
import type { GoalDetail } from "../../../src/domain/model.ts";
import { ENDED_WINDOW_MS, endedTrees, liveTrees, recentlyArchived } from "../../../src/views/board/derive.ts";
import { goal, session, workflow } from "../goal/fixtures.ts";

const NOW = 1_766_000_000_000;

const none = (): ReadonlySet<string> => new Set<string>();

const detailsOf = (goals: readonly GoalDetail[]): Record<string, GoalDetail> => Object.fromEntries(goals.map((item) => [item.id, item]));

describe("f_9_board_trees", () => {
  it("f_9_board_live_trees_sort_by_the_most_urgent_card_then_newest_goal", () => {
    const calm = goal({ id: "g-calm", created_at: 3, workflows: [workflow("w-calm", { goal_id: "g-calm", state: "running" })] });
    const failing = goal({
      id: "g-failing",
      created_at: 1,
      workflows: [
        workflow("w-b", { goal_id: "g-failing", state: "running", created_at: 2 }),
        workflow("w-a", { goal_id: "g-failing", state: "failed", created_at: 1 }),
        workflow("w-done", { goal_id: "g-failing", state: "done", created_at: 0 }),
      ],
    });
    const talking = goal({
      id: "g-talk",
      created_at: 0,
      workflows: [workflow("w-talk", { goal_id: "g-talk", state: "running", sessions: [session("s", { schedulable: false })] })],
    });
    const newer = goal({ id: "g-newer", created_at: 4, workflows: [workflow("w-newer", { goal_id: "g-newer", state: "running" })] });
    const quiet = goal({ id: "g-quiet", workflows: [workflow("w-old", { goal_id: "g-quiet", state: "done" })] });
    const finished = goal({ id: "g-finished", finished_at: 5, state: "completed", workflows: [workflow("w-x", { state: "running" })] });
    const all = [calm, failing, talking, newer, quiet, finished];
    const trees = liveTrees(all, detailsOf(all), none());
    expect(trees.map((tree) => tree.goal.id)).toEqual(["g-talk", "g-failing", "g-newer", "g-calm"]);
    expect(trees[1]?.cards.map((card) => card.id)).toEqual(["w-a", "w-b"]);
  });

  it("f_9_board_ended_section_holds_recent_finished_runs_of_open_goals_and_recent_archives", () => {
    const open = goal({
      id: "g-open",
      workflows: [
        workflow("w-recent", { state: "done", finished_at: NOW - 1_000 }),
        workflow("w-stale", { state: "terminated", finished_at: NOW - ENDED_WINDOW_MS - 1 }),
        workflow("w-live", { state: "running" }),
      ],
    });
    const closed = goal({ id: "g-closed", state: "completed", finished_at: NOW - 10, workflows: [workflow("w-c", { state: "done", finished_at: NOW - 10 })] });
    const ended = endedTrees([open, closed], detailsOf([open, closed]), NOW);
    expect(ended.map((tree) => [tree.goal.id, tree.cards.map((card) => card.id)])).toEqual([["g-open", ["w-recent"]]]);

    const archivedRecent = goal({ id: "g-a1", state: "completed", finished_at: NOW - 2_000 });
    const archivedNewest = goal({ id: "g-a2", state: "terminated", finished_at: NOW - 1_000 });
    const archivedOld = goal({ id: "g-a3", state: "completed", finished_at: NOW - ENDED_WINDOW_MS - 1 });
    const notArchived = goal({ id: "g-a4", state: "completed", finished_at: NOW - 1_000 });
    const archived = new Set(["g-a1", "g-a2", "g-a3"]);
    expect(recentlyArchived([archivedRecent, archivedNewest, archivedOld, notArchived], archived, NOW).map((item) => item.id)).toEqual([
      "g-a2",
      "g-a1",
    ]);
  });
});
