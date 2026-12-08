import { describe, expect, it } from "vitest";
import type { ChatBlock } from "../../src/domain/live-frames.ts";
import type { SessionConfig } from "../../src/domain/model.ts";
import { COMPOSER_ITEMS } from "../../src/domain/preferences.ts";
import {
  OUTLINE_MIN_WIDTH,
  activePrompt,
  composerBar,
  configLocked,
  exceedsLines,
  extraConfigs,
  outlinePrompts,
  outlineVisible,
} from "../../src/ui/chat-derive.ts";
import type { ComposerItem } from "../../src/ui/chat-derive.ts";
import { transcriptRows } from "../../src/ui/transcript-rows.ts";

const block = (seq: number, turn: string, kind: ChatBlock["kind"] = "assistant_message", summary = `block ${seq}`): ChatBlock => ({
  seq,
  turn_id: turn,
  context_epoch: 0,
  kind,
  origin_kind: null,
  summary,
  content: { text: summary },
  at: 1_000 + seq,
});

const configOf = (id: string, category: SessionConfig["category"]): SessionConfig => ({
  id,
  name: id,
  category,
  current: "a",
  options: [{ id: "a", name: "A" }],
});

describe("f_9_chat_derive", () => {
  it("f_9_rows_mark_where_each_turn_ends_and_prepending_keeps_the_marks", () => {
    const blocks = [block(1, "t_1", "user_message"), block(2, "t_1"), block(3, "t_2", "user_message")];
    const delta = { turn_id: "t_2", segments: [{ id: 1, kind: "text" as const, text: "streaming" }] };
    const rows = transcriptRows(blocks, [delta]);
    expect(rows.map((row) => [row.key, row.turnEnd])).toEqual([
      ["block:1", false],
      ["block:2", true],
      ["block:3", false],
      ["delta:t_2", true],
    ]);
    const older = transcriptRows([block(0, "t_1", "user_message"), ...blocks], [delta]);
    expect(older.slice(1).map((row) => [row.key, row.turnEnd])).toEqual(rows.map((row) => [row.key, row.turnEnd]));
  });

  it("f_9_messages_fold_only_past_the_line_budget", () => {
    expect(exceedsLines(20 * 12, 20, 12)).toBe(false);
    expect(exceedsLines(20 * 12 + 2, 20, 12)).toBe(true);
    expect(exceedsLines(900, Number.NaN, 12)).toBe(false);
    expect(exceedsLines(900, 0, 12)).toBe(false);
  });

  it("f_9_outline_lists_one_prompt_per_turn_and_needs_width_and_two_turns", () => {
    const blocks = [
      block(1, "t_1", "context_injection", "injected first"),
      block(2, "t_1", "user_message", "first question"),
      block(3, "t_1"),
      block(4, "t_2", "assistant_message", "woke up"),
      block(5, "t_3", "user_message", "third question"),
    ];
    const prompts = outlinePrompts(blocks);
    expect(prompts).toEqual([
      { turnId: "t_1", index: 0, text: "first question" },
      { turnId: "t_2", index: 3, text: "woke up" },
      { turnId: "t_3", index: 4, text: "third question" },
    ]);
    expect(outlineVisible(OUTLINE_MIN_WIDTH, prompts)).toBe(true);
    expect(outlineVisible(OUTLINE_MIN_WIDTH - 1, prompts)).toBe(false);
    expect(outlineVisible(OUTLINE_MIN_WIDTH, prompts.slice(0, 1))).toBe(false);
    expect(activePrompt(prompts, null)).toBe(2);
    expect(activePrompt(prompts, 2)).toBe(0);
    expect(activePrompt(prompts, 3)).toBe(1);
  });

  it("f_9_composer_bar_keeps_the_preference_order_and_skips_hidden_or_missing_items", () => {
    const order: readonly ComposerItem[] = ["id", "model", "host", "thinking", "speed", "cwd", "role"];
    const items = order.map((id) => ({ id, visible: id !== "host" }));
    const available = new Set<ComposerItem>(["model", "thinking", "cwd", "host", "id"]);
    const bar = composerBar(items, available);
    expect(bar).toEqual(["id", "model", "thinking", "cwd"]);
    const defaults = composerBar(
      COMPOSER_ITEMS.map((id) => ({ id, visible: true })),
      new Set<ComposerItem>(COMPOSER_ITEMS),
    );
    expect(defaults).toEqual([...COMPOSER_ITEMS]);
    const configs = [configOf("model", "model"), configOf("effort", "thought_level"), configOf("mode", "mode")];
    expect(extraConfigs(configs, bar).map((config) => config.id)).toEqual(["mode"]);
    expect(extraConfigs(configs, ["model"]).map((config) => config.id)).toEqual(["effort", "mode"]);
  });

  it("f_9_composer_config_locks_while_the_session_is_starting_or_failed", () => {
    expect((["queued", "running", "ready", "failed"] as const).map(configLocked)).toEqual([true, false, false, true]);
  });
});
