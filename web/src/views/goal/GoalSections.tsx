import { useState } from "react";
import { useI18n, useWords } from "../../i18n/index.ts";
import { useDeskCommands, useTimeSetting } from "../../runtime/react.tsx";
import type { GoalDetail } from "../../runtime/reads.tsx";
import { ControlOnly } from "../../ui/ControlOnly.tsx";
import { formatShort } from "../../ui/RelativeTime.tsx";
import { ReasonPopover } from "../../ui/WorkflowCard.tsx";
import { fill } from "../../ui/workflow-words.ts";
import { ActionShell } from "./ActionShell.tsx";
import { budgetBody, goalControls } from "./controls.ts";
import type { BudgetDraft } from "./controls.ts";
import styles from "./goal.module.css";
import { GOAL_WORDS } from "./words.ts";

interface GoalProps {
  readonly tabId: string;
  readonly goal: GoalDetail;
}

const GoalOps = ({ tabId, goal }: GoalProps) => {
  const { t } = useWords(GOAL_WORDS);
  const commands = useDeskCommands();
  const controls = goalControls(goal);
  return (
    <span className={styles.goalOps} role="group" data-goal-actions="">
      {controls.architectReplace ? (
        <ReasonPopover
          tabId={tabId}
          write="goal.architect_replace"
          label={t("goal.architect")}
          title={t("goal.architect_title")}
          field={t("goal.architect_request")}
          danger={false}
          submit={(request) => commands.replaceArchitect({ params: { id: goal.id }, query: {}, body: { request } })}
        />
      ) : null}
      {controls.terminate ? (
        <ReasonPopover
          tabId={tabId}
          write="goal.terminate"
          label={t("goal.terminate")}
          title={t("goal.terminate_title")}
          field={t("goal.reason")}
          danger
          submit={(reason) => commands.terminateGoal({ params: { id: goal.id }, query: {}, body: { reason } })}
        />
      ) : null}
    </span>
  );
};

export const GoalHead = ({ tabId, goal }: GoalProps) => {
  const { t } = useWords(GOAL_WORDS);
  const common = useI18n();
  const time = useTimeSetting();
  return (
    <div className={styles.head} data-goal-header="">
      <span className={styles.goalState} data-goal-state={goal.state}>
        {common.t(`goal_state.${goal.state}`)}
      </span>
      <span className={styles.muted}>{fill(t("goal.started"), { at: formatShort(goal.created_at, time), n: String(goal.workflows.length) })}</span>
      <ControlOnly>
        <GoalOps tabId={tabId} goal={goal} />
      </ControlOnly>
    </div>
  );
};

const EMPTY_BUDGET: BudgetDraft = Object.freeze({ explore: "", execute: "" });

const BudgetAction = ({ goal, enabled }: { readonly goal: GoalDetail; readonly enabled: boolean }) => {
  const { t } = useWords(GOAL_WORDS);
  const commands = useDeskCommands();
  const [scopeId, setScopeId] = useState(() => goal.scope_budgets[0]?.scope_id ?? "");
  const [draft, setDraft] = useState<BudgetDraft>(EMPTY_BUDGET);
  const [error, setError] = useState<string | null>(null);
  const scope = goal.scope_budgets.find((candidate) => candidate.scope_id === scopeId);
  return (
    <ActionShell
      write="goal.budget"
      title={t("goal.raise_budget")}
      enabled={enabled}
      error={error}
      prepare={() => {
        if (scope === undefined) {
          setError(t("goal.error.empty"));
          return null;
        }
        const built = budgetBody(scope, draft);
        setError(built.ok ? null : t(`goal.error.${built.error}`));
        return built.ok ? () => commands.raiseBudget({ params: { id: goal.id }, query: {}, body: built.body }) : null;
      }}
      onDone={() => setDraft(EMPTY_BUDGET)}
    >
      <label className={styles.field}>
        <span>{t("goal.scope")}</span>
        <select name="scope" value={scopeId} onChange={(event) => setScopeId(event.currentTarget.value)}>
          {goal.scope_budgets.map((item) => (
            <option key={item.scope_id} value={item.scope_id}>
              {item.module_name ?? t("goal.scope_top")}
            </option>
          ))}
        </select>
      </label>
      <label className={styles.field}>
        <span>{t("goal.explore_limit")}</span>
        <input
          type="text"
          inputMode="numeric"
          name="explore_limit"
          placeholder={scope === undefined ? "" : String(scope.explore.limit)}
          value={draft.explore}
          onChange={(event) => setDraft({ ...draft, explore: event.currentTarget.value })}
        />
      </label>
      <label className={styles.field}>
        <span>{t("goal.execute_limit")}</span>
        <input
          type="text"
          inputMode="numeric"
          name="execute_limit"
          placeholder={scope === undefined ? "" : String(scope.execute.limit)}
          value={draft.execute}
          onChange={(event) => setDraft({ ...draft, execute: event.currentTarget.value })}
        />
      </label>
    </ActionShell>
  );
};

export const Budgets = ({ goal }: { readonly goal: GoalDetail }) => {
  const { t } = useWords(GOAL_WORDS);
  const escalation = Object.entries(goal.escalation?.by_module ?? {});
  return (
    <details className={styles.budgets} data-budgets="">
      <summary>
        <h3>{t("goal.budgets")}</h3>
        <span className={styles.muted}>{goal.scope_budgets.length}</span>
      </summary>
      <div className={styles.budgetBody}>
        {goal.scope_budgets.length === 0 ? (
          <p className={styles.muted}>{t("goal.no_budgets")}</p>
        ) : (
          <table className={styles.table}>
            <thead>
              <tr>
                <th scope="col">{t("goal.scope")}</th>
                <th scope="col">
                  {t("goal.lane_name.explore")} · {t("goal.used_limit")}
                </th>
                <th scope="col">
                  {t("goal.lane_name.execute")} · {t("goal.used_limit")}
                </th>
              </tr>
            </thead>
            <tbody>
              {goal.scope_budgets.map((scope) => (
                <tr key={scope.scope_id} data-scope={scope.scope_id}>
                  <th scope="row">{scope.module_name ?? t("goal.scope_top")}</th>
                  <td data-budget="explore">
                    {scope.explore.used} / {scope.explore.limit}
                  </td>
                  <td data-budget="execute">
                    {scope.execute.used} / {scope.execute.limit}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        <h4 className={styles.subTitle}>{t("goal.escalation")}</h4>
        {escalation.length === 0 ? (
          <p className={styles.muted}>{t("goal.no_escalation")}</p>
        ) : (
          <table className={styles.table} data-escalation="">
            <thead>
              <tr>
                <th scope="col">{t("goal.escalation_module")}</th>
                <th scope="col">{t("goal.escalation_workers")}</th>
                <th scope="col">{t("goal.escalation_blocked")}</th>
                <th scope="col">{t("goal.escalation_escalated")}</th>
                <th scope="col">{t("goal.escalation_reasons")}</th>
              </tr>
            </thead>
            <tbody>
              {escalation.map(([module, row]) => (
                <tr key={module} data-escalation-module={module}>
                  <th scope="row">{module}</th>
                  <td>{row.worker_count}</td>
                  <td>{row.child_blocked_count}</td>
                  <td>{row.escalated_blocked_count}</td>
                  <td>{row.reasons.join("; ")}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {goalControls(goal).budget ? (
          <ControlOnly>
            <BudgetAction goal={goal} enabled />
          </ControlOnly>
        ) : null}
      </div>
    </details>
  );
};
