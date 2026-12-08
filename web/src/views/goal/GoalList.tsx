import { useMemo, useState } from "react";
import { useI18n, useWords } from "../../i18n/index.ts";
import { useDeskState, useTimeSetting } from "../../runtime/react.tsx";
import { ArchivedGoalsPreference, useSeqPages } from "../../runtime/reads.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { GoalSwitch } from "../../ui/GoalSwitch.tsx";
import { LaunchAction } from "../../ui/LaunchGoal.tsx";
import { useClock, useNavigation } from "../../ui/primitives.ts";
import { formatShort } from "../../ui/RelativeTime.tsx";
import { fill } from "../../ui/workflow-words.ts";
import styles from "./goal.module.css";
import { LIST_PAGE, LIST_RANGES, LIST_STATES, goalRows, isListRange } from "./list.ts";
import type { ListRange, ListState } from "./list.ts";
import { GOAL_WORDS } from "./words.ts";

const LIST_INPUT = Object.freeze({ params: {}, query: { limit: LIST_PAGE }, body: null });

export const GoalList = ({ tabId }: ScopeProps) => {
  const { t } = useWords(GOAL_WORDS);
  const common = useI18n();
  const navigate = useNavigation();
  const time = useTimeSetting();
  const now = useClock("minute");
  const [state, setState] = useState<ListState>("running");
  const [range, setRange] = useState<ListRange>("30");
  const pages = useSeqPages("GoalList", LIST_INPUT);
  const preference = useDeskState(ArchivedGoalsPreference);
  const archived = useMemo(() => new Set(preference.status === "ready" ? preference.value : []), [preference]);
  const rows = goalRows(pages.items, state, range, archived, now);
  return (
    <div className={styles.list} data-goal-list="">
      <GoalSwitch current="list">
        <span className={styles.segment} role="group" aria-label={t("list.state")}>
          {LIST_STATES.map((item) => (
            <button key={item} type="button" aria-pressed={state === item} data-list-state={item} onClick={() => setState(item)}>
              {t(`list.filter.${item}`)}
            </button>
          ))}
        </span>
        <select
          className={styles.rangeSelect}
          aria-label={t("list.range")}
          value={range}
          data-list-range=""
          onChange={(event) => {
            const value = event.currentTarget.value;
            if (isListRange(value)) {
              setRange(value);
            }
          }}
        >
          {LIST_RANGES.map((item) => (
            <option key={item} value={item}>
              {t(`list.range.${item}`)}
            </option>
          ))}
        </select>
        <LaunchAction tabId={tabId} />
      </GoalSwitch>
      {pages.status === "error" ? <ErrorAlert error={pages.error} /> : null}
      {pages.status === "loading" ? <p className={styles.muted}>{t("list.loading")}</p> : null}
      {pages.status === "ready" && rows.length === 0 ? (
        <p className={styles.muted} data-list-empty="">
          {fill(t("list.empty"), { range: t(`list.range.${range}`), state: t(`list.filter.${state}`) })}
        </p>
      ) : null}
      {rows.length === 0 ? null : (
        <table className={styles.goalTable}>
          <thead>
            <tr>
              <th scope="col">{t("list.name")}</th>
              <th scope="col">{t("list.state")}</th>
              <th scope="col">{t("list.root")}</th>
              <th scope="col">{t("list.started")}</th>
              <th scope="col" className={styles.number}>
                {t("list.runs")}
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map((goal) => (
              <tr key={goal.id} data-goal-row={goal.id}>
                <td>
                  <button
                    type="button"
                    className={styles.goalName}
                    data-quick-goal={goal.id}
                    onClick={() => navigate({ view: "goal", goal_id: goal.id })}
                  >
                    {goal.title}
                  </button>
                </td>
                <td>
                  {archived.has(goal.id) ? (
                    <span className={styles.goalState} data-goal-state="archived">
                      {t("list.archived")}
                    </span>
                  ) : (
                    <span className={styles.goalState} data-goal-state={goal.state}>
                      {common.t(`goal_state.${goal.state}`)}
                    </span>
                  )}
                </td>
                <td>
                  <code>{goal.id}</code>
                </td>
                <td>{formatShort(goal.created_at, time)}</td>
                <td className={styles.number}>{goal.nodes.total}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {pages.hasMore ? (
        <button type="button" className={styles.more} disabled={pages.loadingMore} data-page="older" onClick={pages.loadMore}>
          {t("list.more")}
        </button>
      ) : null}
    </div>
  );
};
