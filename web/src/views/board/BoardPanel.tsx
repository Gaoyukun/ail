import { useWorld } from "@ail/ui-sdk";
import type { Goal, GoalDetail, Job, WorldSnapshot } from "@ail/ui-sdk";
import { useCallback, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import { useDeskState, useRuntime, useWorkspace } from "../../runtime/react.tsx";
import { ArchivedGoalsPreference, useWorldFailure } from "../../runtime/reads.tsx";
import type { Workflow } from "../../runtime/reads.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { mountRef, useClock, useNavigation } from "../../ui/primitives.ts";
import { pendingArchive, runningJobSessions } from "../../ui/tone.ts";
import { WorkflowCard } from "../../ui/WorkflowCard.tsx";
import { fill } from "../../ui/workflow-words.ts";
import { ArchiveButton, useArchivedIds } from "../../ui/ArchiveButton.tsx";
import styles from "./board.module.css";
import { allCards, endedTrees, liveTrees, recentlyArchived, unfinishedGoals } from "./derive.ts";
import { BOARD_WORDS } from "./words.ts";

const selectGoals = (world: WorldSnapshot): readonly Goal[] => world.goals;

const selectDetails = (world: WorldSnapshot): Readonly<Record<string, GoalDetail>> => world.goalDetails;

const selectJobs = (world: WorldSnapshot): readonly Job[] => world.jobs;

const NO_IDS: readonly string[] = Object.freeze([]);

type Stow = "archive" | "unarchive" | null;

interface TreeProps {
  readonly tabId: string;
  readonly goal: GoalDetail;
  readonly cards: readonly Workflow[];
  readonly stow: Stow;
}

const Tree = ({ tabId, goal, cards, stow }: TreeProps) => {
  const { t } = useWords(BOARD_WORDS);
  const navigate = useNavigation();
  return (
    <article className={styles.tree} aria-label={fill(t("board.tree"), { title: goal.title })} data-board-tree={goal.id}>
      <header className={styles.treeHead}>
        <button type="button" className={styles.treeTitle} title={t("board.open_goal")} onClick={() => navigate({ view: "goal", goal_id: goal.id })}>
          {goal.title}
        </button>
        <span className={styles.muted}>{fill(t("board.runs"), { n: String(cards.length) })}</span>
        {stow === null ? null : (
          <ControlOnly>
            <ArchiveButton goalId={goal.id} archived={stow === "unarchive"} className={styles.archive} />
          </ControlOnly>
        )}
      </header>
      <ul className={styles.runs}>
        {cards.map((workflow) => (
          <li key={workflow.id}>
            <WorkflowCard tabId={tabId} goal={goal} workflow={workflow} variant="board" />
          </li>
        ))}
      </ul>
    </article>
  );
};

const FocusedTree = ({ tabId, goal, stow }: { readonly tabId: string; readonly goal: Goal; readonly stow: Stow }) => {
  const { t } = useWords(BOARD_WORDS);
  const { world } = useRuntime();
  const goalId = goal.id;
  const ref = useCallback(
    mountRef<HTMLDivElement>(() => world.focusGoal(goalId)),
    [world, goalId],
  );
  const detail = useWorld((snapshot) => snapshot.goalDetails[goalId] ?? null);
  const failure = useWorldFailure(`goal:${goalId}`);
  return (
    <div ref={ref} className={styles.focused} data-focus-goal={goalId}>
      {detail !== null ? (
        <Tree tabId={tabId} goal={detail} cards={allCards(detail)} stow={stow} />
      ) : failure === null ? (
        <p role="status" className={styles.muted}>
          {goal.title} · {t("board.loading")}
        </p>
      ) : (
        <ErrorAlert error={failure} />
      )}
    </div>
  );
};

const Section = ({
  name,
  title,
  count,
  children,
}: {
  readonly name: string;
  readonly title: string;
  readonly count: number;
  readonly children: ReactNode;
}) => {
  const [open, setOpen] = useState(false);
  return (
    <details className={styles.group} data-board-section={name} onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary>
        <h3>{title}</h3>
        <span className={styles.count}>{count}</span>
      </summary>
      {open ? <div className={styles.groupBody}>{children}</div> : null}
    </details>
  );
};

const ArchiveSection = ({ tabId }: ScopeProps) => {
  const { t } = useWords(BOARD_WORDS);
  const goals = useWorld(selectGoals);
  const archived = useDeskState(ArchivedGoalsPreference);
  const waiting = pendingArchive(goals, archived.status === "ready" ? archived.value : NO_IDS);
  return (
    <Section name="archive" title={t("board.section.archive")} count={waiting.length}>
      {waiting.length === 0 ? (
        <p className={styles.muted}>{t("board.nothing")}</p>
      ) : (
        waiting.map((goal) => <FocusedTree key={goal.id} tabId={tabId} goal={goal} stow="archive" />)
      )}
    </Section>
  );
};

const EndedSection = ({ tabId }: ScopeProps) => {
  const { t } = useWords(BOARD_WORDS);
  const workspace = useWorkspace();
  const goals = useWorld(selectGoals);
  const details = useWorld(selectDetails);
  const archived = useArchivedIds();
  const now = useClock("minute");
  const trees = endedTrees(goals, details, now);
  const stowed = recentlyArchived(goals, archived, now);
  return (
    <Section name="ended" title={t("board.section.ended")} count={trees.length + stowed.length}>
      {trees.length + stowed.length === 0 ? <p className={styles.muted}>{t("board.nothing")}</p> : null}
      {trees.map((tree) => (
        <Tree key={tree.goal.id} tabId={tabId} goal={tree.goal} cards={tree.cards} stow={null} />
      ))}
      {stowed.map((goal) => (
        <FocusedTree key={goal.id} tabId={tabId} goal={goal} stow="unarchive" />
      ))}
      <button type="button" className={styles.earlier} data-board-earlier="" onClick={() => workspace.showEmpty("goal")}>
        {t("board.earlier")}
      </button>
    </Section>
  );
};

const DetailFailure = ({ goal }: { readonly goal: Goal }) => {
  const failure = useWorldFailure(`goal:${goal.id}`);
  return failure === null ? null : (
    <div className={styles.failure} data-board-failure={goal.id}>
      <strong>{goal.title}</strong>
      <ErrorAlert error={failure} />
    </div>
  );
};

export const BoardPanel = ({ tabId }: ScopeProps) => {
  const { t } = useWords(BOARD_WORDS);
  const goals = useWorld(selectGoals);
  const details = useWorld(selectDetails);
  const jobs = useWorld(selectJobs);
  const running = useMemo(() => runningJobSessions(jobs), [jobs]);
  const trees = liveTrees(goals, details, running);
  const missing = unfinishedGoals(goals).filter((goal) => details[goal.id] === undefined);
  return (
    <div className={styles.page} data-board="">
      <div className={styles.board}>
        {trees.length === 0 ? <p className={styles.none}>{t("board.none")}</p> : null}
        {trees.map((tree) => (
          <Tree key={tree.goal.id} tabId={tabId} goal={tree.goal} cards={tree.cards} stow={null} />
        ))}
        {missing.map((goal) => (
          <DetailFailure key={goal.id} goal={goal} />
        ))}
      </div>
      <div className={styles.sections}>
        <ArchiveSection tabId={tabId} />
        <EndedSection tabId={tabId} />
      </div>
    </div>
  );
};
