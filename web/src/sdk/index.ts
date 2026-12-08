export const HOST_API_VERSION = "1.1.0";

export const __AIL_UI_SDK_RUNTIME__ = true;

export type {
  AccessMode,
  Client,
  Commands,
  Connection,
  DomainInteraction,
  EntityRef,
  Goal,
  GoalDetail,
  InteractionKind,
  InteractionWindow,
  Job,
  Navigation,
  PluginStateSaved,
  PluginStateValue,
  QueueEvent,
  ReportSummary,
  SchemaLike,
  SdkError,
  Session,
  ThreeScreenProps,
  ViewTarget,
  Viewport,
  Workflow,
  WorkflowEdge,
  WorldSnapshot,
  WriteCommands,
} from "./types.ts";

export { useAccessMode, useCommands, useInteractions, usePluginState, useViewport, useWorld } from "./hooks.ts";

export { CenterRegion, LeftRegion, RightRegion, ThreeScreen } from "./regions.tsx";

export { PluginErrorBoundary } from "./boundary.tsx";
