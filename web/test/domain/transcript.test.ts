import { describe, expect, it } from "vitest";
import { createDeskClient } from "../../src/domain/desk-client.ts";
import type { ChatBlock } from "../../src/domain/live-frames.ts";
import { createLiveClient } from "../../src/domain/live.ts";
import { CLOSED_TURNS_LIMIT, createTranscripts } from "../../src/domain/transcript.ts";
import type { TranscriptHandle, TranscriptState } from "../../src/domain/transcript.ts";
import type { HttpRequest } from "../../src/domain/ports.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf, settle } from "../support/platform.ts";
import type { FakePlatform } from "../support/platform.ts";

const SESSION = "s_1-1";

const block = (seq: number, turn = `turn-${Math.ceil(seq / 2)}`): ChatBlock => ({
  seq,
  turn_id: turn,
  context_epoch: 0,
  kind: "assistant_message",
  origin_kind: null,
  summary: `block ${seq}`,
  content: { text: `block ${seq}` },
  at: 1_000 + seq,
});

const range = (first: number, last: number): ChatBlock[] =>
  Array.from({ length: last - first + 1 }, (_, offset) => block(first + offset));

interface Stored {
  readonly blocks: ChatBlock[];
  readonly page: number;
}

const paginate = (stored: Stored, request: HttpRequest) => {
  const url = new URL(request.path, "http://desk.invalid");
  const before = url.searchParams.get("before_seq");
  const all = stored.blocks;
  if (before === null) {
    const items = all.slice(-stored.page);
    return json(200, { items, has_more: all.length > items.length });
  }
  const older = all.filter((item) => item.seq < Number(before));
  const items = older.slice(-stored.page);
  return json(200, { items, has_more: older.length > items.length });
};

interface Bench {
  readonly fake: FakePlatform;
  readonly handle: TranscriptHandle;
  readonly stored: Stored;
  readonly state: () => TranscriptState;
  readonly watches: () => { readonly watch_id: number; readonly after_seq: number }[];
  readonly unwatches: () => number[];
  readonly push: (frame: unknown) => void;
  readonly wire: () => number;
}

interface Sent {
  readonly t: string;
  readonly watch_id: number;
  readonly after_seq: number;
}

const bench = (blocks: ChatBlock[], page = 50): Bench => {
  const fake = createFakePlatform();
  const stored: Stored = { blocks, page };
  fake.http.handle((request) => paginate(stored, request));
  const live = createLiveClient(fake.platform);
  const desk = createDeskClient(fake.platform, "control");
  live.start();
  fake.sockets.last().open();
  fake.sockets.last().receive({ t: "hello", shell_build: "build-1", access_mode: "control" });
  const transcripts = createTranscripts({ desk, live, log: fake.platform.log });
  const handle = transcripts.open(SESSION);
  const sent = (): Sent[] => fake.sockets.all().flatMap((socket) => socket.sent() as Sent[]);
  const watches = () =>
    sent()
      .filter((frame) => frame.t === "watch")
      .map(({ watch_id, after_seq }) => ({ watch_id, after_seq }));
  return {
    fake,
    handle,
    stored,
    state: handle.store.getState,
    watches,
    unwatches: () =>
      sent()
        .filter((frame) => frame.t === "unwatch")
        .map((frame) => frame.watch_id),
    push: (frame: unknown) => fake.sockets.last().receive(frame),
    wire: () => {
      const last = watches().at(-1);
      if (last === undefined) {
        throw new Error("no watch was sent");
      }
      return last.watch_id;
    },
  };
};

const seqs = (state: TranscriptState): number[] => state.blocks.map((item) => item.seq);

const blocksFrame = (wire: number, items: ChatBlock[]) => ({ t: "blocks", watch_id: wire, session_id: SESSION, blocks: items });

const delta = (turn: string, text: string, kind: "text" | "thought" | "tool" = "text") => ({
  t: "delta",
  session_id: SESSION,
  turn_id: turn,
  kind,
  text,
});

const opened = async (blocks: ChatBlock[], page = 50): Promise<Bench & { readonly off: () => void }> => {
  const ready = bench(blocks, page);
  const off = ready.handle.store.subscribe(() => undefined);
  await settle();
  return { ...ready, off };
};

describe("f_6_transcript", () => {
  it("f_6_tail_page_then_watch_after_last_seq", async () => {
    const { fake, state, watches, push, wire } = await opened(range(1, 120));
    expect(fake.http.paths()).toEqual([`/api/sessions/${SESSION}/blocks?tail=true`]);
    expect(state()).toMatchObject({ status: "ready", firstSeq: 71, lastSeq: 120, hasOlder: true });
    expect(seqs(state())).toEqual(range(71, 120).map((item) => item.seq));
    expect(watches()).toEqual([{ watch_id: 0, after_seq: 120 }]);
    push(blocksFrame(wire(), [block(121), block(122)]));
    expect(state().lastSeq).toBe(122);
    expect(seqs(state()).slice(-3)).toEqual([120, 121, 122]);
  });

  it("f_6_empty_session_watches_from_zero", async () => {
    const { state, watches } = await opened([]);
    expect(state()).toMatchObject({ status: "ready", firstSeq: null, lastSeq: 0, hasOlder: false, blocks: [] });
    expect(watches()).toEqual([{ watch_id: 0, after_seq: 0 }]);
  });

  it("f_6_strict_mode_double_mount_keeps_one_subscription", async () => {
    const { fake, handle, watches, unwatches } = bench(range(1, 10));
    const first = handle.store.subscribe(() => undefined);
    first();
    const second = handle.store.subscribe(() => undefined);
    const third = handle.store.subscribe(() => undefined);
    await settle();
    expect(fake.http.aborted()).toEqual([`/api/sessions/${SESSION}/blocks?tail=true`]);
    expect(watches()).toEqual([{ watch_id: 0, after_seq: 10 }]);
    second();
    expect(unwatches()).toEqual([]);
    third();
    expect(unwatches()).toEqual([0]);
    third();
    expect(unwatches()).toEqual([0]);
  });

  it("f_6_release_while_loading_aborts_and_never_watches", async () => {
    const { fake, handle, watches } = bench(range(1, 10));
    const off = handle.store.subscribe(() => undefined);
    off();
    await settle();
    expect(fake.http.aborted()).toHaveLength(1);
    expect(watches()).toEqual([]);
    expect(handle.store.getState().status).toBe("loading");
  });

  it("f_6_older_pages_have_no_duplicates_or_holes", async () => {
    const { fake, handle, state } = await opened(range(1, 120));
    handle.loadOlder();
    handle.loadOlder();
    await settle();
    handle.loadOlder();
    await settle();
    handle.loadOlder();
    await settle();
    expect(fake.http.paths()).toEqual([
      `/api/sessions/${SESSION}/blocks?tail=true`,
      `/api/sessions/${SESSION}/blocks?before_seq=71`,
      `/api/sessions/${SESSION}/blocks?before_seq=21`,
    ]);
    expect(seqs(state())).toEqual(range(1, 120).map((item) => item.seq));
    expect(state()).toMatchObject({ firstSeq: 1, lastSeq: 120, hasOlder: false, olderLoading: false });
  });

  it("f_6_older_page_not_meeting_the_first_block_is_a_gap", async () => {
    const { fake, handle, state, stored } = await opened(range(1, 120));
    stored.blocks.splice(stored.blocks.findIndex((item) => item.seq === 70), 1);
    handle.loadOlder();
    await settle();
    expect(state()).toMatchObject({ status: "gap", gap: { expected: 70, received: 71 } });
    expect(eventsOf(fake.logs(), "transcript.gap")).toHaveLength(1);
  });

  it("f_6_delta_merges_by_turn_and_hands_over_atomically", async () => {
    const { handle, state, push, wire } = await opened(range(1, 4));
    push(delta("turn-9", "Hel"));
    push(delta("turn-9", "lo"));
    push(delta("turn-9", "thinking", "thought"));
    push(delta("turn-10", "other"));
    expect(state().deltas).toEqual([
      {
        turn_id: "turn-9",
        segments: [
          { id: 1, kind: "text", text: "Hello" },
          { id: 2, kind: "thought", text: "thinking" },
        ],
      },
      { turn_id: "turn-10", segments: [{ id: 3, kind: "text", text: "other" }] },
    ]);
    const seen: TranscriptState[] = [];
    const off = handle.store.subscribe(() => seen.push(handle.store.getState()));
    push(blocksFrame(wire(), [block(5, "turn-9"), block(6, "turn-9")]));
    off();
    expect(seen).toHaveLength(1);
    expect(seen[0]?.lastSeq).toBe(6);
    expect(seen[0]?.deltas.map((item) => item.turn_id)).toEqual(["turn-10"]);
    push(delta("turn-9", "late"));
    expect(state().deltas.map((item) => item.turn_id)).toEqual(["turn-10"]);
  });

  it("f_6_tail_page_turns_reject_late_deltas", async () => {
    const { state, push } = await opened(range(1, 4));
    push(delta("turn-2", "late"));
    expect(state().deltas).toEqual([]);
  });

  it("f_6_closed_turns_are_bounded", async () => {
    const { state, push, wire } = await opened([]);
    const many = Array.from({ length: CLOSED_TURNS_LIMIT + 1 }, (_, offset) => block(offset + 1, `closed-${offset}`));
    push(blocksFrame(wire(), many));
    push(delta("closed-0", "evicted, so accepted"));
    push(delta("closed-1", "still closed"));
    expect(state().deltas.map((item) => item.turn_id)).toEqual(["closed-0"]);
  });

  it("f_6_reconnect_clears_deltas_and_resubscribes_from_last_seq", async () => {
    const { fake, state, watches, push, wire } = await opened(range(1, 10));
    push(blocksFrame(wire(), [block(11)]));
    push(delta("turn-7", "streaming"));
    expect(state().deltas).toHaveLength(1);
    fake.sockets.last().close(1006, "dropped");
    fake.clock.advance(1_000);
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: "build-1", access_mode: "control" });
    expect(state().deltas).toEqual([]);
    expect(watches()).toEqual([
      { watch_id: 0, after_seq: 10 },
      { watch_id: 1, after_seq: 11 },
    ]);
    push(blocksFrame(1, [block(12)]));
    expect(state().lastSeq).toBe(12);
  });

  it("f_6_caught_up_behind_last_seq_reloads_from_the_tail", async () => {
    const { fake, state, watches, unwatches, push, wire, stored } = await opened(range(1, 10));
    stored.blocks.splice(5);
    push({ t: "caught_up", watch_id: wire(), session_id: SESSION, seq: 5 });
    expect(unwatches()).toEqual([0]);
    expect(state().status).toBe("loading");
    await settle();
    expect(fake.http.paths()).toEqual([
      `/api/sessions/${SESSION}/blocks?tail=true`,
      `/api/sessions/${SESSION}/blocks?tail=true`,
    ]);
    expect(state()).toMatchObject({ status: "ready", lastSeq: 5 });
    expect(watches().at(-1)).toEqual({ watch_id: 1, after_seq: 5 });
    expect(eventsOf(fake.logs(), "transcript.rewound")).toHaveLength(1);
  });

  it("f_6_caught_up_at_last_seq_changes_nothing", async () => {
    const { state, push, wire, unwatches } = await opened(range(1, 10));
    const before = state();
    push({ t: "caught_up", watch_id: wire(), session_id: SESSION, seq: 10 });
    expect(state()).toBe(before);
    expect(unwatches()).toEqual([]);
  });

  it("f_6_gap_stops_updates_and_warns_until_reload", async () => {
    const { fake, handle, state, unwatches, push, wire, watches } = await opened(range(1, 10));
    const wireId = wire();
    push(blocksFrame(wireId, [block(12)]));
    expect(state()).toMatchObject({ status: "gap", gap: { expected: 11, received: 12 }, lastSeq: 10 });
    expect(eventsOf(fake.logs(), "transcript.gap")).toEqual([
      { level: "error", event: "transcript.gap", fields: { session_id: SESSION, expected: 11, received: 12 } },
    ]);
    expect(unwatches()).toEqual([wireId]);
    push(blocksFrame(wireId, [block(11)]));
    expect(seqs(state()).at(-1)).toBe(10);
    handle.reload();
    await settle();
    expect(state()).toMatchObject({ status: "ready", lastSeq: 10, gap: null });
    expect(watches().at(-1)).toEqual({ watch_id: 1, after_seq: 10 });
  });

  it("f_6_watch_error_stops_with_the_desk_code", async () => {
    const { state, push, wire, unwatches } = await opened(range(1, 3));
    push({ t: "error", code: "NOT_FOUND", message: "no such session", watch_id: wire(), session_id: SESSION });
    expect(state()).toMatchObject({ status: "error", error: { code: "NOT_FOUND", message: "no such session" } });
    expect(unwatches()).toEqual([0]);
  });

  it("f_6_tail_failure_is_an_error_state", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(404, { code: "NOT_FOUND", message: "no such session" }));
    const live = createLiveClient(fake.platform);
    const transcripts = createTranscripts({ desk: createDeskClient(fake.platform, "readonly"), live, log: fake.platform.log });
    const handle = transcripts.open(SESSION);
    expect(transcripts.open(SESSION)).toBe(handle);
    const off = handle.store.subscribe(() => undefined);
    await settle();
    expect(handle.store.getState()).toMatchObject({ status: "error", error: { code: "NOT_FOUND" } });
    off();
  });
});
