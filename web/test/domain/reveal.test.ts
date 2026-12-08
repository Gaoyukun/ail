import { describe, expect, it } from "vitest";
import { REVEAL_HORIZON_MS, createTextReveal, revealStep } from "../../src/domain/reveal.ts";
import type { RevealSource } from "../../src/domain/reveal.ts";
import { createManualClock } from "../support/clock.ts";

const sourceOf = (initial: readonly RevealSource[]) => {
  let segments = initial;
  const listeners = new Set<() => void>();
  return {
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getState: () => segments,
    set: (next: readonly RevealSource[]) => {
      segments = next;
      for (const listener of listeners) {
        listener();
      }
    },
    listening: () => listeners.size,
  };
};

const benchOf = (initial: readonly RevealSource[]) => {
  const clock = createManualClock(10_000);
  const frames = { asked: 0 };
  const timers = {
    now: clock.now,
    frame: (callback: () => void) => {
      frames.asked += 1;
      return clock.frame(callback);
    },
  };
  const source = sourceOf(initial);
  const reveal = createTextReveal(source, timers);
  const stop = reveal.subscribe(() => undefined);
  return { clock, frames, source, reveal, stop };
};

describe("f_9_text_reveal", () => {
  it("f_9_reveal_shows_text_seen_first_in_full_and_catches_up_new_text_within_the_horizon", () => {
    const bench = benchOf([{ id: 1, text: "ab" }]);
    expect(bench.reveal.getState()).toEqual({ 1: 2 });
    expect(bench.frames.asked).toBe(0);
    bench.source.set([{ id: 1, text: `ab${"c".repeat(30)}` }]);
    expect(bench.reveal.getState()).toEqual({ 1: 2 });
    expect(bench.frames.asked).toBe(1);
    bench.clock.advance(50);
    bench.clock.runFrames();
    expect(bench.reveal.getState()).toEqual({ 1: 12 });
    bench.clock.advance(REVEAL_HORIZON_MS);
    bench.clock.runFrames();
    expect(bench.reveal.getState()).toEqual({ 1: 32 });
    const asked = bench.frames.asked;
    bench.clock.runFrames();
    expect(bench.frames.asked).toBe(asked);
    bench.source.set([
      { id: 1, text: `ab${"c".repeat(30)}` },
      { id: 2, text: "seen late" },
    ]);
    expect(bench.reveal.getState()).toEqual({ 1: 32, 2: 9 });
  });

  it("f_9_reveal_never_splits_a_grapheme", () => {
    const bench = benchOf([{ id: 1, text: "a" }]);
    const text = "a👋🏽b";
    bench.source.set([{ id: 1, text }]);
    bench.clock.advance(16);
    bench.clock.runFrames();
    const shown = bench.reveal.getState()[1] ?? 0;
    expect(text.slice(0, shown)).toBe("a👋🏽");
  });

  it("f_9_reveal_steps_and_detaches_with_the_last_reader", () => {
    expect(revealStep(0, 16)).toBe(0);
    expect(revealStep(3, 1)).toBe(1);
    expect(revealStep(300, REVEAL_HORIZON_MS * 2)).toBe(300);
    const bench = benchOf([{ id: 1, text: "a" }]);
    bench.source.set([{ id: 1, text: "abc" }]);
    expect(bench.source.listening()).toBe(1);
    bench.stop();
    expect(bench.source.listening()).toBe(0);
    expect(bench.reveal.getState()).toEqual({});
    bench.clock.runFrames();
    expect(bench.reveal.getState()).toEqual({});
  });
});
