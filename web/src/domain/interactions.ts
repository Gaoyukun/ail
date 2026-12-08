import { createStore } from "zustand/vanilla";
import type { InteractionFrame } from "./live-frames.ts";
import type { LiveClient, ReadStore } from "./live.ts";
import type { DomainInteraction, InteractionWindow, ResyncMark } from "./model.ts";

export type { InteractionWindow, ResyncMark };

export const INTERACTION_WINDOW = 200;

export interface InteractionStream extends ReadStore<InteractionWindow> {
  readonly dispose: () => void;
}

const withinWindow = (window: InteractionWindow, entry: DomainInteraction | ResyncMark): InteractionWindow => {
  const next = [...window, entry];
  return next.length > INTERACTION_WINDOW ? next.slice(next.length - INTERACTION_WINDOW) : next;
};

const toInteraction = ({ seq, at, kind, from, to, goal_id, detail }: InteractionFrame): DomainInteraction => ({
  seq,
  at,
  kind,
  from,
  to,
  goal_id,
  detail,
});

export const createInteractionStream = (live: Pick<LiveClient, "connection" | "onInteraction">): InteractionStream => {
  const store = createStore<InteractionWindow>(() => Object.freeze([]));
  let epoch = live.connection.getState().epoch;

  const offInteraction = live.onInteraction((frame) => {
    store.setState(withinWindow(store.getState(), toInteraction(frame)), true);
  });

  const offConnection = live.connection.subscribe(() => {
    const next = live.connection.getState().epoch;
    if (next === epoch) {
      return;
    }
    const reconnected = epoch > 0;
    epoch = next;
    if (reconnected) {
      store.setState(withinWindow(store.getState(), { kind: "resync", epoch: next }), true);
    }
  });

  return Object.freeze({
    subscribe: store.subscribe,
    getState: store.getState,
    dispose: () => {
      offInteraction();
      offConnection();
    },
  });
};
