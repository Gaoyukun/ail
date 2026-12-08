import { describe, expect, it } from "vitest";
import type { ChatBlock } from "../../src/domain/live-frames.ts";
import type { InboxItem } from "../../src/domain/model.ts";
import { FOLD_BYTES, blockBody, estimateRow, transcriptRows } from "../../src/ui/transcript-rows.ts";
import type { PendingTurn } from "../../src/ui/transcript-rows.ts";
import { diffRowKey, diffRows } from "../../src/ui/diff-rows.ts";

const block = (seq: number, content: ChatBlock["content"]): ChatBlock => ({
  seq,
  turn_id: "turn-1",
  context_epoch: 0,
  kind: "assistant_message",
  origin_kind: null,
  summary: `block ${seq}`,
  content,
  at: 1_000 + seq,
});

describe("f_6_transcript_rows", () => {
  it("f_6_blocks_over_20_kb_fold_and_measure_by_utf8_bytes", () => {
    const small = blockBody(block(1, { text: "a".repeat(FOLD_BYTES) }));
    const wide = blockBody(block(2, { text: "字".repeat(Math.ceil(FOLD_BYTES / 3) + 1) }));
    expect(small).toMatchObject({ bytes: FOLD_BYTES });
    expect(wide.bytes).toBeGreaterThan(FOLD_BYTES);
    expect(blockBody(block(3, { tool: "view", path: "/home/user" })).text).toBe(
      JSON.stringify({ tool: "view", path: "/home/user" }, null, 2),
    );
  });

  it("f_6_rows_put_deltas_after_blocks_with_stable_keys", () => {
    const rows = transcriptRows([block(1, "a"), block(2, "b")], [{ turn_id: "turn-2", segments: [{ id: 1, kind: "text", text: "c" }] }]);
    expect(rows.map((row) => row.key)).toEqual(["block:1", "block:2", "delta:turn-2"]);
    const folded = transcriptRows([block(3, "x".repeat(FOLD_BYTES + 1))], []);
    const [row] = folded;
    const expanded = () => false;
    expect(row === undefined ? null : estimateRow(row, new Set(), expanded)).toBe(64);
    expect(row === undefined ? null : estimateRow(row, new Set(["block:3"]), expanded)).toBeGreaterThan(64);
    const [small] = transcriptRows([block(4, "short")], []);
    expect(small === undefined ? null : estimateRow(small, new Set(), () => true)).toBe(64);
    expect(small === undefined ? null : estimateRow(small, new Set(["block:4"]), () => true)).toBeGreaterThan(64);
  });

  it("f_6_rows_show_the_message_before_the_notes_leading_its_turn", () => {
    const of = (seq: number, turn: string, kind: ChatBlock["kind"]): ChatBlock => ({ ...block(seq, "x"), turn_id: turn, kind });
    const rows = transcriptRows(
      [
        of(1, "turn-1", "context_injection"),
        of(2, "turn-1", "user_message"),
        of(3, "turn-1", "user_message"),
        of(4, "turn-1", "assistant_message"),
        of(5, "turn-1", "system_info"),
        of(6, "turn-2", "event_envelope"),
        of(7, "turn-2", "assistant_message"),
        of(8, "turn-3", "assistant_message"),
        of(9, "turn-3", "system_info"),
        of(10, "turn-3", "user_message"),
      ],
      [{ turn_id: "turn-3", segments: [{ id: 1, kind: "text", text: "c" }] }],
    );
    expect(rows.map((row) => row.key)).toEqual([
      "block:2",
      "block:3",
      "block:1",
      "block:4",
      "block:5",
      "block:6",
      "block:7",
      "block:8",
      "block:9",
      "block:10",
      "delta:turn-3",
    ]);
    expect(rows.map((row) => row.turnEnd)).toEqual([false, false, false, false, true, false, true, false, false, false, true]);
    const moved = rows[2];
    expect(moved?.kind === "block" ? moved.previous?.seq : null).toBe(3);
  });

  it("f_6_rows_show_open_turn_inputs_before_delta_and_drop_once_committed", () => {
    const open: PendingTurn = {
      id: "turn-2",
      context_epoch: 0,
      started_at: 2_000,
      input_blocks: [
        { kind: "event_envelope", origin_kind: "engine", summary: "note", content: { note: 1 } },
        { kind: "user_message", origin_kind: "human", summary: "hello", content: { text: "hello" } },
      ],
    };
    const waiting = transcriptRows([block(1, "done")], [], [open]);
    expect(waiting.map((row) => [row.key, row.turnEnd])).toEqual([
      ["block:1", true],
      ["pending:turn-2:0", false],
      ["pending:turn-2:1", true],
    ]);
    expect(waiting[1]?.kind === "block" ? [waiting[1].block.kind, waiting[1].pending] : null).toEqual(["user_message", true]);

    const streaming = transcriptRows([block(1, "done")], [{ turn_id: "turn-2", segments: [{ id: 1, kind: "text", text: "hi" }] }], [open]);
    expect(streaming.map((row) => [row.key, row.turnEnd])).toEqual([
      ["block:1", true],
      ["pending:turn-2:0", false],
      ["pending:turn-2:1", false],
      ["delta:turn-2", true],
    ]);

    const committed = transcriptRows(
      [block(1, "done"), { ...block(2, { text: "hello" }), turn_id: "turn-2", kind: "user_message" }, { ...block(3, { text: "hi" }), turn_id: "turn-2" }],
      [],
      [open],
    );
    expect(committed.map((row) => row.key)).toEqual(["block:1", "block:2", "block:3"]);
  });

  it("f_6_rows_append_only_queued_user_messages_from_inbox", () => {
    const inbox: readonly InboxItem[] = [
      { id: 10, kind: "wake", origin_kind: "engine", body: {}, interrupt: false, created_at: 3_000 },
      { id: 11, kind: "user_message", origin_kind: "human", body: { text: "next up" }, interrupt: false, created_at: 3_001 },
    ];
    const rows = transcriptRows([block(1, "done")], [], [], inbox);
    expect(rows.map((row) => row.key)).toEqual(["block:1", "inbox:11"]);
    const queued = rows[1];
    expect(queued === undefined ? null : estimateRow(queued, new Set(), () => false)).toBeGreaterThanOrEqual(64);
  });

  it("f_6_diff_rows_number_both_sides", () => {
    const rows = diffRows("a\nb\nc\n", "a\nc\nd\n");
    expect(rows.map((row) => [row.kind, row.before, row.after, row.text])).toEqual([
      ["same", 1, 1, "a"],
      ["removed", 2, null, "b"],
      ["same", 3, 2, "c"],
      ["added", null, 3, "d"],
    ]);
    expect(new Set(rows.map(diffRowKey)).size).toBe(rows.length);
  });
});
