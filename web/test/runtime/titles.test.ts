import { describe, expect, it } from "vitest";
import type { ChatBlock } from "../../src/domain/live-frames.ts";
import { createDeskRuntime } from "../../src/runtime/runtime.ts";
import { TITLE_SCAN } from "../../src/runtime/titles.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, settle } from "../support/platform.ts";

const block = (seq: number, kind: ChatBlock["kind"], summary: string): ChatBlock => ({
  seq,
  turn_id: "t_1",
  context_epoch: 0,
  kind,
  origin_kind: null,
  summary,
  content: { text: summary },
  at: 1_000 + seq,
});

const blocksOf = (path: string): readonly ChatBlock[] | undefined => {
  const pages: Readonly<Record<string, readonly ChatBlock[]>> = {
    "/api/sessions/s_1-1/blocks": [block(1, "context_injection", "role card"), block(2, "user_message", "  fix the build  "), block(3, "user_message", "later")],
    "/api/sessions/s_2-1/blocks": [block(1, "assistant_message", "hello")],
  };
  return pages[path];
};

describe("f_9_session_titles", () => {
  it("f_9_sub_tab_title_is_the_first_user_message", async () => {
    const fake = createFakePlatform();
    fake.http.handle((request) => {
      const url = new URL(request.path, "http://desk.test");
      if (url.pathname.startsWith("/api/state")) {
        return json(200, { entries: [] });
      }
      const items = blocksOf(url.pathname);
      return items === undefined ? json(404, { code: "NOT_FOUND", message: request.path }) : json(200, { items, has_more: false });
    });
    const runtime = createDeskRuntime(fake.platform, "control");
    runtime.start();
    fake.sockets.last().open();
    fake.sockets.last().receive({ t: "hello", shell_build: null, access_mode: "control" });
    runtime.sessionTitles.ask(["s_1-1", "s_2-1", "s_1-1"]);
    await settle();
    expect(runtime.sessionTitles.getState()).toEqual({ "s_1-1": "fix the build", "s_2-1": null });
    const asked = fake.http.paths().filter((path) => path.includes("/blocks"));
    expect(asked).toHaveLength(2);
    expect(asked.every((path) => path.includes("after_seq=0") && path.includes(`limit=${TITLE_SCAN}`))).toBe(true);
    runtime.stop();
  });
});
