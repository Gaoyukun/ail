import { createStore } from "zustand/vanilla";
import type { DeskClient } from "./desk-client.ts";
import { describeError } from "./errors.ts";
import type { ErrorSummary } from "./errors.ts";
import type { BlocksFrame, CaughtUpFrame, ChatBlock, DeltaFrame, ErrorFrame } from "./live-frames.ts";
import type { LiveClient, ReadStore } from "./live.ts";
import type { Platform } from "./ports.ts";
import { SessionBlocks } from "./routes.ts";

export const CLOSED_TURNS_LIMIT = 256;

export type DeltaKind = DeltaFrame["kind"];

export interface DeltaSegment {
  readonly id: number;
  readonly kind: DeltaKind;
  readonly text: string;
}

export interface TurnDelta {
  readonly turn_id: string;
  readonly segments: readonly DeltaSegment[];
}

export interface TranscriptGap {
  readonly expected: number;
  readonly received: number;
}

export type TranscriptStatus = "loading" | "ready" | "error" | "gap";

export interface TranscriptState {
  readonly status: TranscriptStatus;
  readonly blocks: readonly ChatBlock[];
  readonly firstSeq: number | null;
  readonly lastSeq: number;
  readonly hasOlder: boolean;
  readonly olderLoading: boolean;
  readonly olderError: ErrorSummary | null;
  readonly deltas: readonly TurnDelta[];
  readonly error: ErrorSummary | null;
  readonly gap: TranscriptGap | null;
}

export interface TranscriptHandle {
  readonly sessionId: string;
  readonly store: ReadStore<TranscriptState>;
  readonly loadOlder: () => void;
  readonly reload: () => void;
}

export interface Transcripts {
  readonly open: (sessionId: string) => TranscriptHandle;
}

export type TranscriptDeps = Readonly<{
  desk: DeskClient;
  live: Pick<LiveClient, "watch" | "connection">;
  log: Platform["log"];
}>;

const INITIAL: TranscriptState = Object.freeze({
  status: "loading",
  blocks: Object.freeze([]),
  firstSeq: null,
  lastSeq: 0,
  hasOlder: false,
  olderLoading: false,
  olderError: null,
  deltas: Object.freeze([]),
  error: null,
  gap: null,
});

interface Run {
  readonly controller: AbortController;
  readonly closed: Set<string>;
  readonly offConnection: () => void;
  unwatch: (() => void) | null;
  epoch: number;
  segment: number;
}

const firstBreak = (blocks: readonly ChatBlock[], expected: number): TranscriptGap | null => {
  let next = expected;
  for (const block of blocks) {
    if (block.seq !== next) {
      return { expected: next, received: block.seq };
    }
    next += 1;
  }
  return null;
};

const turnsOf = (blocks: readonly ChatBlock[]): Set<string> => new Set(blocks.map((block) => block.turn_id));

const createHandle = (deps: TranscriptDeps, sessionId: string): TranscriptHandle => {
  const { desk, live, log } = deps;
  const store = createStore<TranscriptState>(() => INITIAL);
  let run: Run | null = null;
  let users = 0;

  const close = (current: Run, turns: Iterable<string>): void => {
    for (const turn of turns) {
      current.closed.delete(turn);
      current.closed.add(turn);
    }
    for (const turn of current.closed) {
      if (current.closed.size <= CLOSED_TURNS_LIMIT) {
        break;
      }
      current.closed.delete(turn);
    }
  };

  const halt = (current: Run): void => {
    current.unwatch?.();
    current.unwatch = null;
  };

  const breakOff = (current: Run, gap: TranscriptGap): void => {
    log("error", "transcript.gap", { session_id: sessionId, expected: gap.expected, received: gap.received });
    halt(current);
    store.setState({ status: "gap", gap, deltas: INITIAL.deltas });
  };

  const onBlocks = (current: Run, frame: BlocksFrame): void => {
    const state = store.getState();
    if (run !== current || state.status !== "ready") {
      return;
    }
    const gap = firstBreak(frame.blocks, state.lastSeq + 1);
    if (gap !== null) {
      breakOff(current, gap);
      return;
    }
    const turns = turnsOf(frame.blocks);
    close(current, turns);
    const blocks = [...state.blocks, ...frame.blocks];
    store.setState({
      blocks,
      firstSeq: state.firstSeq ?? frame.blocks[0]?.seq ?? null,
      lastSeq: blocks.at(-1)?.seq ?? state.lastSeq,
      deltas: state.deltas.filter((delta) => !turns.has(delta.turn_id)),
    });
  };

  const onDelta = (current: Run, frame: DeltaFrame): void => {
    const state = store.getState();
    if (run !== current || state.status !== "ready" || current.closed.has(frame.turn_id)) {
      return;
    }
    const segment = (): DeltaSegment => {
      current.segment += 1;
      return { id: current.segment, kind: frame.kind, text: frame.text };
    };
    const index = state.deltas.findIndex((delta) => delta.turn_id === frame.turn_id);
    const turn = state.deltas[index];
    if (turn === undefined) {
      store.setState({ deltas: [...state.deltas, { turn_id: frame.turn_id, segments: [segment()] }] });
      return;
    }
    const last = turn.segments.at(-1);
    const segments =
      last?.kind === frame.kind
        ? turn.segments.with(-1, { ...last, text: `${last.text}${frame.text}` })
        : [...turn.segments, segment()];
    store.setState({ deltas: state.deltas.with(index, { turn_id: frame.turn_id, segments }) });
  };

  const onCaughtUp = (current: Run, frame: CaughtUpFrame): void => {
    const state = store.getState();
    if (run !== current || state.status !== "ready" || frame.seq >= state.lastSeq) {
      return;
    }
    log("warn", "transcript.rewound", { session_id: sessionId, caught_up: frame.seq, last_seq: state.lastSeq });
    restart();
  };

  const onError = (current: Run, frame: ErrorFrame): void => {
    if (run !== current) {
      return;
    }
    log("error", "transcript.watch_failed", { session_id: sessionId, code: frame.code, message: frame.message });
    halt(current);
    store.setState({ status: "error", error: { code: frame.code, message: frame.message }, deltas: INITIAL.deltas });
  };

  const follow = (current: Run): void => {
    current.unwatch = live.watch(sessionId, store.getState().lastSeq, {
      blocks: (frame) => onBlocks(current, frame),
      caughtUp: (frame) => onCaughtUp(current, frame),
      delta: (frame) => onDelta(current, frame),
      error: (frame) => onError(current, frame),
    });
  };

  const loadTail = async (current: Run): Promise<void> => {
    try {
      const page = await desk.call(SessionBlocks, {
        params: { id: sessionId },
        query: { tail: true },
        body: null,
        signal: current.controller.signal,
      });
      if (run !== current) {
        return;
      }
      const first = page.items[0];
      const gap = first === undefined ? null : firstBreak(page.items, first.seq);
      if (gap !== null) {
        breakOff(current, gap);
        return;
      }
      close(current, turnsOf(page.items));
      store.setState({
        status: "ready",
        blocks: page.items,
        firstSeq: first?.seq ?? null,
        lastSeq: page.items.at(-1)?.seq ?? 0,
        hasOlder: page.has_more,
      });
      follow(current);
    } catch (error) {
      if (run === current) {
        store.setState({ status: "error", error: describeError(error) });
      }
    }
  };

  const begin = (): void => {
    const current: Run = {
      controller: new AbortController(),
      closed: new Set(),
      offConnection: live.connection.subscribe(() => {
        const { epoch } = live.connection.getState();
        if (epoch !== current.epoch) {
          current.epoch = epoch;
          if (run === current && store.getState().deltas.length > 0) {
            store.setState({ deltas: INITIAL.deltas });
          }
        }
      }),
      unwatch: null,
      epoch: live.connection.getState().epoch,
      segment: 0,
    };
    run = current;
    store.setState(INITIAL, true);
    void loadTail(current);
  };

  const end = (): void => {
    const current = run;
    if (current === null) {
      return;
    }
    run = null;
    current.controller.abort();
    current.offConnection();
    halt(current);
    store.setState(INITIAL, true);
  };

  const restart = (): void => {
    end();
    begin();
  };

  const subscribe = (listener: () => void): (() => void) => {
    const off = store.subscribe(listener);
    users += 1;
    if (users === 1) {
      begin();
    }
    let active = true;
    return () => {
      if (!active) {
        return;
      }
      active = false;
      off();
      users -= 1;
      if (users === 0) {
        end();
      }
    };
  };

  const loadOlder = (): void => {
    const current = run;
    const state = store.getState();
    if (current === null || state.status !== "ready" || !state.hasOlder || state.olderLoading || state.firstSeq === null) {
      return;
    }
    const firstSeq = state.firstSeq;
    store.setState({ olderLoading: true, olderError: null });
    desk
      .call(SessionBlocks, {
        params: { id: sessionId },
        query: { before_seq: firstSeq },
        body: null,
        signal: current.controller.signal,
      })
      .then(
        (page) => {
          const now = store.getState();
          if (run !== current || now.status !== "ready") {
            return;
          }
          const first = page.items[0];
          const gap = first === undefined ? null : firstBreak([...page.items, ...now.blocks.slice(0, 1)], first.seq);
          if (gap !== null) {
            breakOff(current, gap);
            return;
          }
          close(current, turnsOf(page.items));
          store.setState({
            blocks: [...page.items, ...now.blocks],
            firstSeq: first?.seq ?? firstSeq,
            hasOlder: first === undefined ? false : page.has_more,
            olderLoading: false,
          });
        },
        (error: unknown) => {
          if (run === current) {
            store.setState({ olderLoading: false, olderError: describeError(error) });
          }
        },
      );
  };

  const reload = (): void => {
    if (run !== null) {
      restart();
    }
  };

  return Object.freeze({
    sessionId,
    store: Object.freeze({ subscribe, getState: store.getState }),
    loadOlder,
    reload,
  });
};

export const createTranscripts = (deps: TranscriptDeps): Transcripts => {
  const handles = new Map<string, TranscriptHandle>();
  const open = (sessionId: string): TranscriptHandle => {
    const known = handles.get(sessionId);
    if (known !== undefined) {
      return known;
    }
    const created = createHandle(deps, sessionId);
    handles.set(sessionId, created);
    return created;
  };
  return Object.freeze({ open });
};
