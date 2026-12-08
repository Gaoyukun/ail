import { createStore } from "zustand/vanilla";
import type { ChangeKind, ChangedFrame } from "../../src/domain/live-frames.ts";
import type { Connection, LiveClient } from "../../src/domain/live.ts";

export interface FakeLive extends Pick<LiveClient, "connection" | "onChanged"> {
  readonly hello: () => void;
  readonly changed: (kind: ChangeKind, id: string | null) => void;
}

export const createFakeLive = (): FakeLive => {
  const connection = createStore<Connection>(() => ({ status: "connecting", accessMode: null, shellBuild: null, epoch: 0 }));
  const listeners = new Set<(frame: ChangedFrame) => void>();
  return Object.freeze({
    connection,
    onChanged: (listener: (frame: ChangedFrame) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    hello: () =>
      connection.setState((state) => ({ status: "open", accessMode: "control", shellBuild: "build-1", epoch: state.epoch + 1 })),
    changed: (kind: ChangeKind, id: string | null) => {
      for (const listener of [...listeners]) {
        listener({ t: "changed", kind, id });
      }
    },
  });
};
