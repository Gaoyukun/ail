import { useWorld } from "@ail/ui-sdk";
import type { ReportSummary, WorldSnapshot } from "@ail/ui-sdk";
import { Suspense, lazy, useCallback, useMemo, useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useRuntime, useWorkspace } from "../../runtime/react.tsx";
import { useWorldFailure } from "../../runtime/reads.tsx";
import type { GoalDetail } from "../../runtime/reads.tsx";
import { ArchiveButton, useArchivedIds } from "../../ui/ArchiveButton.tsx";
import { ControlBar } from "../../ui/bar.tsx";
import type { TabProps } from "../../ui/contributions.ts";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { FullScreen } from "../../ui/overlays.tsx";
import { mountRef, useNavigation, useTabOverlayState, useViewport } from "../../ui/primitives.ts";
import { WorkflowCard } from "../../ui/WorkflowCard.tsx";
import { triggerOf } from "../../ui/workflow.ts";
import { fill } from "../../ui/workflow-words.ts";
import styles from "./goal.module.css";
import { allFolds, buildGraph, indexReports, toggleFold } from "./graph.ts";
import type { GraphModel, WorkflowReports } from "./graph.ts";
import { Budgets, GoalHead } from "./GoalSections.tsx";
import { MapList } from "./MapList.tsx";
import { GOAL_WORDS } from "./words.ts";

const GoalMap = lazy(() => import("./GoalMap.tsx"));

const selectReports = (world: WorldSnapshot): readonly ReportSummary[] => world.reports;

interface MapProps {
  readonly tabId: string;
  readonly goal: GoalDetail;
  readonly model: GraphModel;
  readonly selected: string | null;
  readonly reports: ReadonlyMap<string, WorkflowReports>;
  readonly onSelect: (workflowId: string) => void;
  readonly onToggle: (fold: string) => void;
}

const MapArea = ({ tabId, goal, model, selected, reports, onSelect, onToggle }: MapProps) => {
  const { t } = useWords(GOAL_WORDS);
  const viewport = useViewport();
  const [fullscreen, setFullscreen] = useTabOverlayState(tabId);
  const loading = <p role="status">{t("goal.loading_map")}</p>;
  const shared = { goal, model, selected, reports, onToggle };
  if (viewport === "desktop") {
    return (
      <Suspense fallback={loading}>
        <GoalMap {...shared} fit={false} onSelect={onSelect} />
      </Suspense>
    );
  }
  return (
    <>
      <button type="button" className={styles.fullscreenOpen} data-fullscreen-open="" onClick={() => setFullscreen(true)}>
        {t("goal.fullscreen")}
      </button>
      <MapList model={model} selected={selected} reports={reports} onSelect={onSelect} onToggle={onToggle} />
      <FullScreen open={fullscreen} onOpenChange={setFullscreen} title={goal.title}>
        <Suspense fallback={loading}>
          <GoalMap
            {...shared}
            fit
            onSelect={(workflowId) => {
              setFullscreen(false);
              onSelect(workflowId);
            }}
          />
        </Suspense>
      </FullScreen>
    </>
  );
};

const Runs = ({ tabId, goal, selected }: { readonly tabId: string; readonly goal: GoalDetail; readonly selected: string | null }) => {
  const { t } = useWords(GOAL_WORDS);
  const workflows = [...goal.workflows].sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
  return (
    <ol className={styles.runs} data-goal-runs="">
      {workflows.map((workflow) => {
        const trigger = triggerOf(workflow, goal.workflows);
        return (
          <li key={workflow.id === selected ? `${workflow.id}:selected` : workflow.id} className={styles.run}>
            <p className={styles.trigger}>
              {trigger === null
                ? t("goal.root_run")
                : `${fill(t(trigger.kind === "map" ? "goal.dispatched" : "goal.corrects"), { title: trigger.from.title })} · ${t("goal.by_worker_unknown")}`}
            </p>
            <WorkflowCard tabId={tabId} goal={goal} workflow={workflow} variant="goal" selected={workflow.id === selected} />
          </li>
        );
      })}
    </ol>
  );
};

const GoalBody = ({
  tabId,
  goal,
  selected,
  expanded,
  onExpanded,
}: {
  readonly tabId: string;
  readonly goal: GoalDetail;
  readonly selected: string | null;
  readonly expanded: ReadonlySet<string>;
  readonly onExpanded: (next: ReadonlySet<string>) => void;
}) => {
  const { t } = useWords(GOAL_WORDS);
  const navigate = useNavigation();
  const model = useMemo(() => buildGraph(goal, expanded), [goal, expanded]);
  const reports = useWorld(selectReports);
  const reportIndex = useMemo(() => indexReports(reports), [reports]);
  return (
    <>
      <section className={styles.maps} aria-label={t("goal.map")} data-goal-graph="">
        <MapArea
          tabId={tabId}
          goal={goal}
          model={model}
          selected={selected}
          reports={reportIndex}
          onSelect={(workflowId) => navigate({ view: "goal", goal_id: goal.id, workflow_id: workflowId })}
          onToggle={(fold) => onExpanded(toggleFold(expanded, fold))}
        />
      </section>
      <GoalHead tabId={tabId} goal={goal} />
      <Runs tabId={tabId} goal={goal} selected={selected} />
      <Budgets goal={goal} />
    </>
  );
};

export const GoalTab = ({ tabId, target }: TabProps<"goal">) => {
  const { t } = useWords(GOAL_WORDS);
  const { world } = useRuntime();
  const workspace = useWorkspace();
  const goalId = target.goal_id;
  const ref = useCallback(
    mountRef<HTMLDivElement>(() => world.focusGoal(goalId)),
    [world, goalId],
  );
  const goal = useWorld((snapshot) => snapshot.goalDetails[goalId] ?? null);
  const failure = useWorldFailure(`goal:${goalId}`);
  const archived = useArchivedIds().has(goalId);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [archiveFailure, setArchiveFailure] = useState<{ readonly goalId: string; readonly error: unknown } | null>(null);
  return (
    <div ref={ref} className={styles.page} data-goal={goalId}>
      <ControlBar>
        <button type="button" className={styles.back} data-goal-back="" onClick={() => workspace.showEmpty("goal")}>
          {t("goal.back")}
        </button>
        <span className={styles.barTitle}>{goal?.title ?? goalId}</span>
        <span className={styles.barSpacer} />
        <button type="button" className={styles.barButton} data-fold-all="" disabled={goal === null} onClick={() => setExpanded(new Set())}>
          {t("goal.fold")}
        </button>
        <button
          type="button"
          className={styles.barButton}
          data-expand-all=""
          disabled={goal === null}
          onClick={() => {
            if (goal !== null) {
              setExpanded(allFolds(goal));
            }
          }}
        >
          {t("goal.expand_all")}
        </button>
        {goal !== null && (goal.finished_at !== null || archived) ? (
          <ControlOnly>
            <ArchiveButton
              goalId={goal.id}
              archived={archived}
              className={styles.barButton}
              onError={(error) => setArchiveFailure(error === null ? null : { goalId, error })}
            />
          </ControlOnly>
        ) : null}
      </ControlBar>
      {archiveFailure !== null && archiveFailure.goalId === goalId ? <ErrorAlert error={archiveFailure.error} /> : null}
      {goal !== null ? (
        <GoalBody tabId={tabId} goal={goal} selected={target.workflow_id ?? null} expanded={expanded} onExpanded={setExpanded} />
      ) : failure === null ? (
        <p role="status">{t("goal.loading")}</p>
      ) : (
        <ErrorAlert error={failure} />
      )}
    </div>
  );
};
