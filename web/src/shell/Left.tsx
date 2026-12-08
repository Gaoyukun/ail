import { useWorld } from "@ail/ui-sdk";
import type { WorldSnapshot } from "@ail/ui-sdk";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { useConnection, useDeskState } from "../runtime/react.tsx";
import type { Connection } from "../runtime/react.tsx";
import { ArchivedGoalsPreference } from "../runtime/reads.tsx";
import type { Goal, ReportSummary, Workflow } from "../runtime/reads.tsx";
import { BubbleIcon } from "../ui/bar.tsx";
import { Tooltip } from "../ui/overlays.tsx";
import { useNavigation } from "../ui/primitives.ts";
import { COUNT_TONES, groupedCount, pendingArchive, presentations, toneCounts, waitingReviews, workflowsOfTone } from "../ui/tone.ts";
import type { CountTone, ReportGroup } from "../ui/tone.ts";
import { PluginSlots, usePluginSlots } from "./PluginSlots.tsx";
import styles from "./left.module.css";

const NO_ARCHIVED: readonly string[] = Object.freeze([]);

const useArchived = (): readonly string[] => {
  const state = useDeskState(ArchivedGoalsPreference);
  return state.status === "ready" ? state.value : NO_ARCHIVED;
};

const selectWorld = (world: WorldSnapshot): WorldSnapshot => world;

type Link = "online" | "connecting" | "offline";

const linkOf = (connection: Connection): Link => {
  if (connection.status === "open") {
    return "online";
  }
  return connection.epoch === 0 ? "connecting" : "offline";
};

const Hint = ({ tip, className, children }: { readonly tip: string; readonly className: string | undefined; readonly children: ReactNode }) => (
  <span className={`${styles.hint} ${className ?? ""}`} tabIndex={0} aria-label={tip}>
    {children}
    <span className={styles.tip} aria-hidden="true">
      {tip}
    </span>
  </span>
);

const Counts = ({ counts }: { readonly counts: Readonly<Record<CountTone, number>> }) => {
  const { t } = useI18n();
  const shown = COUNT_TONES.filter((tone) => counts[tone] > 0);
  if (shown.length === 0) {
    return null;
  }
  return (
    <div className={styles.counts} role="group" aria-label={t("left.counts")}>
      {shown.map((tone) => (
        <Hint key={tone} tip={`${String(counts[tone])} · ${t(`left.count.${tone}`)}`} className={styles.count}>
          <b data-tone={tone} data-count={tone}>
            {counts[tone]}
          </b>
        </Hint>
      ))}
    </div>
  );
};

const ConnectionDot = () => {
  const { t } = useI18n();
  const connection = useConnection();
  const link = linkOf(connection);
  return (
    <span className={`${styles.hint} ${styles.connection}`} role="status" tabIndex={0} data-link={link} data-connection={connection.status}>
      <span className={styles.link} data-link={link} aria-hidden="true" />
      <span className={styles.tip}>{t(`left.link.${link}`)}</span>
    </span>
  );
};

const ListGroup = ({
  id,
  title,
  tone,
  count,
  empty,
  children,
}: {
  readonly id: string;
  readonly title: string;
  readonly tone: CountTone;
  readonly count: number;
  readonly empty: string;
  readonly children: ReactNode;
}) => (
  <details className={styles.group} open data-left-list={id}>
    <summary className={styles.summary}>
      <span>{title}</span>
      {count > 0 ? (
        <span className={styles.listCount} data-tone={tone}>
          {count}
        </span>
      ) : null}
    </summary>
    {count > 0 ? children : <p className={styles.empty}>{empty}</p>}
  </details>
);

const WorkflowRows = ({ workflows }: { readonly workflows: readonly Workflow[] }) => {
  const { t } = useI18n();
  const navigate = useNavigation();
  return (
    <ul className={styles.rows}>
      {workflows.map((workflow) => {
        const fault = workflow.fault === null ? "" : ` · ${t("left.fault")}: ${workflow.fault.reason ?? workflow.fault.kind}`;
        return (
          <li key={workflow.id}>
            <Tooltip side="right" content={`${workflow.title} · ${t(`workflow_state.${workflow.state}`)}${fault}`}>
              <button
                type="button"
                className={styles.row}
                data-left-workflow={workflow.id}
                onClick={() => navigate({ view: "goal", goal_id: workflow.goal_id, workflow_id: workflow.id })}
              >
                <span className={styles.rowTitle}>{workflow.title}</span>
                <span className={styles.rowSub}>{workflow.project}</span>
              </button>
            </Tooltip>
          </li>
        );
      })}
    </ul>
  );
};

const ReportRow = ({ report }: { readonly report: ReportSummary }) => {
  const { t } = useI18n();
  const navigate = useNavigation();
  const session = report.latest?.session ?? null;
  return (
    <li className={styles.reportRow}>
      <button
        type="button"
        className={styles.row}
        data-left-report={report.id}
        data-waiting={report.waiting}
        onClick={() => navigate({ view: "report", report_id: report.id })}
      >
        <span className={styles.rowTitle}>{report.latest?.title ?? report.name}</span>
      </button>
      {session === null ? null : (
        <button
          type="button"
          className={styles.bubble}
          aria-label={t("left.jump_session")}
          title={t("left.jump_session")}
          data-left-report-session={session}
          onClick={() => navigate({ view: "session", session_id: session })}
        >
          <BubbleIcon />
        </button>
      )}
    </li>
  );
};

const ReportRows = ({ groups }: { readonly groups: readonly ReportGroup[] }) => (
  <ul className={styles.reportRows}>
    {groups
      .flatMap((group) => group.reports)
      .map((report) => (
        <ReportRow key={report.id} report={report} />
      ))}
  </ul>
);

const DoneRows = ({ goals }: { readonly goals: readonly Goal[] }) => {
  const { t } = useI18n();
  const navigate = useNavigation();
  return (
    <ul className={styles.rows}>
      {goals.map((goal) => (
        <li key={goal.id}>
          <Tooltip side="right" content={`${goal.title} · ${t(`goal_state.${goal.state}`)}`}>
            <button type="button" className={styles.row} data-left-goal={goal.id} onClick={() => navigate({ view: "goal", goal_id: goal.id })}>
              <span className={styles.rowTitle}>{goal.title}</span>
              {goal.project === null ? null : <span className={styles.rowSub}>{goal.project}</span>}
            </button>
          </Tooltip>
        </li>
      ))}
    </ul>
  );
};

export const LeftContent = () => {
  const { t } = useI18n();
  const world = useWorld(selectWorld);
  const archived = useArchived();
  const slots = usePluginSlots("left.section");
  const blocked = workflowsOfTone(world.workflows, world.jobs, "danger");
  const talking = workflowsOfTone(world.workflows, world.jobs, "talk");
  const reviews = waitingReviews(world.reports);
  const shows = presentations(world.reports);
  const done = pendingArchive(world.goals, archived);
  const counts = toneCounts(world.workflows, world.jobs, world.goals, archived);
  return (
    <div className={styles.left}>
      <div className={styles.row1}>
        <span className={styles.brand}>{t("shell.title")}</span>
        <Counts counts={counts} />
        <ConnectionDot />
      </div>
      <nav className={styles.lists} aria-label={t("left.lists")}>
        <ListGroup id="blocked" title={t("left.list.blocked")} tone="danger" count={blocked.length} empty={t("left.empty.blocked")}>
          <WorkflowRows workflows={blocked} />
        </ListGroup>
        <ListGroup id="talking" title={t("left.list.talking")} tone="talk" count={talking.length} empty={t("left.empty.talking")}>
          <WorkflowRows workflows={talking} />
        </ListGroup>
        <ListGroup id="reviews" title={t("left.list.reviews")} tone="warn" count={groupedCount(reviews)} empty={t("left.empty.reviews")}>
          <ReportRows groups={reviews} />
        </ListGroup>
        <ListGroup
          id="presentations"
          title={t("left.list.presentations")}
          tone="info"
          count={groupedCount(shows)}
          empty={t("left.empty.presentations")}
        >
          <ReportRows groups={shows} />
        </ListGroup>
        <ListGroup id="done" title={t("left.list.done")} tone="ok" count={done.length} empty={t("left.empty.done")}>
          <DoneRows goals={done} />
        </ListGroup>
        <PluginSlots slots={slots} />
      </nav>
    </div>
  );
};
