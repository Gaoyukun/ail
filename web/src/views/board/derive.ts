import type { Goal, GoalDetail, Workflow } from "../../runtime/reads.tsx";
import { TONE_RANK, cardTone, isFinished } from "../../ui/workflow.ts";

export const ENDED_WINDOW_MS = 3 * 86_400_000;

export interface BoardTree {
  readonly goal: GoalDetail;
  readonly cards: readonly Workflow[];
}

const byCreation = (a: Workflow, b: Workflow): number => a.created_at - b.created_at || a.id.localeCompare(b.id);

const urgency = (cards: readonly Workflow[], running: ReadonlySet<string>): number =>
  Math.min(...cards.map((card) => TONE_RANK[cardTone(card, running)]));

export const unfinishedGoals = (goals: readonly Goal[]): readonly Goal[] => goals.filter((goal) => goal.finished_at === null);

export const liveTrees = (
  goals: readonly Goal[],
  details: Readonly<Record<string, GoalDetail>>,
  running: ReadonlySet<string>,
): readonly BoardTree[] =>
  unfinishedGoals(goals)
    .flatMap((goal): BoardTree[] => {
      const detail = details[goal.id];
      const cards = detail === undefined ? [] : detail.workflows.filter((workflow) => !isFinished(workflow.state)).sort(byCreation);
      return detail === undefined || cards.length === 0 ? [] : [{ goal: detail, cards }];
    })
    .map((tree) => ({ tree, rank: urgency(tree.cards, running) }))
    .sort((a, b) => a.rank - b.rank || b.tree.goal.created_at - a.tree.goal.created_at || a.tree.goal.id.localeCompare(b.tree.goal.id))
    .map(({ tree }) => tree);

const recent = (finishedAt: number | null, now: number): boolean => finishedAt !== null && now - finishedAt <= ENDED_WINDOW_MS;

export const endedTrees = (
  goals: readonly Goal[],
  details: Readonly<Record<string, GoalDetail>>,
  now: number,
): readonly BoardTree[] =>
  unfinishedGoals(goals).flatMap((goal): BoardTree[] => {
    const detail = details[goal.id];
    const cards =
      detail === undefined
        ? []
        : detail.workflows.filter((workflow) => isFinished(workflow.state) && recent(workflow.finished_at, now)).sort(byCreation);
    return detail === undefined || cards.length === 0 ? [] : [{ goal: detail, cards }];
  });

export const recentlyArchived = (goals: readonly Goal[], archived: ReadonlySet<string>, now: number): readonly Goal[] =>
  goals
    .filter((goal) => archived.has(goal.id) && recent(goal.finished_at, now))
    .sort((a, b) => (b.finished_at ?? 0) - (a.finished_at ?? 0) || a.id.localeCompare(b.id));

export const allCards = (goal: GoalDetail): readonly Workflow[] => [...goal.workflows].sort(byCreation);
