import type { ReadStore } from "../domain/live.ts";
import type { ViewKind, ViewTarget } from "../domain/navigation.ts";
import type { DocumentPort } from "../domain/ports.ts";
import type { Language } from "../domain/preferences.ts";
import type { WorldSnapshot } from "../domain/world.ts";
import type { PluginsState } from "./plugins.ts";
import type { SessionTitleMap } from "./titles.ts";
import { soloClassOf } from "./workspace.ts";
import type { SoloClassId, WorkspaceState } from "./workspace.ts";

export const DESK_TITLE = "aiL";

const STATIC = "/plugins/shell/static";

const ICONS: Readonly<Partial<Record<ViewKind | "review" | "presentation", string>>> = Object.freeze({
  session: `${STATIC}/icons/session.svg`,
  terminal: `${STATIC}/icons/bash.svg`,
  goal: `${STATIC}/icons/goal.svg`,
  journal: `${STATIC}/icons/goal.svg`,
  review: `${STATIC}/kit/review.svg`,
  presentation: `${STATIC}/kit/present.svg`,
});

const NAMES: Readonly<Record<Language, Readonly<Record<ViewKind | "review" | "presentation", string>>>> = Object.freeze({
  zh: {
    goal: "Goal",
    journal: "Journal",
    session: "会话",
    report: "报告",
    review: "-R",
    presentation: "-P",
    job: "作业",
    terminal: "Bash",
    config: "配置",
    telemetry: "观测",
    plugin: "插件",
  },
  en: {
    goal: "Goal",
    journal: "Journal",
    session: "Session",
    report: "Report",
    review: "-R",
    presentation: "-P",
    job: "Job",
    terminal: "Bash",
    config: "Config",
    telemetry: "Telemetry",
    plugin: "Plugin",
  },
});

export interface WindowLook {
  readonly icon: string | null;
  readonly title: string;
}

export interface TitleSources {
  readonly world: WorldSnapshot;
  readonly sessions: SessionTitleMap;
  readonly plugins: PluginsState;
  readonly language: Language;
}

export interface WindowSources extends TitleSources {
  readonly workspace: WorkspaceState;
  readonly front: ViewTarget | null;
}

export const objectTitle = (target: ViewTarget, sources: TitleSources): string | null => {
  switch (target.view) {
    case "session":
      return sources.sessions[target.session_id] ?? target.session_id;
    case "goal":
      return sources.world.goals.find((goal) => goal.id === target.goal_id)?.title ?? target.goal_id;
    case "report": {
      const report = sources.world.reports.find((item) => item.id === target.report_id);
      return report?.latest?.title ?? report?.name ?? target.report_id;
    }
    case "job":
      return sources.world.jobs.find((job) => job.id === target.job_id)?.command ?? target.job_id;
    case "terminal":
      return target.terminal_id;
    case "plugin":
      return (
        sources.plugins.mounted[target.plugin_id]?.views.find((view) => view.id === target.view_id)?.title[sources.language] ??
        target.view_id
      );
    default:
      return null;
  }
};

const kindOf = (target: ViewTarget, world: WorldSnapshot): ViewKind | "review" | "presentation" =>
  target.view === "report" ? (world.reports.find((item) => item.id === target.report_id)?.kind ?? "report") : target.view;

const emptyClassOf = (workspace: WorkspaceState): SoloClassId | null =>
  workspace.mode.kind === "solo" && workspace.mode.classId !== null && workspace.front !== null ? soloClassOf(workspace.front) : null;

export const windowLook = (sources: WindowSources): WindowLook => {
  const { workspace, front } = sources;
  const shown = workspace.page !== null || workspace.mode.kind === "solo" ? front : null;
  if (shown === null) {
    const empty = emptyClassOf(workspace);
    return empty === null ? { icon: null, title: DESK_TITLE } : { icon: ICONS[empty] ?? null, title: NAMES[sources.language][empty] };
  }
  const kind = kindOf(shown, sources.world);
  const name = NAMES[sources.language][kind];
  const title = objectTitle(shown, sources);
  return { icon: ICONS[kind] ?? null, title: title === null ? name : `${name} · ${title}` };
};

export const followWindowLook = (
  document: Pick<DocumentPort, "setIcon" | "setTitle">,
  stores: readonly ReadStore<unknown>[],
  read: () => WindowSources,
): (() => void) => {
  let last: WindowLook | null = null;
  const apply = (): void => {
    const next = windowLook(read());
    if (last?.icon !== next.icon) {
      document.setIcon(next.icon);
    }
    if (last?.title !== next.title) {
      document.setTitle(next.title);
    }
    last = next;
  };
  apply();
  const offs = stores.map((store) => store.subscribe(apply));
  return () => {
    for (const off of offs) {
      off();
    }
    document.setIcon(null);
    document.setTitle(DESK_TITLE);
  };
};
