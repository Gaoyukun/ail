import { describe, expect, it } from "vitest";
import { BATCH_WINDOW_MS } from "../../src/domain/invalidation.ts";
import { JOB_LOG_LINES, appendText, cutTail, prependText, textPrefix } from "../../src/domain/job-log.ts";
import type { JobLogHandle, JobLogState } from "../../src/domain/job-log.ts";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import { json } from "../support/http.ts";
import { createLogServer } from "../support/job-log.ts";
import type { LogServer } from "../support/job-log.ts";
import { createFakePlatform, settle } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const lineOf = (n: number): string => `${n % 7 === 0 ? "日志行" : "line"} ${String(n).padStart(4, "0")} of the job log\n`;

const linesFrom = (first: number, last: number): string => {
  let text = "";
  for (let n = first; n <= last; n += 1) {
    text += lineOf(n);
  }
  return text;
};

interface Bench {
  readonly fake: FakePlatform;
  readonly server: LogServer;
  readonly handle: JobLogHandle;
  readonly state: () => JobLogState;
  readonly notify: () => Promise<void>;
  readonly logRequests: () => string[];
  readonly off: () => void;
}

const open = async (initial: string): Promise<Bench> => {
  const fake = createFakePlatform();
  const server = createLogServer("j-1", initial);
  fake.http.handle((request) => server.answer(request) ?? json(404, { code: "NOT_FOUND", message: `no ${request.path}` }));
  const runtime = createDeskRuntime(fake.platform, "readonly");
  runtime.start();
  fake.sockets.last().open();
  fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: "readonly" });
  const handle = runtime.openJobLog("j-1");
  const off = handle.store.subscribe(() => undefined);
  await settle();
  return {
    fake,
    server,
    handle,
    state: handle.store.getState,
    notify: async () => {
      fake.sockets.last().receive({ t: "changed", kind: "jobs", id: "s-1" });
      fake.clock.advance(BATCH_WINDOW_MS);
      await settle();
    },
    logRequests: () => fake.http.paths().filter((path) => path.startsWith("/api/jobs/j-1/log")),
    off: () => {
      off();
      runtime.stop();
    },
  };
};

const shownText = (state: JobLogState): string => textPrefix(state, Number.MAX_SAFE_INTEGER);

describe("f_9_job_log", () => {
  it("f_9_job_log_tail_and_older_pages_join_without_gaps_or_repeats", async () => {
    const full = linesFrom(1, 2000);
    const bench = await open(full);
    const tail = bench.state();
    expect(tail.status).toBe("ready");
    expect(tail.lines).toHaveLength(JOB_LOG_LINES);
    expect(tail.lines[0]).toBe(lineOf(1801).trimEnd());
    expect(tail.end).toBe(new TextEncoder().encode(full).length);
    expect(bench.logRequests()).toEqual([`/api/jobs/j-1/log?limit=${JOB_LOG_LINES}`]);
    const firstKey = tail.first;
    let rounds = 0;
    while (bench.state().start > 0) {
      bench.handle.loadOlder();
      await settle();
      expect(bench.state().olderError).toBeNull();
      rounds += 1;
      expect(rounds).toBeLessThan(20);
    }
    const all = bench.state();
    expect(shownText(all)).toBe(full);
    expect(all.lines).toHaveLength(2000);
    expect(all.first).toBe(firstKey - 1800);
    expect(bench.logRequests().filter((path) => path.includes("limit=1&") || path.endsWith("limit=1")).length).toBeGreaterThan(0);
    bench.off();
  });

  it("f_9_job_log_follows_jobs_notifications_and_extends_the_open_line", async () => {
    const bench = await open("first\nsecond");
    expect(bench.state()).toMatchObject({ lines: ["first", "second"], open: true, start: 0 });
    bench.server.append(" half\nthird\n");
    await bench.notify();
    expect(bench.state()).toMatchObject({ lines: ["first", "second half", "third"], open: false });
    expect(bench.logRequests().at(-1)).toBe(`/api/jobs/j-1/log?offset=12&limit=${JOB_LOG_LINES}`);
    const big = linesFrom(1, 450);
    bench.server.append(big);
    await bench.notify();
    expect(shownText(bench.state())).toBe(`first\nsecond half\nthird\n${big}`);
    expect(bench.state().end).toBe(bench.server.bytes());
    bench.server.end("exited");
    await bench.notify();
    const seen = bench.logRequests().length;
    await bench.notify();
    expect(bench.logRequests()).toHaveLength(seen);
    bench.off();
  });

  it("f_9_job_log_reopens_from_the_tail_after_the_last_reader_leaves", async () => {
    const bench = await open("one\n");
    bench.off();
    expect(bench.state().status).toBe("loading");
    const again = bench.handle.store.subscribe(() => undefined);
    await settle();
    expect(bench.logRequests().filter((path) => path === `/api/jobs/j-1/log?limit=${JOB_LOG_LINES}`)).toHaveLength(2);
    again();
  });

  it("f_9_job_log_an_older_page_that_does_not_line_up_is_an_error", async () => {
    const bench = await open(linesFrom(1, 2000));
    const before = bench.state();
    bench.server.replace(linesFrom(1, 2000).replace("line 1796 ", "line 17960 "));
    bench.handle.loadOlder();
    await settle();
    const after = bench.state();
    expect(after.olderError?.message).toContain("does not line up");
    expect(after.lines).toBe(before.lines);
    expect(after.start).toBe(before.start);
    bench.off();
  });

  it("f_9_job_log_text_helpers_keep_bytes_and_lines", () => {
    expect(appendText({ lines: [], open: false }, "a\nb")).toEqual({ lines: ["a", "b"], open: true });
    expect(appendText({ lines: ["a", "b"], open: true }, "c\n\n")).toEqual({ lines: ["a", "bc", ""], open: false });
    expect(appendText({ lines: ["a"], open: false }, "\n")).toEqual({ lines: ["a", ""], open: false });
    expect(prependText({ lines: ["c", "d"], first: 0 }, "a\nb\n")).toEqual({ lines: ["a", "b", "c", "d"], first: -2 });
    expect(prependText({ lines: ["tail of c", "d"], first: 0 }, "a\nhead of c, ")).toEqual({ lines: ["a", "head of c, tail of c", "d"], first: -1 });
    expect(cutTail("ab日志\n尾\n", 4)).toEqual({ kept: "ab日志\n", cut: "尾\n" });
    expect(() => cutTail("ab", 3)).toThrow(RangeError);
    expect(textPrefix({ lines: ["ab", "cd"], open: true }, 4)).toBe("ab\nc");
  });
});
