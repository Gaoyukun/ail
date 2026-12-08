import type { QueryClient } from "@tanstack/query-core";
import { createClock } from "../domain/clock.ts";
import type { ClockGranularity } from "../domain/clock.ts";
import { createDeskCommands, createNavigation } from "../domain/commands.ts";
import type { DeskCommands, Navigation } from "../domain/commands.ts";
import { createDeskClient } from "../domain/desk-client.ts";
import type { AccessMode, DeskClient } from "../domain/desk-client.ts";
import { createDeskState, deskStateFailures } from "../domain/desk-state.ts";
import type { DeskState, DeskStateFailure } from "../domain/desk-state.ts";
import { createDrafts } from "../domain/drafts.ts";
import type { Drafts } from "../domain/drafts.ts";
import { createInteractionStream } from "../domain/interactions.ts";
import type { InteractionStream } from "../domain/interactions.ts";
import { createImplicitPreference } from "../domain/implicit-preference.ts";
import type { ImplicitPreference } from "../domain/implicit-preference.ts";
import { createInvalidation } from "../domain/invalidation.ts";
import { createJobLogs } from "../domain/job-log.ts";
import type { JobLogHandle } from "../domain/job-log.ts";
import { createLiveClient } from "../domain/live.ts";
import type { LiveClient, ReadStore } from "../domain/live.ts";
import type { Platform } from "../domain/ports.ts";
import {
  ChatTabsPreference,
  ColumnsPreference,
  LanguagePreference,
  RecentFoldersPreference,
  RightTabPreference,
  SHELL_PREFERENCES,
  ThemePreference,
} from "../domain/preferences.ts";
import type { DeskStateHandle, JsonValue } from "../domain/desk-state.ts";
import { createDeskQueries, createQueryClient } from "../domain/queries.ts";
import type { DeskQueries } from "../domain/queries.ts";
import { createTextReveal } from "../domain/reveal.ts";
import type { Revealed } from "../domain/reveal.ts";
import { createRouteStore } from "../domain/route-store.ts";
import type { RouteStore } from "../domain/route-store.ts";
import { Capabilities, ReportGet } from "../domain/routes.ts";
import { createTerminalOpener } from "../domain/terminal.ts";
import type { OpenTerminal } from "../domain/terminal.ts";
import { createTranscripts } from "../domain/transcript.ts";
import type { TranscriptHandle } from "../domain/transcript.ts";
import { createWorldStore } from "../domain/world.ts";
import type { WorldStore } from "../domain/world.ts";
import type { SdkHost } from "../sdk/host.ts";
import { followReports } from "./follow.ts";
import { NARROW_QUERY, createLayout } from "./layout.ts";
import type { Layout } from "./layout.ts";
import { createPluginListing, createPluginsStore } from "./plugins.ts";
import type { PluginListing, PluginsStore } from "./plugins.ts";
import { createSdkHost } from "./sdk-host.ts";
import { createSessionTitles } from "./titles.ts";
import type { SessionTitles } from "./titles.ts";
import { followWindowLook } from "./window.ts";
import { createWorkspace, shellModeOf } from "./workspace.ts";
import type { ShellMode, Workspace } from "./workspace.ts";

export const SHELL_BUILD_META = "ail-shell-build";

export interface DeskRuntime {
  readonly accessMode: AccessMode;
  readonly pageBuild: string | null;
  readonly desk: DeskClient;
  readonly live: LiveClient;
  readonly queryClient: QueryClient;
  readonly queries: DeskQueries;
  readonly deskState: DeskState;
  readonly preferenceFailures: ReadStore<readonly DeskStateFailure[]>;
  readonly drafts: Drafts;
  readonly route: RouteStore;
  readonly navigation: Navigation;
  readonly commands: DeskCommands | null;
  readonly world: WorldStore;
  readonly interactions: InteractionStream;
  readonly openTranscript: (sessionId: string) => TranscriptHandle;
  readonly revealOf: (sessionId: string) => ReadStore<Revealed>;
  readonly openJobLog: (jobId: string) => JobLogHandle;
  readonly openTerminal: OpenTerminal | null;
  readonly mode: ShellMode;
  readonly layout: Layout;
  readonly workspace: Workspace;
  readonly rightTab: ImplicitPreference<string>;
  readonly recentFolders: ImplicitPreference<Record<string, string[]>>;
  readonly sessionTitles: SessionTitles;
  readonly theme: ReadStore<string>;
  readonly plugins: PluginsStore;
  readonly pluginListing: ReadStore<PluginListing>;
  readonly sdkHost: SdkHost;
  readonly clock: (granularity: ClockGranularity) => ReadStore<number>;
  readonly media: (query: string) => ReadStore<boolean>;
  readonly frame: Platform["timers"]["frame"];
  readonly log: Platform["log"];
  readonly copy: Platform["copy"];
  readonly openWindow: Platform["openWindow"];
  readonly reload: Platform["reload"];
  readonly hasSelection: () => boolean;
  readonly start: () => void;
  readonly stop: () => void;
}

const memo = <K extends string, T>(create: (key: K) => T): ((key: K) => T) => {
  const made = new Map<K, T>();
  return (key) => {
    const known = made.get(key);
    if (known !== undefined) {
      return known;
    }
    const created = create(key);
    made.set(key, created);
    return created;
  };
};

export const createDeskRuntime = (platform: Platform, accessMode: AccessMode): DeskRuntime => {
  const desk = createDeskClient(platform, accessMode);
  const live = createLiveClient(platform);
  const queryClient = createQueryClient();
  const invalidation = createInvalidation(platform, queryClient, live);
  const queries = createDeskQueries(desk, invalidation.ready);
  const deskState = createDeskState(platform, desk, queryClient, queries);
  const drafts = createDrafts(platform);
  const route = createRouteStore(platform);
  const navigation = createNavigation(route);
  const commands = createDeskCommands(desk);
  const world = createWorldStore({ queryClient, queries, live });
  const interactions = createInteractionStream(live);
  const transcripts = createTranscripts({ desk, live, log: platform.log });
  const revealOf = memo((sessionId: string) => {
    const transcript = transcripts.open(sessionId).store;
    return createTextReveal(
      { subscribe: transcript.subscribe, getState: () => transcript.getState().deltas.flatMap((delta) => delta.segments) },
      platform.timers,
    );
  });
  const jobLogs = createJobLogs({ desk, queryClient, ready: invalidation.ready });
  const clock = memo((granularity: ClockGranularity) => createClock(platform.timers, granularity));
  const media = memo((query: string): ReadStore<boolean> => {
    const port = platform.media(query);
    return Object.freeze({ subscribe: port.subscribe, getState: port.matches });
  });
  const readonly = accessMode === "readonly";
  const implicit = <T extends JsonValue>(handle: DeskStateHandle<T>): ImplicitPreference<T> =>
    createImplicitPreference(platform, deskState, handle, readonly);
  const narrow = media(NARROW_QUERY);
  const mode = shellModeOf(platform.search());
  const layout = createLayout({ narrow, columns: implicit(ColumnsPreference) });
  const rightTab = implicit(RightTabPreference);
  const chatTabs = deskState.store(ChatTabsPreference);
  const plugins = createPluginsStore();
  const rightShown: ReadStore<boolean> = Object.freeze({
    subscribe: (listener: () => void) => {
      const offs = [layout.store.subscribe(listener), layout.columns.subscribe(listener), narrow.subscribe(listener)];
      return () => {
        for (const off of offs) {
          off();
        }
      };
    },
    getState: () => {
      if (mode.kind !== "desk") {
        return mode.kind === "panel";
      }
      return narrow.getState() ? layout.store.getState().screen === "right" : layout.columns.getState().right.open;
    },
  });
  const workspace = createWorkspace({
    accessMode,
    mode,
    route,
    narrow,
    rightShown,
    rightTab,
    chatLimit: Object.freeze({
      subscribe: chatTabs.subscribe,
      getState: () => {
        const value = chatTabs.getState();
        return value.status === "ready" ? value.value : ChatTabsPreference.initial;
      },
    }),
    plugins,
    reportKind: (reportId: string) => world.getState().reports.find((report) => report.id === reportId)?.kind ?? null,
    fetchReportKind: async (reportId: string) => {
      const detail = await queryClient.fetchQuery(
        queries.options(ReportGet, { params: { id: reportId }, query: { limit: 1 }, body: null }),
      );
      return detail.kind;
    },
    toCenter: layout.toCenter,
    log: platform.log,
  });
  const sessionTitles = createSessionTitles({ queryClient, queries, log: platform.log });
  const themeState = deskState.store(ThemePreference);
  const theme: ReadStore<string> = Object.freeze({
    subscribe: themeState.subscribe,
    getState: () => {
      const value = themeState.getState();
      return value.status === "ready" ? value.value : ThemePreference.initial;
    },
  });
  const sdkHost = createSdkHost({
    accessMode,
    deskState,
    log: platform.log,
    world,
    interactions,
    navigation,
    narrow,
    plugins,
  });
  const detach: (() => void)[] = [];

  const start = (): void => {
    live.start();
    workspace.start();
    const language = deskState.store(LanguagePreference);
    const languageOf = (): "zh" | "en" => {
      const lang = language.getState();
      return lang.status === "ready" ? lang.value : LanguagePreference.initial;
    };
    const askTitles = (): void => {
      const state = workspace.store.getState();
      sessionTitles.ask(state.chatFront === null ? state.chats : [...state.chats, state.chatFront]);
    };
    askTitles();
    detach.push(
      workspace.stop,
      workspace.store.subscribe(askTitles),
      platform.document.onKeyDown(layout.onKey),
      followReports({ queryClient, queries, workspace }),
      followWindowLook(platform.document, [workspace.store, world, sessionTitles, plugins, language], () => ({
        workspace: workspace.store.getState(),
        front: workspace.frontTarget(),
        world: world.getState(),
        sessions: sessionTitles.getState(),
        plugins: plugins.getState(),
        language: languageOf(),
      })),
    );
    const apply = (): void => {
      platform.document.setLang(languageOf());
      platform.document.setAttribute("data-theme", theme.getState());
    };
    apply();
    detach.push(language.subscribe(apply), theme.subscribe(apply));
  };

  const stop = (): void => {
    for (const off of detach.splice(0)) {
      off();
    }
    interactions.dispose();
    invalidation.dispose();
    live.stop();
  };

  return Object.freeze({
    accessMode,
    pageBuild: platform.document.meta(SHELL_BUILD_META),
    desk,
    live,
    queryClient,
    queries,
    deskState,
    preferenceFailures: deskStateFailures(deskState, SHELL_PREFERENCES),
    drafts,
    route,
    navigation,
    commands,
    world,
    interactions,
    openTranscript: transcripts.open,
    revealOf,
    openJobLog: jobLogs.open,
    openTerminal: accessMode === "control" ? createTerminalOpener(platform) : null,
    mode,
    layout,
    workspace,
    rightTab,
    recentFolders: implicit(RecentFoldersPreference),
    sessionTitles,
    theme,
    plugins,
    pluginListing: createPluginListing(queryClient, queries),
    sdkHost,
    clock,
    media,
    frame: platform.timers.frame,
    log: platform.log,
    copy: platform.copy,
    openWindow: platform.openWindow,
    reload: platform.reload,
    hasSelection: platform.document.hasSelection,
    start,
    stop,
  });
};

export const bootRuntime = async (platform: Platform): Promise<DeskRuntime> => {
  const probe = createDeskClient(platform, "readonly");
  const capabilities = await probe.call(Capabilities, { params: {}, query: {}, body: null });
  return createDeskRuntime(platform, capabilities.access_mode);
};
