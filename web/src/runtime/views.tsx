import { useQuery } from "@tanstack/react-query";
import type { DeskStateValue } from "../domain/desk-state.ts";
import type { DraftTarget } from "../domain/drafts.ts";
import {
  ClientAliasPreference,
  FoldPreference,
  HarnessAliasPreference,
  ModelAliasPreference,
  harnessEnabledPreference,
  rememberFolder,
} from "../domain/preferences.ts";
import { useDeskState, useRuntime, useStore } from "./react.tsx";

export type {
  ChatBlockKind,
  Client,
  InboxItem,
  Job,
  JobDetail,
  JobState,
  Machine,
  OriginKind,
  Permission,
  QueueEvent,
  ReportDetail,
  ReportKind,
  ReportState,
  ReportVersion,
  Session,
  SessionConfig,
  SessionDetail,
  SessionOwner,
  SessionStatus,
  SubCall,
  TaskState,
  Terminal,
  Turn,
  TurnInputBlock,
} from "../domain/model.ts";

export type { DraftTarget };

export type Aliases = Readonly<Record<string, string>>;

export type Folds = Readonly<Record<string, boolean>>;

const readyOr = <T,>(value: DeskStateValue<T>, initial: T): T => (value.status === "ready" ? value.value : initial);

export const useFolds = (): Folds => readyOr(useDeskState(FoldPreference), FoldPreference.initial);

export const useModelAliases = (): Aliases => readyOr(useDeskState(ModelAliasPreference), ModelAliasPreference.initial);

export const useHarnessAliases = (): Aliases => readyOr(useDeskState(HarnessAliasPreference), HarnessAliasPreference.initial);

export const useClientAliases = (): Aliases => readyOr(useDeskState(ClientAliasPreference), ClientAliasPreference.initial);

export const useHarnessEnabled = (client: string): DeskStateValue<Readonly<Record<string, boolean>>> =>
  useDeskState(harnessEnabledPreference(client));

export interface Draft {
  readonly text: string;
  readonly current: () => string;
  readonly set: (text: string) => void;
  readonly remove: () => void;
}

export const useDraft = (target: DraftTarget): Draft => {
  const drafts = useRuntime().drafts;
  const text = useStore(drafts.store).entries.find((entry) => entry.target === target)?.text ?? "";
  return {
    text,
    current: () => drafts.text(target),
    set: (next) => drafts.set(target, next),
    remove: () => drafts.remove(target),
  };
};

export type FolderListing =
  | { readonly status: "idle" }
  | { readonly status: "loading" }
  | { readonly status: "error"; readonly error: unknown }
  | { readonly status: "ready"; readonly text: string };

export const useFolderListing = (host: string | null, path: string | null): FolderListing => {
  const commands = useRuntime().commands;
  const query = useQuery({
    queryKey: ["tools/view", host, path],
    enabled: host !== null && path !== null && commands !== null,
    queryFn: async () => {
      if (commands === null || host === null || path === null) {
        throw new Error("listing a folder needs the control runtime, a machine and a path");
      }
      const result = await commands.callTool({ params: {}, query: {}, body: { host, tool: "view", arguments: { path } } });
      const text = result.content.flatMap((part) => (part.type === "text" ? [part.text] : [])).join("\n");
      if (result.is_error) {
        throw new Error(text);
      }
      return text;
    },
  });
  if (host === null || path === null) {
    return { status: "idle" };
  }
  if (query.status === "pending") {
    return { status: "loading" };
  }
  return query.status === "error" ? { status: "error", error: query.error } : { status: "ready", text: query.data };
};

export const useRememberFolder = (): ((client: string, folder: string) => void) => {
  const recent = useRuntime().recentFolders;
  return (client, folder) => recent.commit(rememberFolder(recent.getState(), client, folder));
};

export const useCopy = (): ((text: string) => Promise<void>) => useRuntime().copy;

export const useOpenWindow = (): ((url: string) => void) => useRuntime().openWindow;
