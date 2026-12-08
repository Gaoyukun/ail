import { act, cleanup, render } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it } from "vitest";
import type { ChatBlock } from "../../src/domain/live-frames.ts";
import { DeskRuntimeProvider } from "../../src/runtime/react.tsx";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import { TranscriptList } from "../../src/ui/TranscriptList.tsx";
import { json } from "../support/http.ts";
import { createFakePlatform, settle } from "../support/platform.ts";

const block = (seq: number): ChatBlock => ({
  seq,
  turn_id: `turn-${seq}`,
  context_epoch: 0,
  kind: "assistant_message",
  origin_kind: null,
  summary: `block ${seq}`,
  content: { text: `block ${seq}` },
  at: 1_000 + seq,
});

interface Sent {
  readonly t: string;
}

afterEach(() => {
  cleanup();
});

describe("f_6_transcript_list", () => {
  it("f_6_transcript_list_under_strict_mode_watches_once_and_unwatches_on_unmount", async () => {
    const fake = createFakePlatform();
    fake.http.handle(() => json(200, { items: [block(1), block(2)], has_more: false }));
    const runtime = createDeskRuntime(fake.platform, "readonly");
    runtime.start();
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: "readonly" });
    const view = render(
      <StrictMode>
        <DeskRuntimeProvider runtime={runtime}>
          <TranscriptList
            sessionId="s_1-1"
            foldedByDefault={() => false}
            renderBlock={(item) => <p data-block={item.seq}>{item.summary}</p>}
            renderDelta={(delta) => <p data-delta={delta.turn_id}>{delta.turn_id}</p>}
          />
        </DeskRuntimeProvider>
      </StrictMode>,
    );
    await act(settle);
    const frames = () => (fake.sockets.last().sent() as Sent[]).map((frame) => frame.t);
    expect(view.container.querySelector("[data-session-id]")?.getAttribute("data-status")).toBe("ready");
    expect(view.container.querySelector("[role=log]")).not.toBeNull();
    expect(view.container.querySelector("[role=alert]")).toBeNull();
    expect(frames().filter((t) => t === "watch")).toHaveLength(1);
    expect(frames().filter((t) => t === "unwatch")).toHaveLength(0);
    view.unmount();
    expect(frames().filter((t) => t === "unwatch")).toHaveLength(1);
    runtime.stop();
  });
});
