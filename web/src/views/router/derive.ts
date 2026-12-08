import type { QueueEvent, Session, SessionDetail } from "../../runtime/views.tsx";

export interface QueueGroups {
  readonly pending: readonly QueueEvent[];
  readonly delivered: readonly QueueEvent[];
  readonly dropped: readonly QueueEvent[];
}

export const QUEUE_GROUPS = Object.freeze(["pending", "delivered", "dropped"] as const);

export const queueGroups = (events: readonly QueueEvent[]): QueueGroups => ({
  pending: events.filter((event) => event.state === "pending"),
  delivered: events.filter((event) => event.state === "delivered"),
  dropped: events.filter((event) => event.state === "dropped"),
});

export const queuedEvents = (events: readonly QueueEvent[]): readonly QueueEvent[] =>
  events.filter((event) => event.state === "pending").sort((a, b) => a.id - b.id);

export const ROUTER_SESSION_QUERY = Object.freeze({ owner: "server", limit: 1 } as const);

export const noticeAbout = (event: Pick<QueueEvent, "workflow_id" | "source_ref">): string | null =>
  event.workflow_id === null ? null : event.source_ref === "" ? event.workflow_id : `${event.workflow_id} · ${event.source_ref}`;

export const routerMessageBody = (text: string): { readonly text: string } => ({ text });

export const dropBody = (reason: string): { readonly reason: string } => {
  const trimmed = reason.trim();
  if (trimmed === "") {
    throw new Error("dropping an event needs a reason");
  }
  return { reason: trimmed };
};

export const TAKE_BACK_REASON = "taken back to the composer";

export type RouterBusy = { readonly kind: "send" } | { readonly kind: "take"; readonly event: number } | null;

export const takeable = (event: Pick<QueueEvent, "state" | "source">): boolean => event.state === "pending" && event.source === "user";

export const canTake = (busy: RouterBusy, event: Pick<QueueEvent, "state" | "source">): boolean => busy === null && takeable(event);

export const canSend = (busy: RouterBusy): boolean => busy === null;

export const takenDraft = (summary: string, draft: string): string => (draft.trim() === "" ? summary : `${summary}\n\n${draft}`);

export const lastTurnFailed = (session: Pick<SessionDetail, "turns" | "status">): boolean => {
  const last = session.turns.reduce<SessionDetail["turns"][number] | null>((latest, turn) => (latest === null || turn.seq > latest.seq ? turn : latest), null);
  return session.status === "failed" || last?.outcome === "failed";
};

export const routerConfigurable = (session: Pick<Session, "interactive" | "close_failed" | "config_change" | "configs">): boolean =>
  session.interactive &&
  !session.close_failed &&
  session.configs.length > 0 &&
  !(session.config_change !== null && (session.config_change.status === "queued" || session.config_change.status === "applying"));

export const canRebuild = (session: Pick<Session, "status" | "open_turn" | "close_failed" | "close_sent_at">): boolean =>
  session.status !== "running" && session.open_turn === null && !session.close_failed && session.close_sent_at === null;
