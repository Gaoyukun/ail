import { createStore } from "zustand/vanilla";
import { ContractError, issuesOf } from "./errors.ts";
import type { ContractIssue } from "./errors.ts";
import { LiveFrame } from "./live-frames.ts";
import type { BlocksFrame, CaughtUpFrame, ChangedFrame, DeltaFrame, ErrorFrame, InteractionFrame } from "./live-frames.ts";
import type { Connection } from "./model.ts";
import type { Platform, SocketFrame, SocketPort, TimerHandle } from "./ports.ts";

export type { Connection };

export const LIVE_PATH = "/api/live";
export const LIVE_STALE_MS = 45_000;
export const LIVE_BACKOFF_MS = 1_000;
export const LIVE_BACKOFF_MAX_MS = 30_000;

export interface ReadStore<T> {
  readonly subscribe: (listener: () => void) => () => void;
  readonly getState: () => T;
}

export interface LiveViolations {
  readonly count: number;
  readonly last: ContractError | null;
}

export interface WatchSink {
  readonly blocks: (frame: BlocksFrame) => void;
  readonly caughtUp: (frame: CaughtUpFrame) => void;
  readonly delta: (frame: DeltaFrame) => void;
  readonly error: (frame: ErrorFrame) => void;
}

export interface LiveClient {
  readonly connection: ReadStore<Connection>;
  readonly violations: ReadStore<LiveViolations>;
  readonly onChanged: (listener: (frame: ChangedFrame) => void) => () => void;
  readonly onInteraction: (listener: (frame: InteractionFrame) => void) => () => void;
  readonly watch: (sessionId: string, afterSeq: number, sink: WatchSink) => () => void;
  readonly start: () => void;
  readonly stop: () => void;
}

interface Watch {
  readonly sessionId: string;
  readonly sink: WatchSink;
  afterSeq: number;
  wireId: number | null;
}

const frameType = (raw: unknown): string =>
  raw !== null && typeof raw === "object" && "t" in raw && typeof raw.t === "string" ? raw.t : "(no t)";

export const createLiveClient = (platform: Pick<Platform, "socket" | "timers" | "log">): LiveClient => {
  const { timers, log } = platform;
  const connection = createStore<Connection>(() => ({ status: "closed", accessMode: null, shellBuild: null, epoch: 0 }));
  const violations = createStore<LiveViolations>(() => ({ count: 0, last: null }));
  const changedListeners = new Set<(frame: ChangedFrame) => void>();
  const interactionListeners = new Set<(frame: InteractionFrame) => void>();
  const watches = new Map<number, Watch>();
  let nextLocalId = 0;
  let nextWireId = 0;
  let socket: SocketPort | null = null;
  let generation = 0;
  let attempt = 0;
  let running = false;
  let staleTimer: TimerHandle | null = null;
  let retryTimer: TimerHandle | null = null;

  const isOpen = (): boolean => socket !== null && connection.getState().status === "open";

  const send = (frame: object): void => {
    if (socket === null) {
      throw new Error(`cannot send ${JSON.stringify(frame)}: /api/live is not connected`);
    }
    socket.send(JSON.stringify(frame));
  };

  const subscribe = (watch: Watch): void => {
    const wireId = nextWireId;
    nextWireId += 1;
    watch.wireId = wireId;
    send({ t: "watch", watch_id: wireId, session_id: watch.sessionId, after_seq: watch.afterSeq });
  };

  const byWireId = (wireId: number): Watch | undefined => [...watches.values()].find((watch) => watch.wireId === wireId);

  const violate = (frame: string, issues: readonly ContractIssue[]): void => {
    const error = new ContractError(`/api/live ${frame}`, issues);
    log("error", "live.contract_violation", { frame, issues });
    violations.setState((state) => ({ count: state.count + 1, last: error }));
  };

  const clearStale = (): void => {
    if (staleTimer !== null) {
      timers.clearTimeout(staleTimer);
      staleTimer = null;
    }
  };

  const scheduleRetry = (code: number, reason: string): void => {
    const delay = Math.min(LIVE_BACKOFF_MS * 2 ** attempt, LIVE_BACKOFF_MAX_MS);
    attempt += 1;
    log("warn", "live.reconnect", { attempt, delay_ms: delay, code, reason });
    retryTimer = timers.setTimeout(() => {
      retryTimer = null;
      connect();
    }, delay);
  };

  const drop = (code: number, reason: string): void => {
    generation += 1;
    clearStale();
    const old = socket;
    socket = null;
    old?.close();
    for (const watch of watches.values()) {
      watch.wireId = null;
    }
    connection.setState({ status: "closed" });
    if (running) {
      scheduleRetry(code, reason);
    }
  };

  const armStale = (current: number): void => {
    clearStale();
    staleTimer = timers.setTimeout(() => {
      if (current === generation) {
        log("warn", "live.stale", { silent_ms: LIVE_STALE_MS });
        drop(0, "no message within 45 s");
      }
    }, LIVE_STALE_MS);
  };

  const dispatch = (frame: LiveFrame): void => {
    switch (frame.t) {
      case "hello":
        attempt = 0;
        connection.setState((state) => ({
          status: "open",
          accessMode: frame.access_mode,
          shellBuild: frame.shell_build,
          epoch: state.epoch + 1,
        }));
        for (const watch of watches.values()) {
          subscribe(watch);
        }
        return;
      case "ping":
        return;
      case "changed":
        for (const listener of changedListeners) {
          listener(frame);
        }
        return;
      case "interaction":
        for (const listener of interactionListeners) {
          listener(frame);
        }
        return;
      case "blocks": {
        const watch = byWireId(frame.watch_id);
        const last = frame.blocks.at(-1);
        if (watch !== undefined && last !== undefined) {
          watch.afterSeq = last.seq;
          watch.sink.blocks(frame);
        }
        return;
      }
      case "caught_up":
        byWireId(frame.watch_id)?.sink.caughtUp(frame);
        return;
      case "delta":
        for (const watch of watches.values()) {
          if (watch.sessionId === frame.session_id && watch.wireId !== null) {
            watch.sink.delta(frame);
          }
        }
        return;
      case "error": {
        const watch = frame.watch_id === null ? undefined : byWireId(frame.watch_id);
        if (watch === undefined) {
          log("error", "live.error", { code: frame.code, message: frame.message, watch_id: frame.watch_id, session_id: frame.session_id });
          return;
        }
        watch.sink.error(frame);
      }
    }
  };

  const receive = (current: number, frame: SocketFrame): void => {
    armStale(current);
    if (typeof frame !== "string") {
      violate("(binary frame)", [{ path: "", message: `a ${frame.byteLength}-byte binary frame; /api/live carries only JSON text frames` }]);
      return;
    }
    let raw: unknown;
    try {
      raw = JSON.parse(frame);
    } catch (error) {
      violate("(not JSON)", [{ path: "", message: String(error) }]);
      return;
    }
    const parsed = LiveFrame.safeParse(raw);
    if (!parsed.success) {
      violate(frameType(raw), issuesOf(parsed.error));
      return;
    }
    dispatch(parsed.data);
  };

  const connect = (): void => {
    generation += 1;
    const current = generation;
    connection.setState({ status: "connecting" });
    socket = platform.socket(LIVE_PATH, {
      open: () => {
        if (current === generation) {
          armStale(current);
        }
      },
      message: (frame) => {
        if (current === generation) {
          receive(current, frame);
        }
      },
      close: (code, reason) => {
        if (current === generation) {
          drop(code, reason);
        }
      },
    });
  };

  const start = (): void => {
    if (running) {
      throw new Error("the live client is already started");
    }
    running = true;
    connect();
  };

  const stop = (): void => {
    running = false;
    if (retryTimer !== null) {
      timers.clearTimeout(retryTimer);
      retryTimer = null;
    }
    drop(1000, "stopped");
  };

  const watch = (sessionId: string, afterSeq: number, sink: WatchSink): (() => void) => {
    const localId = nextLocalId;
    nextLocalId += 1;
    const entry: Watch = { sessionId, sink, afterSeq, wireId: null };
    watches.set(localId, entry);
    if (isOpen()) {
      subscribe(entry);
    }
    return () => {
      if (!watches.delete(localId)) {
        return;
      }
      if (entry.wireId !== null && isOpen()) {
        send({ t: "unwatch", watch_id: entry.wireId });
      }
    };
  };

  const listen =
    <T>(listeners: Set<(frame: T) => void>) =>
    (listener: (frame: T) => void): (() => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    };

  return Object.freeze({
    connection,
    violations,
    onChanged: listen(changedListeners),
    onInteraction: listen(interactionListeners),
    watch,
    start,
    stop,
  });
};
