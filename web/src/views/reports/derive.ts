import type { Language, ViewTarget } from "../../runtime/react.tsx";
import type { ReportSummary } from "../../runtime/reads.tsx";
import type { DraftTarget, ReportKind, ReportVersion } from "../../runtime/views.tsx";
import { groupReports } from "../../ui/tone.ts";

export const REPORT_PAGE = 50;

export const VERSION_PAGE = 20;

export const REPORT_KINDS: readonly ReportKind[] = Object.freeze(["review", "presentation"]);

export const fill = (template: string, values: Readonly<Record<string, string | number>>): string =>
  template.replace(/\{(\w+)\}/g, (_whole, key: string) => {
    const value = values[key];
    if (value === undefined) {
      throw new Error(`the words ${JSON.stringify(template)} want {${key}}, which was not given`);
    }
    return String(value);
  });

export interface ReportFilter {
  readonly workflow_id: string;
  readonly session_id: string;
  readonly kind: string;
  readonly waiting: boolean;
}

export const NO_REPORT_FILTER: ReportFilter = Object.freeze({ workflow_id: "", session_id: "", kind: "", waiting: false });

export interface ReportListQuery {
  readonly limit: number;
  readonly workflow_id?: string;
  readonly session_id?: string;
  readonly kind?: ReportKind;
  readonly waiting?: true;
}

const isKind = (value: string): value is ReportKind => REPORT_KINDS.some((kind) => kind === value);

export const reportListQuery = (filter: ReportFilter): ReportListQuery => {
  const workflow = filter.workflow_id.trim();
  const session = filter.session_id.trim();
  return {
    limit: REPORT_PAGE,
    ...(workflow === "" ? {} : { workflow_id: workflow }),
    ...(session === "" ? {} : { session_id: session }),
    ...(isKind(filter.kind) ? { kind: filter.kind } : {}),
    ...(filter.waiting ? { waiting: true } : {}),
  };
};

export const entryName = (report: Pick<ReportSummary, "name" | "kind">): string =>
  `${report.name}-${report.kind === "review" ? "R" : "P"}`;

export const waits = (report: Pick<ReportSummary, "kind" | "waiting">): boolean => report.kind === "review" && report.waiting;

export const waitingVersions = (report: Pick<ReportSummary, "kind" | "waiting">): number => (waits(report) ? 1 : 0);

export interface EntryList {
  readonly entries: readonly ReportSummary[];
  readonly waiting: number;
}

export const entryList = (reports: readonly ReportSummary[], kind: ReportKind): EntryList => {
  const entries = groupReports(reports.filter((report) => report.kind === kind)).flatMap((group) => group.reports);
  return { entries, waiting: entries.filter(waits).length };
};

export interface RecallSections {
  readonly waiting: readonly ReportSummary[];
  readonly presentations: readonly ReportSummary[];
  readonly reviews: readonly ReportSummary[];
}

const section = (reports: readonly ReportSummary[]): readonly ReportSummary[] =>
  groupReports(reports).flatMap((group) => group.reports);

export const recallSections = (reports: readonly ReportSummary[]): RecallSections => ({
  waiting: section(reports.filter(waits)),
  presentations: section(reports.filter((report) => !waits(report) && report.kind === "presentation")),
  reviews: section(reports.filter((report) => !waits(report) && report.kind === "review")),
});

export const shownReports = (targets: readonly (ViewTarget | null | undefined)[]): readonly string[] =>
  targets.flatMap((target) => (target?.view === "report" ? [target.report_id] : []));

export type ReplyKind = "answer" | "skip" | "feedback";

export interface Reply {
  readonly key: string;
  readonly kind: ReplyKind;
  readonly text: string | null;
  readonly at: number | null;
}

const textOf = (value: ReportVersion["answer"]): string | null => {
  if (value === null) {
    return null;
  }
  return typeof value === "string" ? value : JSON.stringify(value, null, 2);
};

export const repliesOf = (kind: ReportKind, version: Pick<ReportVersion, "state" | "answer" | "resolved_at" | "feedback">): readonly Reply[] => {
  if (kind === "presentation") {
    return version.feedback.map((item, position) => ({ key: `feedback:${position}`, kind: "feedback", text: item.text, at: item.at }));
  }
  if (version.state === "answered" || version.state === "skipped") {
    const reply: ReplyKind = version.state === "answered" ? "answer" : "skip";
    return [{ key: reply, kind: reply, text: textOf(version.answer), at: version.resolved_at }];
  }
  return [];
};

export const feedbackDraft = (reportId: string, version: number): DraftTarget => `report:${reportId}:${version}`;

export const versionTitle = (title: string, untitled: string): string => (title.trim() === "" ? untitled : title);

export const capitalized = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1);

export const shortId = (id: string): string => id.slice(0, 8);

export const versionQuery = (version: number): { readonly after_seq: number; readonly limit: 1 } => ({
  after_seq: Math.max(version - 1, 0),
  limit: 1,
});

export const versionsQuery = (before: number | null): { readonly tail?: true; readonly before_seq?: number; readonly limit: number } =>
  before === null ? { tail: true, limit: VERSION_PAGE } : { before_seq: before, limit: VERSION_PAGE };

export const reportPageUrl = (page: string, language: Language, style: string | null): string => {
  const params = new URLSearchParams({ lang: language });
  if (style !== null) {
    params.set("style", style);
  }
  return `${page}${page.includes("?") ? "&" : "?"}${params.toString()}`;
};

export const shareBody = (shared: boolean): { readonly shared: boolean } => ({ shared });

export const feedbackBody = (version: number, text: string): { readonly version: number; readonly text: string } => ({ version, text });
