import { QueryClientProvider } from "@tanstack/react-query";
import { createContext, use, useSyncExternalStore } from "react";
import type { ReactNode } from "react";
import type { ClockGranularity } from "../domain/clock.ts";
import type { DeskCommands } from "../domain/commands.ts";
import type { AccessMode } from "../domain/desk-client.ts";
import type { DeskStateHandle, DeskStateValue, JsonValue } from "../domain/desk-state.ts";
import { describeError } from "../domain/errors.ts";
import type { ErrorSummary } from "../domain/errors.ts";
import type { ChatBlock } from "../domain/live-frames.ts";
import type { Connection, LiveViolations, ReadStore } from "../domain/live.ts";
import type { ParsedView, ViewKind, ViewTarget } from "../domain/navigation.ts";
import { LanguagePreference, TimePreference } from "../domain/preferences.ts";
import type { Columns, Language, TimeSetting } from "../domain/preferences.ts";
import { TERMINAL_CONNECTING, acceptsInput, hasEnded } from "../domain/terminal.ts";
import type { OpenTerminal, TerminalIo, TerminalSink, TerminalState, TerminalStatus } from "../domain/terminal.ts";
import type { DeltaSegment, TranscriptHandle, TranscriptState, TurnDelta } from "../domain/transcript.ts";
import { SdkHostContext } from "../sdk/host.ts";
import { NARROW_QUERY } from "./layout.ts";
import type { FocusRequest, Layout, LayoutState, Region, RegionHost, ShellTheme, Side, Viewport } from "./layout.ts";
import { DEFAULT_THEME, diagnosticsOf, resolveTheme } from "./plugins.ts";
import type {
  MountedPlugin,
  PluginDiagnostic,
  PluginSlot,
  PluginsState,
  PluginText,
  PluginView,
  SlotPlace,
  ThemeResolution,
} from "./plugins.ts";
import type { DeskRuntime } from "./runtime.ts";
import { objectTitle } from "./window.ts";
import type { ClassState, ShellMode, SoloClassId, Workspace, WorkspaceState } from "./workspace.ts";

export type {
  ChatBlock,
  ClassState,
  ClockGranularity,
  Columns,
  Connection,
  DeltaSegment,
  DeskCommands,
  ErrorSummary,
  FocusRequest,
  Language,
  LayoutState,
  MountedPlugin,
  ParsedView,
  PluginDiagnostic,
  PluginSlot,
  PluginsState,
  PluginText,
  PluginView,
  Region,
  RegionHost,
  ShellMode,
  ShellTheme,
  Side,
  SlotPlace,
  SoloClassId,
  TerminalIo,
  TerminalSink,
  TerminalState,
  TerminalStatus,
  ThemeResolution,
  TimeSetting,
  TranscriptHandle,
  TranscriptState,
  TurnDelta,
  ViewKind,
  ViewTarget,
  Viewport,
  WorkspaceState,
};

export { DEFAULT_THEME, NARROW_QUERY, TERMINAL_CONNECTING, acceptsInput, describeError, diagnosticsOf, hasEnded };

export { COLUMN_MIN, REGIONS } from "./layout.ts";

export { NEW_CHAT, RECENT_LIMIT, chatTabId, pageTabId, rightTabId, soloClassOf } from "./workspace.ts";

export { formatViewHash, itemKeyOf } from "../domain/navigation.ts";

const RuntimeContext = createContext<DeskRuntime | null>(null);

const NO_FOLDERS: readonly string[] = Object.freeze([]);

export const DeskRuntimeProvider = ({ runtime, children }: { readonly runtime: DeskRuntime; readonly children: ReactNode }) => (
  <RuntimeContext value={runtime}>
    <SdkHostContext value={runtime.sdkHost}>
      <QueryClientProvider client={runtime.queryClient}>{children}</QueryClientProvider>
    </SdkHostContext>
  </RuntimeContext>
);

export const useRuntime = (): DeskRuntime => {
  const runtime = use(RuntimeContext);
  if (runtime === null) {
    throw new Error("useRuntime is called outside DeskRuntimeProvider");
  }
  return runtime;
};

export const useStore = <T,>(store: ReadStore<T>): T => useSyncExternalStore(store.subscribe, store.getState);

export const useAccessMode = (): AccessMode => useRuntime().accessMode;

export const usePageBuild = (): string | null => useRuntime().pageBuild;

export const useConnection = (): Connection => useStore(useRuntime().live.connection);

export const useLiveViolations = (): LiveViolations => useStore(useRuntime().live.violations);

export const useDeskState = <T extends JsonValue>(handle: DeskStateHandle<T>): DeskStateValue<T> =>
  useStore(useRuntime().deskState.store(handle));

const readyOr = <T extends JsonValue>(value: DeskStateValue<T>, handle: DeskStateHandle<T>): T =>
  value.status === "ready" ? value.value : handle.initial;

export const useLanguage = (): Language => readyOr(useDeskState(LanguagePreference), LanguagePreference);

export const useTimeSetting = (): TimeSetting => readyOr(useDeskState(TimePreference), TimePreference);

export const useClockStore = (granularity: ClockGranularity): number => useStore(useRuntime().clock(granularity));

export const useMediaStore = (query: string): boolean => useStore(useRuntime().media(query));

export const useRouteStore = (): ParsedView => useStore(useRuntime().route);

export const useNavigate = (): ((target: ViewTarget) => void) => useRuntime().route.navigate;

export const useTranscript = (sessionId: string): { readonly handle: TranscriptHandle; readonly state: TranscriptState } => {
  const handle = useRuntime().openTranscript(sessionId);
  return { handle, state: useStore(handle.store) };
};

export const useRevealed = (sessionId: string, segmentId: number, length: number): number => {
  const reveal = useRuntime().revealOf(sessionId);
  return useSyncExternalStore(reveal.subscribe, () => Math.min(length, reveal.getState()[segmentId] ?? length));
};

export const useOpenTerminal = (): OpenTerminal => {
  const open = useRuntime().openTerminal;
  if (open === null) {
    throw new Error("terminal io does not exist on the readonly runtime");
  }
  return open;
};

export const useDeskCommands = (): DeskCommands => {
  const commands = useRuntime().commands;
  if (commands === null) {
    throw new Error("DeskCommands do not exist on the readonly runtime");
  }
  return commands;
};

const useSelected = <S, T>(store: ReadStore<S>, select: (state: S) => T): T =>
  useSyncExternalStore(store.subscribe, () => select(store.getState()));

export const useLayout = (): Layout => useRuntime().layout;

export const useLayoutState = <T,>(select: (state: LayoutState) => T): T => useSelected(useRuntime().layout.store, select);

export const useWorkspace = (): Workspace => useRuntime().workspace;

export const useWorkspaceState = <T,>(select: (state: WorkspaceState) => T): T =>
  useSelected(useRuntime().workspace.store, select);

export const useClassState = (classId: string): ClassState | undefined =>
  useWorkspaceState((state) => state.classes[classId]);

export const useShellMode = (): ShellMode => useRuntime().mode;

export const useColumns = (): Columns => useStore(useRuntime().layout.columns);

export const useRightTab = (): string => useStore(useRuntime().rightTab);

export const useRecentFolders = (client: string): readonly string[] => {
  const recent = useStore(useRuntime().recentFolders);
  return recent[client] ?? NO_FOLDERS;
};

export const useTargetTitle = (target: ViewTarget): string | null => {
  const runtime = useRuntime();
  const language = useLanguage();
  const world = useStore(runtime.world);
  const sessions = useStore(runtime.sessionTitles);
  const plugins = useStore(runtime.plugins);
  return objectTitle(target, { world, sessions, plugins, language });
};

export const useSessionTitle = (sessionId: string): string | null | undefined => {
  const titles = useRuntime().sessionTitles;
  return useSyncExternalStore(titles.subscribe, () => titles.getState()[sessionId]);
};

export const RuntimeScope = ({ runtime, children }: { readonly runtime: DeskRuntime; readonly children: ReactNode }) => (
  <RuntimeContext value={runtime}>{children}</RuntimeContext>
);

export const useViewport = (): Viewport => (useMediaStore(NARROW_QUERY) ? "narrow" : "desktop");

export const usePlugins = <T,>(select: (state: PluginsState) => T): T => useSelected(useRuntime().plugins, select);

export const useThemeChoice = (): string => useStore(useRuntime().theme);

export const useThemeResolution = (): ThemeResolution => {
  const preference = useThemeChoice();
  const state = usePlugins((current) => current);
  return resolveTheme(preference, state);
};
