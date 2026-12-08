import { describe, expect, it } from "vitest";
import { ContractError } from "../../src/domain/errors.ts";
import type { ChangedFrame, InteractionFrame } from "../../src/domain/live-frames.ts";
import { LIVE_PATH, LIVE_STALE_MS, createLiveClient } from "../../src/domain/live.ts";
import type { WatchSink } from "../../src/domain/live.ts";
import { createFakePlatform, eventsOf } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const hello = { t: "hello", shell_build: "build-1", access_mode: "control" } as const;

const started = (): { readonly fake: FakePlatform; readonly live: ReturnType<typeof createLiveClient> } => {
  const fake = createFakePlatform();
  const live = createLiveClient(fake.platform);
  live.start();
  return { fake, live };
};

const connect = (fake: FakePlatform): void => {
  fake.sockets.last().open();
  fake.sockets.last().receive(hello);
};

const block = (seq: number) => ({
  seq,
  turn_id: "turn-1",
  context_epoch: 1,
  kind: "assistant_message",
  origin_kind: null,
  summary: `block ${seq}`,
  content: { text: `block ${seq}` },
  at: seq,
});

const recordingSink = (): { readonly sink: WatchSink; readonly seen: string[] } => {
  const seen: string[] = [];
  const sink: WatchSink = {
    blocks: (frame) => seen.push(`blocks:${frame.blocks.map((item) => item.seq).join(",")}`),
    caughtUp: (frame) => seen.push(`caught_up:${frame.seq}`),
    delta: (frame) => seen.push(`delta:${frame.text}`),
    error: (frame) => seen.push(`error:${frame.code}`),
  };
  return { sink, seen };
};

describe("f_5_live_client", () => {
  it("f_5_live_hello_opens_and_counts_epoch", () => {
    const { fake, live } = started();
    expect(fake.sockets.last().path).toBe(LIVE_PATH);
    expect(live.connection.getState()).toMatchObject({ status: "connecting", epoch: 0 });
    connect(fake);
    expect(live.connection.getState()).toEqual({ status: "open", accessMode: "control", shellBuild: "build-1", epoch: 1 });
  });

  it("f_5_live_frame_off_schema_is_contract_error_and_logged", () => {
    const { fake, live } = started();
    connect(fake);
    fake.sockets.last().receive({ t: "changed", kind: "not-a-kind", id: null });
    fake.sockets.last().receiveText("{not json");
    const violations = live.violations.getState();
    expect(violations.count).toBe(2);
    expect(violations.last).toBeInstanceOf(ContractError);
    const logged = eventsOf(fake.logs(), "live.contract_violation");
    expect(logged.map((entry) => [entry.level, entry.fields["frame"]])).toEqual([
      ["error", "changed"],
      ["error", "(not JSON)"],
    ]);
    expect(live.connection.getState().status).toBe("open");
    expect(fake.sockets.all()).toHaveLength(1);
  });

  it("f_5_live_binary_frame_is_a_contract_violation_and_the_connection_stays", () => {
    const { fake, live } = started();
    connect(fake);
    const changed: ChangedFrame[] = [];
    live.onChanged((frame) => changed.push(frame));
    fake.sockets.last().receiveBytes(new Uint8Array([1, 2, 3]));
    fake.sockets.last().receive({ t: "changed", kind: "jobs", id: null });
    const violations = live.violations.getState();
    expect(violations.count).toBe(1);
    expect(violations.last).toBeInstanceOf(ContractError);
    expect(violations.last?.message).toContain("3-byte binary frame");
    expect(eventsOf(fake.logs(), "live.contract_violation").map((entry) => entry.fields["frame"])).toEqual(["(binary frame)"]);
    expect(live.connection.getState().status).toBe("open");
    expect(fake.sockets.all()).toHaveLength(1);
    expect(changed).toEqual([{ t: "changed", kind: "jobs", id: null }]);
  });

  it("f_5_live_reconnect_backoff_doubles_to_30_s_and_resets_on_hello", () => {
    const { fake, live } = started();
    connect(fake);
    const delays: number[] = [];
    for (let round = 0; round < 7; round += 1) {
      fake.sockets.last().close(1006, "gone");
      expect(live.connection.getState().status).toBe("closed");
      const delay = eventsOf(fake.logs(), "live.reconnect").at(-1)?.fields["delay_ms"];
      if (typeof delay !== "number") {
        throw new Error("live.reconnect was not logged with delay_ms");
      }
      delays.push(delay);
      const before = fake.sockets.all().length;
      fake.clock.advance(delay - 1);
      expect(fake.sockets.all()).toHaveLength(before);
      fake.clock.advance(1);
      expect(fake.sockets.all()).toHaveLength(before + 1);
      expect(live.connection.getState().status).toBe("connecting");
    }
    expect(delays).toEqual([1000, 2000, 4000, 8000, 16000, 30000, 30000]);
    connect(fake);
    expect(live.connection.getState().epoch).toBe(2);
    fake.sockets.last().close(1006, "gone");
    expect(eventsOf(fake.logs(), "live.reconnect").at(-1)?.fields).toMatchObject({ attempt: 1, delay_ms: 1000 });
  });

  it("f_5_live_silence_for_45_s_reconnects", () => {
    const { fake, live } = started();
    connect(fake);
    fake.clock.advance(LIVE_STALE_MS - 1);
    fake.sockets.last().receive({ t: "ping" });
    fake.clock.advance(LIVE_STALE_MS - 1);
    expect(live.connection.getState().status).toBe("open");
    const first = fake.sockets.last();
    fake.clock.advance(1);
    expect(eventsOf(fake.logs(), "live.stale")).toHaveLength(1);
    expect(first.closedByClient()).toBe(true);
    expect(live.connection.getState().status).toBe("closed");
    fake.clock.advance(1000);
    expect(fake.sockets.all()).toHaveLength(2);
    first.receive({ t: "changed", kind: "goals", id: null });
    expect(live.violations.getState().count).toBe(0);
  });

  it("f_5_live_watch_resubscribes_after_reconnect_from_last_seq", () => {
    const { fake, live } = started();
    const { sink, seen } = recordingSink();
    const unwatch = live.watch("s-1", 0, sink);
    expect(fake.sockets.last().sent()).toEqual([]);
    connect(fake);
    expect(fake.sockets.last().sent()).toEqual([{ t: "watch", watch_id: 0, session_id: "s-1", after_seq: 0 }]);
    fake.sockets.last().receive({ t: "blocks", watch_id: 0, session_id: "s-1", blocks: [block(4), block(5)] });
    fake.sockets.last().receive({ t: "caught_up", watch_id: 0, session_id: "s-1", seq: 5 });
    fake.sockets.last().receive({ t: "delta", session_id: "s-1", turn_id: "turn-2", kind: "text", text: "hi" });
    fake.sockets.last().close(1006, "gone");
    fake.clock.advance(1000);
    connect(fake);
    expect(fake.sockets.last().sent()).toEqual([{ t: "watch", watch_id: 1, session_id: "s-1", after_seq: 5 }]);
    fake.sockets.last().receive({ t: "error", code: "NO_SESSION", message: "gone", watch_id: 1, session_id: "s-1" });
    unwatch();
    expect(fake.sockets.last().sent().at(-1)).toEqual({ t: "unwatch", watch_id: 1 });
    expect(seen).toEqual(["blocks:4,5", "caught_up:5", "delta:hi", "error:NO_SESSION"]);
  });

  it("f_5_live_changed_and_interaction_are_dispatched", () => {
    const { fake, live } = started();
    const changed: ChangedFrame[] = [];
    const interactions: InteractionFrame[] = [];
    live.onChanged((frame) => changed.push(frame));
    live.onInteraction((frame) => interactions.push(frame));
    connect(fake);
    fake.sockets.last().receive({ t: "changed", kind: "goal", id: "g-1" });
    const interaction = {
      t: "interaction",
      seq: 1,
      at: 10,
      kind: "session.message",
      from: { kind: "human" },
      to: { kind: "session", id: "s-1" },
      goal_id: null,
      detail: { queued: false },
    };
    fake.sockets.last().receive(interaction);
    expect(changed).toEqual([{ t: "changed", kind: "goal", id: "g-1" }]);
    expect(interactions).toEqual([interaction]);
  });

  it("f_5_live_error_without_watch_is_logged", () => {
    const { fake } = started();
    connect(fake);
    fake.sockets.last().receive({ t: "error", code: "BAD_FRAME", message: "nope", watch_id: null, session_id: null });
    expect(eventsOf(fake.logs(), "live.error")).toHaveLength(1);
  });

  it("f_5_live_stop_closes_without_retry", () => {
    const { fake, live } = started();
    connect(fake);
    live.stop();
    expect(fake.sockets.last().closedByClient()).toBe(true);
    fake.clock.advance(60_000);
    expect(fake.sockets.all()).toHaveLength(1);
    expect(fake.clock.pending()).toBe(0);
  });
});
