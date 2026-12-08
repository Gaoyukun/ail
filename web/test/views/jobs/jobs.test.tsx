import { act, fireEvent } from "@testing-library/react";
import { useState } from "react";
import type { ReactNode } from "react";
import { describe, expect, it } from "vitest";
import type { JobState } from "../../../src/domain/model.ts";
import { canKill, commandPrefix } from "../../../src/views/jobs/derive.ts";
import { ControlBarContext } from "../../../src/ui/bar.tsx";
import { JobTab } from "../../../src/views/jobs/JobTab.tsx";
import { createLogServer } from "../../support/job-log.ts";
import { Reply, mountView } from "../desk.tsx";
import type { Routes } from "../desk.tsx";
import { jobDetailOf } from "./fixtures.ts";

const STATES: readonly JobState[] = Object.freeze(["queued", "running", "exited", "killed", "lost"]);

const WithBar = ({ children }: { readonly children: ReactNode }) => {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  return (
    <>
      <div ref={setSlot} data-test-bar="" />
      <ControlBarContext value={slot}>{children}</ControlBarContext>
    </>
  );
};

const tab = () => (
  <WithBar>
    <JobTab tabId="tab-1" target={{ view: "job", job_id: "j-1" }} />
  </WithBar>
);

const jobRoutes = (state: JobState): Routes => {
  const log = createLogServer("j-1", "building\ncompiling ail-web\n");
  return {
    "GET /api/jobs/j-1": jobDetailOf("j-1", { state, log_bytes: log.bytes(), resource: "cargo@workstation" }),
    "GET /api/jobs/j-1/log": (url: URL) => {
      const answer = log.answer({ method: "GET", path: `${url.pathname}${url.search}`, body: null, signal: null });
      return answer === null ? undefined : new Reply(answer.status, JSON.parse(answer.text));
    },
    "POST /api/jobs/j-1/kill": new Reply(202, { id: "j-1", state: "running" }),
  };
};

describe("f_9_jobs", () => {
  it("f_9_jobs_kill_is_enabled_only_while_queued_or_running", async () => {
    expect(STATES.filter((state) => canKill({ state }))).toEqual(["queued", "running"]);
    const running = await mountView(tab(), jobRoutes("running"));
    const kill = await running.find<HTMLButtonElement>("button[data-write='job.kill']");
    expect(kill.disabled).toBe(false);
    act(() => {
      fireEvent.click(kill);
    });
    await running.settle();
    expect(running.writes()).toEqual([{ method: "POST", path: "/api/jobs/j-1/kill", body: null }]);
    expect(running.container.querySelector("[role='alert']")).toBeNull();
    const exited = await mountView(tab(), jobRoutes("exited"));
    await exited.find("[data-test-bar] [data-job-state='exited']");
    expect(exited.container.querySelector("button[data-write='job.kill']")).toBeNull();
  });

  it("f_9_jobs_tab_shows_the_head_and_the_log_and_readonly_has_no_kill", async () => {
    const bench = await mountView(tab(), jobRoutes("running"), "readonly");
    const log = await bench.find("[data-job-log='j-1'][data-status='ready']");
    const head = await bench.find("[data-test-bar] [data-job-head='j-1'][data-job-state='running']");
    expect(head.textContent).toContain("cargo test --workspace");
    expect(head.querySelector("[data-fact='resource']")?.textContent).toContain("cargo@workstation");
    expect(log.getAttribute("data-end")).toBe("27");
    expect(bench.container.querySelector("[data-log-beginning]")).not.toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
    const session = await bench.find("button[data-job-session='s_1-1']");
    act(() => {
      fireEvent.click(session);
    });
    expect(bench.fake.hash.writes().at(-1)).toBe("#view=session&session_id=s_1-1");
  });

  it("f_9_jobs_command_prefix_keeps_the_first_line_within_80", () => {
    const long = `npm run build -- ${"x".repeat(120)}\nsecond line`;
    expect(commandPrefix(long)).toHaveLength(80);
    expect(commandPrefix("ls -la\n")).toBe("ls -la");
    expect(commandPrefix("echo a\necho b")).toBe("echo a…");
  });
});
