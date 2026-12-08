import { QueryObserver } from "@tanstack/query-core";
import type { QueryClient } from "@tanstack/query-core";
import { createStore } from "zustand/vanilla";
import type { DeskClient, OutputOf } from "./desk-client.ts";
import { describeError } from "./errors.ts";
import type { ErrorSummary } from "./errors.ts";
import type { DeskQueryKey } from "./invalidation.ts";
import type { ReadStore } from "./live.ts";
import type { JobState } from "./model.ts";
import { JobLog } from "./routes.ts";

export const JOB_LOG_LINES = 200;
export const OLDER_WINDOW_BYTES = 16 * 1024;

const FINAL_STATES: readonly JobState[] = Object.freeze(["exited", "killed", "lost"]);

type LogPage = OutputOf<typeof JobLog>;

export interface LogLines {
  readonly lines: readonly string[];
  readonly open: boolean;
}

export interface JobLogState extends LogLines {
  readonly status: "loading" | "ready" | "error";
  readonly error: ErrorSummary | null;
  readonly first: number;
  readonly start: number;
  readonly end: number;
  readonly olderLoading: boolean;
  readonly olderError: ErrorSummary | null;
}

export interface JobLogHandle {
  readonly jobId: string;
  readonly store: ReadStore<JobLogState>;
  readonly loadOlder: () => void;
}

export interface JobLogs {
  readonly open: (jobId: string) => JobLogHandle;
}

export type JobLogDeps = Readonly<{
  desk: DeskClient;
  queryClient: QueryClient;
  ready: Promise<void>;
}>;

const INITIAL: JobLogState = Object.freeze({
  status: "loading",
  error: null,
  lines: Object.freeze([]),
  open: false,
  first: 0,
  start: 0,
  end: 0,
  olderLoading: false,
  olderError: null,
});

export const appendText = (current: LogLines, text: string): LogLines => {
  if (text === "") {
    return current;
  }
  const parts = text.split("\n");
  const closes = text.endsWith("\n");
  if (closes) {
    parts.pop();
  }
  const last = current.open ? current.lines.at(-1) : undefined;
  const lines =
    last === undefined
      ? [...current.lines, ...parts]
      : [...current.lines.slice(0, -1), `${last}${parts[0] ?? ""}`, ...parts.slice(1)];
  return { lines, open: !closes };
};

export const prependText = (
  current: Pick<JobLogState, "lines" | "first">,
  head: string,
): Pick<JobLogState, "lines" | "first"> => {
  if (head === "") {
    return current;
  }
  const parts = head.split("\n");
  const fragment = parts.pop() ?? "";
  const [firstLine, ...rest] = current.lines;
  const joined = fragment === "" || firstLine === undefined ? current.lines : [`${fragment}${firstLine}`, ...rest];
  const added = fragment !== "" && firstLine === undefined ? [...parts, fragment] : parts;
  return { lines: [...added, ...joined], first: current.first - added.length };
};

export const cutTail = (text: string, bytes: number): { readonly kept: string; readonly cut: string } => {
  if (bytes === 0) {
    return { kept: text, cut: "" };
  }
  const encoded = new TextEncoder().encode(text);
  if (bytes > encoded.length) {
    throw new RangeError(`cannot cut ${bytes} bytes off ${encoded.length} bytes of log text`);
  }
  const decoder = new TextDecoder();
  const at = encoded.length - bytes;
  return { kept: decoder.decode(encoded.subarray(0, at)), cut: decoder.decode(encoded.subarray(at)) };
};

export const textPrefix = (current: LogLines, length: number): string => {
  let text = "";
  for (const [index, line] of current.lines.entries()) {
    if (text.length >= length) {
      break;
    }
    text += index < current.lines.length - 1 || !current.open ? `${line}\n` : line;
  }
  return text.slice(0, length);
};

interface Run {
  readonly controller: AbortController;
  off: () => void;
  finished: boolean;
}

interface OlderPage {
  readonly start: number;
  readonly text: string;
  readonly cut: string;
}

const createHandle = ({ desk, queryClient, ready }: JobLogDeps, jobId: string): JobLogHandle => {
  const store = createStore<JobLogState>(() => INITIAL);
  const queryKey: DeskQueryKey = [JobLog.path, { id: jobId }, "follow"];
  let run: Run | null = null;
  let users = 0;

  const read = (query: { readonly offset?: number; readonly limit: number }, signal: AbortSignal): Promise<LogPage> =>
    desk.call(JobLog, { params: { id: jobId }, query, body: null, signal });

  const finishedBy = (page: LogPage): boolean => FINAL_STATES.includes(page.state) && !page.has_more;

  const loadTail = async (current: Run, signal: AbortSignal): Promise<number> => {
    const page = await read({ limit: JOB_LOG_LINES }, signal);
    if (run !== current) {
      return page.next_offset;
    }
    current.finished = finishedBy(page);
    store.setState({
      ...appendText(INITIAL, page.text),
      status: "ready",
      error: null,
      first: 0,
      start: page.offset,
      end: page.next_offset,
    });
    return page.next_offset;
  };

  const continueFrom = async (current: Run, signal: AbortSignal): Promise<number> => {
    let at = store.getState().end;
    while (!current.finished) {
      const page = await read({ offset: at, limit: JOB_LOG_LINES }, signal);
      const now = store.getState();
      if (run !== current || now.end !== page.offset) {
        return now.end;
      }
      current.finished = finishedBy(page);
      store.setState({ ...appendText(now, page.text), end: page.next_offset, error: null });
      at = page.next_offset;
      if (!page.has_more) {
        break;
      }
    }
    return at;
  };

  const follow = async (current: Run, signal: AbortSignal): Promise<number> => {
    await ready;
    try {
      return store.getState().status === "ready" ? await continueFrom(current, signal) : await loadTail(current, signal);
    } catch (error) {
      if (signal.aborted || run !== current) {
        throw error;
      }
      const summary = describeError(error);
      store.setState((state) => (state.status === "ready" ? { error: summary } : { status: "error", error: summary }));
      return store.getState().end;
    }
  };

  const olderPage = async (start: number, signal: AbortSignal): Promise<OlderPage> => {
    for (let window = OLDER_WINDOW_BYTES; ; window *= 2) {
      const from = Math.max(0, start - window);
      let at = from;
      if (from > 0) {
        const probe = await read({ offset: from, limit: 1 }, signal);
        if (probe.next_offset >= start) {
          continue;
        }
        at = probe.next_offset;
      }
      const lineStart = at;
      let text = "";
      while (at < start) {
        const page = await read({ offset: at, limit: JOB_LOG_LINES }, signal);
        if (page.next_offset <= at) {
          throw new Error(`reading the log of job ${jobId} from byte ${at} returned nothing before byte ${start}`);
        }
        text += page.text;
        at = page.next_offset;
      }
      const { kept, cut } = cutTail(text, at - start);
      return { start: lineStart, text: kept, cut };
    }
  };

  const loadOlder = (): void => {
    const current = run;
    const state = store.getState();
    if (current === null || state.status !== "ready" || state.start === 0 || state.olderLoading) {
      return;
    }
    const start = state.start;
    store.setState({ olderLoading: true, olderError: null });
    olderPage(start, current.controller.signal).then(
      (page) => {
        const now = store.getState();
        if (run !== current || now.start !== start) {
          return;
        }
        const ours = textPrefix(now, page.cut.length);
        if (!page.cut.startsWith(ours)) {
          throw new Error(
            `the older log of job ${jobId} does not line up at byte ${start}: re-read ${JSON.stringify(page.cut.slice(0, 80))}, shown ${JSON.stringify(ours.slice(0, 80))}; the log is not valid UTF-8 there`,
          );
        }
        store.setState({ ...prependText(now, page.text), start: page.start, olderLoading: false });
      },
    ).catch((error: unknown) => {
      if (run === current) {
        store.setState({ olderLoading: false, olderError: describeError(error) });
      }
    });
  };

  const begin = (): void => {
    const current: Run = { controller: new AbortController(), off: () => undefined, finished: false };
    run = current;
    store.setState(INITIAL, true);
    const observer = new QueryObserver(queryClient, {
      queryKey,
      queryFn: ({ signal }) => follow(current, signal),
      meta: { push: true },
    });
    current.off = observer.subscribe(() => undefined);
  };

  const end = (): void => {
    const current = run;
    if (current === null) {
      return;
    }
    run = null;
    current.controller.abort();
    current.off();
    queryClient.removeQueries({ queryKey, exact: true });
    store.setState(INITIAL, true);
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

  return Object.freeze({
    jobId,
    store: Object.freeze({ subscribe, getState: store.getState }),
    loadOlder,
  });
};

export const createJobLogs = (deps: JobLogDeps): JobLogs => {
  const handles = new Map<string, JobLogHandle>();
  const open = (jobId: string): JobLogHandle => {
    const known = handles.get(jobId);
    if (known !== undefined) {
      return known;
    }
    const created = createHandle(deps, jobId);
    handles.set(jobId, created);
    return created;
  };
  return Object.freeze({ open });
};
