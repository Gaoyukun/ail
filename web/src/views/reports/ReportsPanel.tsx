import type { ReportSummary } from "@ail/ui-sdk";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useTimeSetting, useWorkspaceState } from "../../runtime/react.tsx";
import { useSeqPages } from "../../runtime/reads.tsx";
import { BubbleIcon, PanelBar } from "../../ui/bar.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { ErrorAlert } from "../../ui/ErrorAlert.tsx";
import { useNavigation } from "../../ui/primitives.ts";
import { formatAbsolute } from "../../ui/RelativeTime.tsx";
import {
  NO_REPORT_FILTER,
  REPORT_KINDS,
  entryName,
  fill,
  recallSections,
  reportListQuery,
  shortId,
  shownReports,
  versionTitle,
} from "./derive.ts";
import type { ReportFilter } from "./derive.ts";
import { ReportControls } from "./EntryMenu.tsx";
import styles from "./reports.module.css";
import { REPORT_WORDS } from "./words.ts";

const RecallToSession = ({ report }: { readonly report: ReportSummary }) => {
  const { t } = useWords(REPORT_WORDS);
  const navigate = useNavigation();
  const session = report.latest?.session ?? null;
  if (session === null) {
    return null;
  }
  const label = fill(t("reports.to_session"), { who: report.latest?.role ?? fill(t("reports.session"), { id: shortId(session) }) });
  return (
    <button
      type="button"
      className={styles.toSession}
      title={label}
      aria-label={label}
      data-recall-session={session}
      onClick={() => navigate({ view: "session", session_id: session })}
    >
      <BubbleIcon />
    </button>
  );
};

const RecallRow = ({ report, shown }: { readonly report: ReportSummary; readonly shown: boolean }) => {
  const { t, language } = useWords(REPORT_WORDS);
  const time = useTimeSetting();
  const navigate = useNavigation();
  const name = entryName(report);
  const latest = report.latest;
  return (
    <li className={styles.recallRow}>
      <button
        type="button"
        className={styles.recallOpen}
        title={fill(t(shown ? "reports.recall.is_shown" : "reports.recall.show"), { name })}
        onClick={() => navigate({ view: "report", report_id: report.id })}
        data-report-item={report.id}
        data-waiting={report.waiting}
      >
        <span className={styles.recallHead}>
          <span className={styles.recallKind} data-kind={report.kind}>
            {t(`reports.recall.kind.${report.kind}`)}
          </span>
          <span className={styles.recallName}>{name}</span>
        </span>
        <span className={styles.recallLatest}>{versionTitle(latest?.title ?? "", t("reports.untitled"))}</span>
        <span className={styles.recallMeta}>
          {shown ? (
            <span className={styles.recallMark} data-mark="shown">
              {t("reports.recall.showing")}
            </span>
          ) : null}
          {latest?.state === "withdrawn" ? (
            <span className={styles.recallMark} data-mark="withdrawn">
              {t("reports.recall.withdrawn")}
            </span>
          ) : null}
          <span>
            {fill(t("reports.version"), { n: report.version_count })}
            {latest === null ? null : ` · ${formatAbsolute(latest.at, language, time)}`}
          </span>
        </span>
      </button>
      <RecallToSession report={report} />
    </li>
  );
};

const RecallList = ({ reports, shown, empty }: { readonly reports: readonly ReportSummary[]; readonly shown: readonly string[]; readonly empty: string }) =>
  reports.length === 0 ? (
    <p className={styles.muted}>{empty}</p>
  ) : (
    <ul className={styles.recallList}>
      {reports.map((report) => (
        <RecallRow key={report.id} report={report} shown={shown.includes(report.id)} />
      ))}
    </ul>
  );

const Filters = ({ filter, onChange }: { readonly filter: ReportFilter; readonly onChange: (next: ReportFilter) => void }) => {
  const { t } = useWords(REPORT_WORDS);
  return (
    <div className={styles.filters} role="group" aria-label={t("reports.filter.label")} data-report-filters="">
      <input
        className={styles.filterText}
        value={filter.workflow_id}
        placeholder={t("reports.filter.workflow")}
        aria-label={t("reports.filter.workflow")}
        onChange={(event) => onChange({ ...filter, workflow_id: event.target.value })}
        data-filter="workflow_id"
      />
      <input
        className={styles.filterText}
        value={filter.session_id}
        placeholder={t("reports.filter.session")}
        aria-label={t("reports.filter.session")}
        onChange={(event) => onChange({ ...filter, session_id: event.target.value })}
        data-filter="session_id"
      />
      <select
        className={styles.filterKind}
        value={filter.kind}
        aria-label={t("reports.filter.kind")}
        onChange={(event) => onChange({ ...filter, kind: event.target.value })}
        data-filter="kind"
      >
        <option value="">{t("reports.filter.all")}</option>
        {REPORT_KINDS.map((kind) => (
          <option key={kind} value={kind}>
            {t(`reports.recall.kind.${kind}`)}
          </option>
        ))}
      </select>
      <label className={styles.filterCheck}>
        <input type="checkbox" checked={filter.waiting} onChange={(event) => onChange({ ...filter, waiting: event.target.checked })} data-filter="waiting" />
        {t("reports.filter.waiting")}
      </label>
    </div>
  );
};

const useShown = (): readonly string[] => {
  const review = useWorkspaceState((state) => state.classes["review"]?.target ?? null);
  const presentation = useWorkspaceState((state) => state.classes["presentation"]?.target ?? null);
  return shownReports([review, presentation]);
};

export const ReportsPanel = () => {
  const { t } = useWords(REPORT_WORDS);
  const [filter, setFilter] = useState<ReportFilter>(NO_REPORT_FILTER);
  const pages = useSeqPages("ReportList", { params: {}, query: reportListQuery(filter), body: null });
  const shown = useShown();
  const { waiting, presentations, reviews } = recallSections(pages.items);
  const counted = (key: "reports.recall.waiting" | "reports.recall.archive" | "reports.recall.presentations" | "reports.recall.reviews", n: number): string =>
    fill(t("reports.counted"), { name: t(key), n });
  const showing = pages.items.filter((report) => shown.includes(report.id)).length;
  return (
    <div className={styles.recallPage} data-reports-panel="">
      <PanelBar fallbackClassName={styles.recallTitleRow}>
        <h2 className={styles.recallTitle}>{t("reports.recall.title")}</h2>
        <span className={styles.recallCount}>{fill(t("reports.recall.entries"), { n: pages.items.length, m: showing })}</span>
      </PanelBar>
      <header className={styles.recallTop}>
        <Filters filter={filter} onChange={setFilter} />
      </header>
      {pages.status === "error" ? <ErrorAlert error={pages.error} /> : null}
      {pages.status === "loading" ? (
        <p className={styles.empty}>{t("reports.loading")}</p>
      ) : (
        <div className={styles.recall}>
          <section aria-label={t("reports.recall.waiting")} data-recall-section="waiting">
            <h3 className={styles.recallSection}>{counted("reports.recall.waiting", waiting.length)}</h3>
            <RecallList reports={waiting} shown={shown} empty={t("reports.recall.waiting_empty")} />
          </section>
          <h3 className={styles.recallSection}>{counted("reports.recall.archive", presentations.length + reviews.length)}</h3>
          <section aria-label={t("reports.recall.presentations")} data-recall-section="presentations">
            <h4 className={styles.recallGroupTitle}>{counted("reports.recall.presentations", presentations.length)}</h4>
            <RecallList reports={presentations} shown={shown} empty={t("reports.recall.presentations_empty")} />
          </section>
          <details className={styles.recallGroup} aria-label={t("reports.recall.reviews")} data-recall-section="reviews">
            <summary className={styles.recallGroupTitle}>{counted("reports.recall.reviews", reviews.length)}</summary>
            <RecallList reports={reviews} shown={shown} empty={t("reports.recall.reviews_empty")} />
          </details>
          {pages.hasMore ? (
            <button type="button" className={styles.more} disabled={pages.loadingMore} onClick={pages.loadMore} data-page="older">
              {t("reports.recall.more")}
            </button>
          ) : null}
        </div>
      )}
    </div>
  );
};

export const ReportsEmpty = ({ tabId }: ScopeProps) => {
  const { t } = useWords(REPORT_WORDS);
  return (
    <>
      <ReportControls tabId={tabId} />
      <p className={styles.empty}>{t("reports.menu.nothing_yet")}</p>
    </>
  );
};
