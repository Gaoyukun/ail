import { act } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { itemKeyOf } from "../../src/domain/navigation.ts";
import type { ViewTarget } from "../../src/domain/navigation.ts";
import { Framed } from "../../src/shell/Center.tsx";
import { RegistryContext } from "../../src/shell/registry.tsx";
import { createRegistry } from "../../src/ui/contributions.ts";
import { area as reports } from "../../src/views/reports/index.ts";
import { mountView } from "../views/desk.tsx";
import { reportOf, versionOf } from "../views/fixtures.ts";

const head = (count: number) => ({
  seq: 1,
  id: "r_1",
  kind: "review" as const,
  workflow_id: null,
  session_id: "s_1-1",
  goal_id: null,
  name: "plan",
  waiting: true,
  version_count: count,
});

const versions = (count: number) =>
  Array.from({ length: count }, (_, index) =>
    index + 1 < count ? versionOf(index + 1, { state: "withdrawn", withdrawn_reason: "superseded" }) : versionOf(index + 1),
  );

describe("f_7_follow", () => {
  it("f_7_follow_a_waiting_review_shown_without_a_version_keeps_its_frame_until_the_new_version_is_opened", async () => {
    const pushed = { count: 1 };
    const v2: ViewTarget = { view: "report", report_id: "r_1", version: 2 };
    const bench = await mountView(
      <RegistryContext value={createRegistry([reports])}>
        <Framed classId="review" alone={false} />
      </RegistryContext>,
      {
        "GET /api/reports": () => ({
          items: [
            reportOf("r_1", {
              ...head(pushed.count),
              latest: { version: pushed.count, title: "plan", session: "s_1-1", role: "user", state: "waiting", at: 1_000 + pushed.count },
            }),
          ],
          has_more: false,
        }),
        "GET /api/reports/r_1": () => ({ ...head(pushed.count), versions: versions(pushed.count), has_more: false }),
      },
    );
    const review = () => bench.runtime.workspace.store.getState().classes["review"];
    bench.step(() => bench.fake.hash.visit("#view=report&report_id=r_1"));
    await bench.find("iframe[data-report-frame='1']");

    pushed.count = 2;
    await act(async () => {
      await bench.runtime.queryClient.invalidateQueries();
    });
    await bench.settle();
    expect(bench.container.querySelector("iframe[data-report-frame='1']")).not.toBeNull();
    expect(bench.container.querySelector("iframe[data-report-frame='2']")).toBeNull();
    expect(review()?.target).toEqual({ view: "report", report_id: "r_1", version: 1 });
    expect(review()?.fresh).toEqual([itemKeyOf(v2)]);
    expect(bench.fake.hash.read()).toBe("#view=report&report_id=r_1&version=1");

    bench.step(() => bench.runtime.workspace.open(v2));
    await bench.find("iframe[data-report-frame='2']");
    expect(review()?.fresh).toEqual([]);
  });
});
