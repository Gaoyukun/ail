import { act, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { AccessMode } from "../../../src/domain/desk-client.ts";
import type { Goal, JournalEntry } from "../../../src/domain/model.ts";
import { Framed } from "../../../src/shell/Center.tsx";
import { RegistryContext } from "../../../src/shell/registry.tsx";
import { createRegistry } from "../../../src/ui/contributions.ts";
import { area as goalArea } from "../../../src/views/goal/index.ts";
import { area as journalArea } from "../../../src/views/journal/index.ts";
import { JournalTab } from "../../../src/views/journal/JournalTab.tsx";
import { mountView } from "../desk.tsx";
import type { Routes, ViewBench } from "../desk.tsx";

const AT = 1_765_000_000_000;

const entryOf = (seq: number, overrides: Partial<JournalEntry> = {}): JournalEntry => ({
  seq,
  at: AT + seq * 1_000,
  kind: "goal.create",
  goal_id: null,
  project: null,
  workflow_id: null,
  session_id: null,
  client: null,
  summary: `entry ${seq}`,
  detail: null,
  ...overrides,
});

const goalOf = (id: string, title: string): Goal => ({
  seq: 1,
  id,
  kind: "Playbook",
  title,
  state: "completed",
  project: "main",
  template: "tools/two-step",
  explicitly_terminated: false,
  pending_handoffs: 0,
  archived: false,
  created_at: 1,
  finished_at: 2,
  nodes: { total: 2, by_state: { done: 2 } },
});

const PROJECT = Object.freeze({
  name: "main",
  kind: "main",
  client: "workstation",
  remote: null,
  branch: "main",
  meta: null,
  archived: false,
  main_locked: true,
  checkout: { state: "ok", client: "workstation" },
});

const newest = (): JournalEntry[] => [
  entryOf(4, { goal_id: "g_1-1", workflow_id: "w_1-1", session_id: "s_1-1", client: "workstation", detail: { step: 2 } }),
  entryOf(5, { project: "main" }),
  entryOf(6),
];

const routes = (zone: string | null = null) => ({
  "GET /api/state/shell": {
    entries: [{ object: "global", key: "time", value: { zone, date_format: "yy-MM-dd_HH:mm" }, version: 1, updated_us: 1 }],
  },
  "GET /api/goals": { items: [goalOf("g_1-1", "walk goal")], has_more: false },
  "GET /api/projects": { items: [PROJECT] },
  "GET /api/journal": (url: URL) =>
    url.searchParams.has("before_seq") ? { items: [entryOf(1), entryOf(2), entryOf(3)], has_more: false } : { items: newest(), has_more: true },
  "POST /api/journal": { journal_id: 7 },
});

const need = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const seqs = (bench: ViewBench): string[] =>
  [...bench.container.querySelectorAll("[data-journal-entry]")].map((element) => element.getAttribute("data-journal-entry") ?? "");

const journalQueries = (bench: ViewBench): URLSearchParams[] =>
  bench.fake.http
    .requests()
    .map((request) => new URL(request.path, "http://desk.test"))
    .filter((url) => url.pathname === "/api/journal")
    .map((url) => url.searchParams);

const change = (bench: ViewBench, selector: string, value: string): void => {
  act(() => {
    fireEvent.change(need(bench.container, selector), { target: { value } });
  });
};

const mountJournal = async (routes: Routes, accessMode: AccessMode = "control"): Promise<ViewBench> => {
  const bench = await mountView(
    <RegistryContext value={createRegistry([goalArea, journalArea])}>
      <Framed classId="goal" alone={false} />
    </RegistryContext>,
    routes,
    accessMode,
  );
  bench.step(() => {
    bench.runtime.workspace.open({ view: "journal" });
  });
  return bench;
};

describe("f_9_journal_tab", () => {
  it("f_9_journal_pages_join_newest_first_without_gaps_or_repeats", async () => {
    const bench = await mountView(<JournalTab />, routes());
    await bench.find("[data-journal-entry='6']");
    expect(seqs(bench)).toEqual(["6", "5", "4"]);
    act(() => {
      fireEvent.click(need(bench.container, "button[data-page='older']"));
    });
    await bench.find("[data-journal-entry='1']");
    expect(seqs(bench)).toEqual(["6", "5", "4", "3", "2", "1"]);
    expect(bench.container.querySelector("button[data-page='older']")).toBeNull();
    expect(bench.container.querySelector("[data-journal-end]")).not.toBeNull();
    const since = String(Math.floor((bench.fake.clock.now() - 30 * 86_400_000) / 60_000) * 60_000);
    expect(journalQueries(bench).map((query) => Object.fromEntries(query))).toEqual([
      { limit: "50", since, tail: "true" },
      { limit: "50", since, before_seq: "4" },
    ]);
  });

  it("f_9_journal_window_starts_at_the_last_month", async () => {
    const bench = await mountJournal(routes("UTC"));
    const span = await bench.find<HTMLSelectElement>("[data-control-bar='goal'] select[data-field='filter.span']");
    expect(span.value).toBe("30");
    expect(need(bench.container, "select[data-field='filter.goal_id'] option[value='']").textContent).toBe("目标: 全部");
    expect(need(bench.container, "select[data-field='filter.project'] option[value='']").textContent).toBe("项目: 全部");
  });

  it("f_9_journal_filters_sit_on_the_second_row_and_send_goal_project_and_the_window_as_utc_millis", async () => {
    const bench = await mountJournal(routes("UTC"));
    await bench.find("[data-control-bar='goal'] select[data-field='filter.span']");
    expect(bench.container.querySelector("[data-field='filter.since']")).toBeNull();
    change(bench, "select[data-field='filter.span']", "custom");
    await bench.find("[data-control-bar='goal'] [data-zone='UTC']");
    await bench.find("select[data-field='filter.goal_id'] option[value='g_1-1']");
    await bench.find("select[data-field='filter.project'] option[value='main']");
    change(bench, "select[data-field='filter.goal_id']", "g_1-1");
    change(bench, "select[data-field='filter.project']", "main");
    change(bench, "input[data-field='filter.since']", "2026-12-06T10:30");
    change(bench, "input[data-field='filter.until']", "2026-12-06T11:00");
    await bench.settle();
    const last = journalQueries(bench).at(-1);
    expect(Object.fromEntries(last ?? [])).toEqual({
      limit: "50",
      goal_id: "g_1-1",
      project: "main",
      since: String(Date.UTC(2026, 11, 6, 10, 30)),
      until: String(Date.UTC(2026, 11, 6, 11, 0)),
      tail: "true",
    });
  });

  it("f_9_journal_entries_open_their_goal_workflow_and_session_tabs", async () => {
    const bench = await mountView(<JournalTab />, routes());
    await bench.find("[data-journal-entry='4']");
    const entry = need(bench.container, "[data-journal-entry='4']");
    expect(entry.querySelector("[data-detail]")).toBeNull();
    expect(bench.container.querySelector("[data-journal-entry='6'] [data-detail-toggle]")).toBeNull();
    act(() => {
      fireEvent.click(need(entry, "[data-detail-toggle]"));
    });
    expect(entry.querySelector("[data-client='workstation']")).not.toBeNull();
    expect(need(entry, "[data-detail] pre").textContent).toContain('"step": 2');
    expect(need(bench.container, "[data-journal-entry='5'] [data-project='main']")).not.toBeNull();
    for (const [selector, hash] of [
      ["[data-open-goal='g_1-1']", "#view=goal&goal_id=g_1-1"],
      ["[data-open-workflow='w_1-1']", "#view=goal&goal_id=g_1-1&workflow_id=w_1-1"],
      ["[data-open-session='s_1-1']", "#view=session&session_id=s_1-1"],
    ] as const) {
      act(() => {
        fireEvent.click(need(entry, selector));
      });
      expect(bench.fake.hash.read()).toBe(hash);
    }
  });

  it("f_9_journal_append_records_to_the_filtered_goal_and_refuses_detail_that_is_not_json", async () => {
    const bench = await mountJournal(routes());
    await bench.find("form[data-write='journal.append']");
    expect(need(bench.container, "[data-append-scope]").textContent).toBe("不挂目标与项目");
    await bench.find("select[data-field='filter.goal_id'] option[value='g_1-1']");
    const submit = need<HTMLButtonElement>(bench.container, "button[data-append]");
    expect(submit.disabled).toBe(true);
    change(bench, "textarea[data-field='append.summary']", " walk note ");
    change(bench, "textarea[data-field='append.detail']", "{step: 1}");
    expect(submit.disabled).toBe(false);
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='journal.append']"));
    });
    await bench.settle();
    expect(bench.container.querySelector("[data-detail-invalid]")).not.toBeNull();
    expect(bench.writes()).toEqual([]);
    change(bench, "textarea[data-field='append.detail']", '{"step": 1}');
    expect(bench.container.querySelector("[data-detail-invalid]")).toBeNull();
    change(bench, "select[data-field='filter.goal_id']", "g_1-1");
    expect(need(bench.container, "[data-append-scope]").textContent).toBe("记到目标「walk goal」");
    act(() => {
      fireEvent.submit(need(bench.container, "form[data-write='journal.append']"));
    });
    await bench.settle();
    expect(bench.writes()).toEqual([{ method: "POST", path: "/api/journal", body: { summary: "walk note", detail: { step: 1 }, goal_id: "g_1-1" } }]);
    expect(need<HTMLTextAreaElement>(bench.container, "textarea[data-field='append.summary']").value).toBe("");
    expect(need<HTMLTextAreaElement>(bench.container, "textarea[data-field='append.detail']").value).toBe("");
  });

  it("f_9_journal_readonly_shows_entries_without_the_append_form", async () => {
    const bench = await mountView(<JournalTab />, routes(), "readonly");
    await bench.find("[data-journal-entry='6']");
    expect(bench.container.querySelector("form[data-write='journal.append']")).toBeNull();
    expect(bench.container.querySelectorAll("[data-write]")).toHaveLength(0);
  });

  it("f_9_journal_goal_switch_opens_the_journal_in_the_goal_class", async () => {
    const bench = await mountJournal(routes(), "readonly");
    const list = await bench.find("[data-class='goal'] [data-goal-switch='list']");
    act(() => {
      fireEvent.click(list);
    });
    expect(bench.fake.hash.read()).toBe("");
    expect(bench.runtime.workspace.store.getState().classes["goal"]?.target).toBeNull();
    act(() => {
      fireEvent.click(need(bench.container, "[data-class='goal'] [data-goal-switch='journal']"));
    });
    expect(bench.fake.hash.read()).toBe("#view=journal");
  });
});
