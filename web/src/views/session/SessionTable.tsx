import { useWorld } from "@ail/ui-sdk";
import type { Job, ReportSummary, Session, WorldSnapshot } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useRead } from "../../runtime/reads.tsx";
import { useHarnessAliases } from "../../runtime/views.tsx";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import { reportBadges, sessionBadge } from "../../ui/report-badges.ts";
import type { BadgeKey, ReportBadge } from "../../ui/report-badges.ts";
import { ReportBadges } from "../../ui/ReportBadges.tsx";
import { jobSessions, sessionBusy } from "../../ui/session-state.ts";
import { NO_FILTER, aliasOf, sessionListQuery } from "./derive.ts";
import type { SessionFilter } from "./derive.ts";
import styles from "./session.module.css";
import { SESSION_WORDS } from "./words.ts";

const STATUSES = Object.freeze(["queued", "running", "ready", "failed"] as const);

const OWNERS = Object.freeze(["user", "workflow", "session", "server"] as const);

const selectReports = (world: WorldSnapshot): readonly ReportSummary[] => world.reports;

const useBadges = (): ReadonlyMap<BadgeKey, ReportBadge> => reportBadges(useWorld(selectReports));

const selectJobs = (world: WorldSnapshot): readonly Job[] => world.jobs;

const SessionRow = ({ session, badge, busy }: { readonly session: Session; readonly badge: ReportBadge; readonly busy: boolean }) => {
  const { t } = useWords(SESSION_WORDS);
  const navigate = useNavigation();
  const harnesses = useHarnessAliases();
  const open = (): void => navigate({ view: "session", session_id: session.id });
  return (
    <tr
      tabIndex={0}
      title={session.id}
      onClick={open}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          open();
        }
      }}
      data-session-row={session.id}
      data-status={session.status}
    >
      <td title={session.harness}>{aliasOf(harnesses, session.harness)}</td>
      <td>{session.client}</td>
      <td>
        <span className={styles.rowStatus}>
          {t(`status.${session.status}`)}
          {busy ? <span className={styles.busy}>{t("table.busy")}</span> : null}
          <ReportBadges badge={badge} />
        </span>
        {session.error === null ? null : <div className={styles.rowError}>{session.error}</div>}
      </td>
      <td>{t("table.no_record")}</td>
    </tr>
  );
};

const Filters = ({ filter, onChange }: { readonly filter: SessionFilter; readonly onChange: (next: SessionFilter) => void }) => {
  const { t } = useWords(SESSION_WORDS);
  return (
    <div className={styles.filters} data-session-filters="">
      <label className={styles.filter}>
        <span>{t("filter.status")}</span>
        <select value={filter.status} onChange={(event) => onChange({ ...filter, status: event.target.value })} data-filter="status">
          <option value="">{t("table.all")}</option>
          {STATUSES.map((status) => (
            <option key={status} value={status}>
              {t(`status.${status}`)}
            </option>
          ))}
        </select>
      </label>
      <label className={styles.filter}>
        <span>{t("filter.owner")}</span>
        <select value={filter.owner} onChange={(event) => onChange({ ...filter, owner: event.target.value })} data-filter="owner">
          <option value="">{t("table.all")}</option>
          {OWNERS.map((owner) => (
            <option key={owner} value={owner}>
              {t(`owner.${owner}`)}
            </option>
          ))}
        </select>
      </label>
      <label className={styles.filter}>
        <span>{t("filter.goal")}</span>
        <input value={filter.goal_id} onChange={(event) => onChange({ ...filter, goal_id: event.target.value })} data-filter="goal_id" />
      </label>
      <label className={styles.filter}>
        <span>{t("filter.workflow")}</span>
        <input
          value={filter.workflow_id}
          onChange={(event) => onChange({ ...filter, workflow_id: event.target.value })}
          data-filter="workflow_id"
        />
      </label>
    </div>
  );
};

export const SessionTable = () => {
  const { t } = useWords(SESSION_WORDS);
  const [filter, setFilter] = useState<SessionFilter>(NO_FILTER);
  const [cursors, setCursors] = useState<readonly string[]>([]);
  const before = cursors.at(-1) ?? null;
  const page = useRead("SessionList", { params: {}, query: sessionListQuery(filter, before), body: null });
  const badges = useBadges();
  const working = jobSessions(useWorld(selectJobs));
  const change = (next: SessionFilter): void => {
    setFilter(next);
    setCursors([]);
  };
  const items = page.status === "ready" ? page.data.items : [];
  const last = items.at(-1);
  return (
    <section className={styles.step} aria-label={t("table.title")} data-session-table="">
      <div className={styles.tableHead}>
        <h3 className={styles.stepTitle}>{t("table.title")}</h3>
        <Filters filter={filter} onChange={change} />
      </div>
      {page.status === "loading" ? <p className={styles.muted}>{t("loading")}</p> : null}
      {page.status === "error" ? <ErrorAlert error={page.error} /> : null}
      {page.status === "ready" && items.length === 0 ? <p className={styles.muted}>{t("table.empty")}</p> : null}
      {items.length === 0 ? null : (
        <table className={styles.table}>
          <thead>
            <tr>
              <th>{t("table.harness")}</th>
              <th>{t("table.machine")}</th>
              <th>{t("table.status")}</th>
              <th>{t("table.last_record")}</th>
            </tr>
          </thead>
          <tbody>
            {items.map((session) => (
              <SessionRow key={session.id} session={session} badge={sessionBadge(badges, session)} busy={sessionBusy(session, working)} />
            ))}
          </tbody>
        </table>
      )}
      {cursors.length === 0 && (page.status !== "ready" || !page.data.has_more) ? null : (
        <div className={styles.pager}>
          <button type="button" disabled={cursors.length === 0} onClick={() => setCursors(cursors.slice(0, -1))} data-page="newer">
            {t("table.newer")}
          </button>
          <button
            type="button"
            disabled={page.status !== "ready" || !page.data.has_more || last === undefined}
            onClick={() => {
              if (last !== undefined) {
                setCursors([...cursors, last.id]);
              }
            }}
            data-page="older"
          >
            {t("table.older")}
          </button>
        </div>
      )}
    </section>
  );
};
