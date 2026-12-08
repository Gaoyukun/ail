import type { QueryClient } from "@tanstack/query-core";
import { createStore } from "zustand/vanilla";
import type { ReadStore } from "../domain/live.ts";
import type { LogFields, LogLevel } from "../domain/ports.ts";
import type { DeskQueries } from "../domain/queries.ts";
import { SessionBlocks } from "../domain/routes.ts";

export const TITLE_SCAN = 50;

export type SessionTitleMap = Readonly<Record<string, string | null>>;

export interface SessionTitles extends ReadStore<SessionTitleMap> {
  readonly ask: (sessionIds: readonly string[]) => void;
}

export interface SessionTitleDeps {
  readonly queryClient: QueryClient;
  readonly queries: DeskQueries;
  readonly log: (level: LogLevel, event: string, fields: LogFields) => void;
}

export const createSessionTitles = ({ queryClient, queries, log }: SessionTitleDeps): SessionTitles => {
  const store = createStore<SessionTitleMap>(() => ({}));
  const asked = new Set<string>();

  const settle = (sessionId: string, title: string | null): void => {
    store.setState({ ...store.getState(), [sessionId]: title }, true);
  };

  const fetchTitle = async (sessionId: string): Promise<string | null> => {
    const page = await queryClient.fetchQuery(
      queries.options(SessionBlocks, { params: { id: sessionId }, query: { after_seq: 0, limit: TITLE_SCAN }, body: null }),
    );
    const first = page.items.find((block) => block.kind === "user_message")?.summary.trim() ?? "";
    return first === "" ? null : first;
  };

  const ask = (sessionIds: readonly string[]): void => {
    for (const sessionId of sessionIds) {
      if (asked.has(sessionId)) {
        continue;
      }
      asked.add(sessionId);
      fetchTitle(sessionId).then(
        (title) => settle(sessionId, title),
        (error: unknown) => {
          log("warn", "session.title_unavailable", { session_id: sessionId, error: String(error) });
          settle(sessionId, null);
        },
      );
    }
  };

  return Object.freeze({ subscribe: store.subscribe, getState: store.getState, ask });
};
