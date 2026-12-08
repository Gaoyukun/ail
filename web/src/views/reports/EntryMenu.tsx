import { useWorld } from "@ail/ui-sdk";
import type { ReportSummary, WorldSnapshot } from "@ail/ui-sdk";
import type { ReactNode } from "react";
import { useWords } from "../../i18n/index.ts";
import { itemKeyOf, useClassState } from "../../runtime/react.tsx";
import type { ViewTarget } from "../../runtime/react.tsx";
import type { ReportKind } from "../../runtime/views.tsx";
import { ControlBar } from "../../ui/bar.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { Popover } from "../../ui/overlays.tsx";
import { useNavigation, useTabOverlayState } from "../../ui/primitives.ts";
import { entryList, entryName, fill, versionTitle, waitingVersions } from "./derive.ts";
import styles from "./reports.module.css";
import { REPORT_WORDS } from "./words.ts";

const selectReports = (world: WorldSnapshot): readonly ReportSummary[] => world.reports;

const titleOf = (target: ViewTarget): string => (target.view === "report" ? target.report_id : target.view);

const Waiting = ({ count }: { readonly count: number }) => {
  const { t } = useWords(REPORT_WORDS);
  const label = fill(t("reports.row.waiting"), { n: count });
  return (
    <span className={styles.rowWaiting} title={label} aria-label={label}>
      {count}
    </span>
  );
};

const EntryRow = ({ report, onChoose }: { readonly report: ReportSummary; readonly onChoose: () => void }) => {
  const { t } = useWords(REPORT_WORDS);
  const navigate = useNavigation();
  const name = entryName(report);
  const title = versionTitle(report.latest?.title ?? "", t("reports.untitled"));
  const waiting = waitingVersions(report);
  return (
    <button
      type="button"
      className={styles.row}
      title={fill(t("reports.row.title"), { name, n: report.version_count, title })}
      data-entry-report={report.id}
      onClick={() => {
        onChoose();
        navigate({ view: "report", report_id: report.id });
      }}
    >
      <span className={styles.rowName}>{name}</span>
      <span className={styles.rowTitle}>{title}</span>
      {waiting > 0 ? <Waiting count={waiting} /> : null}
    </button>
  );
};

interface RecentProps {
  readonly target: ViewTarget;
  readonly reports: readonly ReportSummary[];
  readonly fresh: boolean;
  readonly onChoose: () => void;
}

const RecentItem = ({ target, reports, fresh, onChoose }: RecentProps) => {
  const { t } = useWords(REPORT_WORDS);
  const navigate = useNavigation();
  const report = target.view === "report" ? reports.find((item) => item.id === target.report_id) : undefined;
  const waiting = report === undefined ? 0 : waitingVersions(report);
  return (
    <button
      type="button"
      className={styles.menuItem}
      data-recent-item={itemKeyOf(target)}
      onClick={() => {
        onChoose();
        navigate(target);
      }}
    >
      <span className={styles.menuTitle}>{report === undefined ? titleOf(target) : entryName(report)}</span>
      {fresh ? <span className={styles.menuNew}>{t("reports.menu.fresh")}</span> : null}
      {waiting > 0 ? <Waiting count={waiting} /> : null}
    </button>
  );
};

const kindOfClass = (classId: string): ReportKind => {
  if (classId === "review" || classId === "presentation") {
    return classId;
  }
  throw new Error(`the report entry menu belongs to the review or presentation class, not ${classId}`);
};

const ReportEntryMenu = ({ tabId }: ScopeProps) => {
  const { t } = useWords(REPORT_WORDS);
  const kind = kindOfClass(tabId);
  const state = useClassState(kind);
  const reports = useWorld(selectReports);
  const [open, setOpen] = useTabOverlayState(tabId);
  const { entries, waiting } = entryList(reports, kind);
  const target = state?.target ?? null;
  const recent = state?.recent ?? [];
  const fresh = state?.fresh ?? [];
  const current = target?.view === "report" ? reports.find((item) => item.id === target.report_id) : undefined;
  const label = target === null ? t("reports.menu.nothing") : current === undefined ? titleOf(target) : entryName(current);
  const waitingLabel = fill(t("reports.menu.waiting"), { n: waiting });
  const close = (): void => setOpen(false);
  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      align="start"
      trigger={
        <button
          type="button"
          className={styles.entryMenu}
          title={waiting > 0 ? waitingLabel : t("reports.menu.choose")}
          data-entry-menu={kind}
          data-fresh={fresh.length > 0}
        >
          <span className={styles.entryName}>{label}</span>
          {waiting > 0 ? (
            <span className={styles.entryCount} aria-label={waitingLabel}>
              {waiting}
            </span>
          ) : null}
        </button>
      }
    >
      <div className={styles.menuList} data-entry-list={kind}>
        {recent.length === 0 ? null : (
          <section className={styles.menuRecent} aria-label={t("reports.menu.recent")}>
            <h3 className={styles.menuHead}>{t("reports.menu.recent")}</h3>
            {recent.map((item) => (
              <RecentItem key={itemKeyOf(item)} target={item} reports={reports} fresh={fresh.includes(itemKeyOf(item))} onChoose={close} />
            ))}
          </section>
        )}
        <section aria-label={t("reports.menu.all")}>
          <h3 className={styles.menuHead}>{t("reports.menu.all")}</h3>
          {entries.length === 0 ? <p className={styles.menuNone}>{t("reports.menu.none")}</p> : null}
          {entries.map((report) => (
            <EntryRow key={report.id} report={report} onChoose={close} />
          ))}
        </section>
      </div>
    </Popover>
  );
};

export const ReportControls = ({ tabId, children }: ScopeProps & { readonly children?: ReactNode }) => (
  <ControlBar>
    <ReportEntryMenu tabId={tabId} />
    {children}
  </ControlBar>
);
