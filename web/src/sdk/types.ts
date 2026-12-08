import type { ReactNode } from "react";
import type { Navigation } from "../domain/model.ts";

export type {
  AccessMode,
  Client,
  Connection,
  DomainInteraction,
  EntityRef,
  Goal,
  GoalDetail,
  InteractionKind,
  InteractionWindow,
  Job,
  Navigation,
  QueueEvent,
  ReportSummary,
  Session,
  ViewTarget,
  Viewport,
  Workflow,
  WorkflowEdge,
  WorldSnapshot,
} from "../domain/model.ts";

export type WriteCommands = Readonly<Record<never, never>>;

export interface Commands {
  readonly navigation: Navigation;
  readonly write: WriteCommands;
}

export interface SdkError {
  readonly code: string;
  readonly message: string;
}

export interface SchemaLike<T> {
  readonly parse: (value: unknown) => T;
}

export type PluginStateSaved<T> = { readonly ok: true } | { readonly ok: false; readonly conflict: T };

export type PluginStateValue<T> =
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: SdkError }
  | { readonly status: "ready"; readonly value: T; readonly save: ((value: T) => Promise<PluginStateSaved<T>>) | null };

export interface ThreeScreenProps {
  readonly left: ReactNode;
  readonly center: ReactNode;
  readonly right: ReactNode;
}
