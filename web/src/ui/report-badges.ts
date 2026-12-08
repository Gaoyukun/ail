import type { ReportSummary } from "../runtime/reads.tsx";

export interface ReportBadge {
  readonly review: number;
  readonly presentation: number;
  readonly waiting: number;
}

export const NO_BADGE: ReportBadge = Object.freeze({ review: 0, presentation: 0, waiting: 0 });

export type BadgeKey = `workflow:${string}` | `session:${string}`;

export const hostKey = (report: Pick<ReportSummary, "workflow_id" | "session_id">): BadgeKey | null => {
  if (report.workflow_id !== null) {
    return `workflow:${report.workflow_id}`;
  }
  return report.session_id === null ? null : `session:${report.session_id}`;
};

export const sessionBadge = (
  badges: ReadonlyMap<BadgeKey, ReportBadge>,
  session: { readonly id: string; readonly workflow_id: string | null },
): ReportBadge => badges.get(session.workflow_id === null ? `session:${session.id}` : `workflow:${session.workflow_id}`) ?? NO_BADGE;

export const reportBadges = (
  reports: readonly Pick<ReportSummary, "kind" | "waiting" | "workflow_id" | "session_id">[],
): ReadonlyMap<BadgeKey, ReportBadge> => {
  const index = new Map<BadgeKey, ReportBadge>();
  for (const report of reports) {
    const key = hostKey(report);
    if (key === null) {
      continue;
    }
    const badge = index.get(key) ?? NO_BADGE;
    index.set(key, {
      review: badge.review + (report.kind === "review" ? 1 : 0),
      presentation: badge.presentation + (report.kind === "presentation" ? 1 : 0),
      waiting: badge.waiting + (report.waiting ? 1 : 0),
    });
  }
  return index;
};
