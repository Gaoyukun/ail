import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient } from "@tanstack/query-core";
import type { ReportSummary } from "../domain/model.ts";
import type { ViewTarget } from "../domain/navigation.ts";
import type { DeskQueries } from "../domain/queries.ts";
import { ReportList } from "../domain/routes.ts";
import { WORLD_PAGE } from "../domain/world.ts";
import type { Workspace } from "./workspace.ts";

export interface ReportFollowDeps {
  readonly queryClient: QueryClient;
  readonly queries: DeskQueries;
  readonly workspace: Pick<Workspace, "store" | "arrive" | "open">;
}

type ReportTarget = Extract<ViewTarget, { readonly view: "report" }>;

interface Held {
  readonly shown: ReportTarget;
  readonly version: number;
}

const latestOf = (report: ReportSummary): number => report.latest?.version ?? 0;

export const waitingInFront = (state: ReturnType<Workspace["store"]["getState"]>, before: readonly ReportSummary[]): Held | null => {
  const shown = state.classes["review"]?.target;
  if (shown?.view !== "report" || !state.visible.includes("review")) {
    return null;
  }
  const latest = before.find((item) => item.id === shown.report_id)?.latest ?? null;
  if (latest?.state !== "waiting" || (shown.version !== undefined && shown.version !== latest.version)) {
    return null;
  }
  return { shown, version: latest.version };
};

export const followReports = ({ queryClient, queries, workspace }: ReportFollowDeps): (() => void) => {
  const observer = new QueryObserver(
    queryClient,
    queries.options(ReportList, { params: {}, query: { tail: true, limit: WORLD_PAGE }, body: null }),
  );
  let baseline: Map<string, number> | null = null;
  let shownBefore: readonly ReportSummary[] = [];
  return observer.subscribe((result) => {
    if (result.status !== "success") {
      return;
    }
    const reports = result.data.items;
    const known = baseline;
    const before = shownBefore;
    baseline = new Map(reports.map((report) => [report.id, Math.max(latestOf(report), known?.get(report.id) ?? 0)]));
    shownBefore = reports;
    if (known === null) {
      return;
    }
    for (const report of reports) {
      const version = latestOf(report);
      if (version > (known.get(report.id) ?? 0)) {
        const held = report.kind === "review" ? waitingInFront(workspace.store.getState(), before) : null;
        if (held !== null && held.shown.report_id === report.id && held.shown.version === undefined) {
          workspace.open({ ...held.shown, version: held.version });
        }
        workspace.arrive({ view: "report", report_id: report.id, version }, report.kind, { holdIfFront: held !== null });
      }
    }
  });
};
