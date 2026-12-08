import { Actions, DockLocation } from "flexlayout-react";
import { describe, expect, it } from "vitest";
import { createDeskClient } from "../../src/domain/desk-client.ts";
import type { AccessMode } from "../../src/domain/desk-client.ts";
import type { ReportState, ReportSummary } from "../../src/domain/model.ts";
import { itemKeyOf } from "../../src/domain/navigation.ts";
import type { ReportKind, ViewTarget } from "../../src/domain/navigation.ts";
import { createDeskQueries, createQueryClient } from "../../src/domain/queries.ts";
import { createRouteStore } from "../../src/domain/route-store.ts";
import { followReports } from "../../src/runtime/follow.ts";
import { createPluginsStore } from "../../src/runtime/plugins.ts";
import { NEW_CHAT, createWorkspace, shellModeOf } from "../../src/runtime/workspace.ts";
import { json } from "../support/http.ts";
import { createFakePlatform, eventsOf, settle } from "../support/platform.ts";

const box = <T>(initial: T) => {
  let value = initial;
  const listeners = new Set<() => void>();
  return {
    getState: () => value,
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    set: (next: T) => {
      value = next;
      for (const listener of [...listeners]) {
        listener();
      }
    },
  };
};

interface Options {
  readonly hash?: string;
  readonly search?: string;
  readonly accessMode?: AccessMode;
  readonly chatLimit?: number;
  readonly kinds?: Readonly<Record<string, ReportKind>>;
  readonly fetch?: (reportId: string) => Promise<ReportKind>;
}

const setup = (options: Options = {}) => {
  const fake = createFakePlatform({ hash: options.hash ?? "" });
  const narrow = box(false);
  const rightShown = box(true);
  const rightTab = box("board");
  const chatLimit = box(options.chatLimit ?? 4);
  const fetched: string[] = [];
  const workspace = createWorkspace({
    accessMode: options.accessMode ?? "control",
    mode: shellModeOf(options.search ?? ""),
    route: createRouteStore(fake.platform),
    narrow,
    rightShown,
    rightTab,
    chatLimit,
    plugins: createPluginsStore(),
    reportKind: (reportId) => options.kinds?.[reportId] ?? null,
    fetchReportKind: (reportId) => {
      fetched.push(reportId);
      return options.fetch === undefined ? Promise.reject(new Error("no report")) : options.fetch(reportId);
    },
    toCenter: () => undefined,
    log: fake.platform.log,
  });
  workspace.start();
  return { fake, workspace, narrow, rightShown, rightTab, chatLimit, fetched, state: () => workspace.store.getState() };
};

const keys = (targets: readonly ViewTarget[]): string[] => targets.map(itemKeyOf);

const goal = (id: string): ViewTarget => ({ view: "goal", goal_id: id });

const reportSummary = (version: number, state: ReportState): ReportSummary => ({
  seq: version,
  id: "r1",
  kind: "review",
  workflow_id: "w1",
  session_id: "s1",
  goal_id: "g1",
  name: "plan",
  waiting: state === "waiting",
  version_count: version,
  latest: { version, title: `Plan v${String(version)}`, session: "s1", role: null, state, at: version },
});

describe("f_7_workspace", () => {
  it("f_7_workspace_deep_link_places_the_target_and_the_same_object_keeps_its_mount", () => {
    const { fake, state } = setup({ hash: "#view=goal&goal_id=g1" });
    expect(state().front).toBe("goal");
    expect(state().classes["goal"]?.target).toEqual(goal("g1"));
    expect(state().classes["goal"]?.serial).toBe(1);
    expect(fake.hash.read()).toBe("#view=goal&goal_id=g1");

    fake.hash.visit("#view=goal&goal_id=g1&workflow_id=w1");
    expect(state().classes["goal"]?.target).toEqual({ view: "goal", goal_id: "g1", workflow_id: "w1" });
    expect(state().classes["goal"]?.serial).toBe(1);

    fake.hash.visit("#view=goal&goal_id=g2");
    fake.hash.visit("#view=journal");
    expect(state().classes["goal"]?.serial).toBe(3);
    expect(keys(state().classes["goal"]?.recent ?? [])).toEqual(keys([{ view: "journal" }, goal("g2"), goal("g1")]));
    expect(fake.hash.writes()).toEqual([]);
  });

  it("f_7_workspace_a_link_still_on_its_way_is_not_overwritten_by_a_projection", () => {
    const { fake, rightTab, state } = setup();
    fake.hash.write("#view=job&job_id=j1");
    rightTab.set("router");
    expect(fake.hash.read()).toBe("#view=job&job_id=j1");
    fake.hash.visit(fake.hash.read());
    expect(state().front).toBe("job");
    expect(state().classes["job"]?.target).toEqual({ view: "job", job_id: "j1" });
  });

  it("f_7_workspace_recent_keeps_the_latest_ten_and_new_classes_follow_the_fixed_ones", () => {
    const { fake, workspace, state } = setup();
    for (let index = 0; index < 12; index += 1) {
      workspace.open({ view: "job", job_id: `j${index}` });
    }
    expect(state().tabs).toEqual(["session", "review", "presentation", "goal", "bash", "job"]);
    expect(state().front).toBe("job");
    const recent = state().classes["job"]?.recent ?? [];
    expect(recent).toHaveLength(10);
    expect(recent[0]).toEqual({ view: "job", job_id: "j11" });
    expect(fake.hash.read()).toBe("#view=job&job_id=j11");
    expect(setup({ accessMode: "readonly" }).state().tabs).toEqual(["session", "review", "presentation", "goal"]);
  });

  it("f_7_workspace_sessions_take_sub_tabs_and_the_limit_evicts_the_least_recently_seen_unpinned", () => {
    const { fake, workspace, chatLimit, state } = setup({ chatLimit: 3 });
    for (const id of ["s1", "s2", "s3"]) {
      workspace.open({ view: "session", session_id: id });
    }
    expect(state().chats).toEqual(["s1", "s2", "s3"]);
    expect(state().chatFront).toBe("s3");
    expect(workspace.chat.getNodeById(NEW_CHAT)).toBeUndefined();
    expect(fake.hash.read()).toBe("#view=session&session_id=s3");

    workspace.togglePin("s1");
    workspace.open({ view: "session", session_id: "s4" });
    expect(state().chats).toEqual(["s1", "s3", "s4"]);
    expect(state().pinned).toEqual(["s1"]);

    workspace.togglePin("s3");
    expect(workspace.canPin()).toBe(false);
    workspace.togglePin("s4");
    expect(state().pinned).toEqual(["s1", "s3"]);

    workspace.showNewChat();
    expect(state().chatFront).toBeNull();
    expect(fake.hash.read()).toBe("");

    chatLimit.set(2);
    expect(state().chats).toEqual(["s3", "s4"]);
    expect(state().pinned).toEqual(["s3"]);
  });

  it("f_7_workspace_pages_cover_the_desk_and_closing_restores_the_front_hash", () => {
    const { fake, workspace, state } = setup({ hash: "#view=goal&goal_id=g1" });
    const before = state().hideGen["goal"] ?? 0;
    workspace.open({ view: "config" });
    expect(state().page).toBe("config");
    expect(state().visible).toContain("page:config");
    expect(state().visible).not.toContain("goal");
    expect(state().hideGen["goal"]).toBe(before + 1);
    expect(fake.hash.read()).toBe("#view=config");

    workspace.closePage();
    expect(state().page).toBeNull();
    expect(state().visible).toContain("goal");
    expect(fake.hash.read()).toBe("#view=goal&goal_id=g1");
  });

  it("f_7_workspace_invalid_link_keeps_the_raw_hash_and_dismiss_returns_to_the_front", () => {
    const { fake, workspace, state } = setup({ hash: "#view=journal" });
    fake.hash.visit("#view=nope&x=1");
    expect(state().invalid).toBe("#view=nope&x=1");
    expect(state().classes["goal"]?.target).toEqual({ view: "journal" });
    expect(fake.hash.read()).toBe("#view=nope&x=1");
    expect(eventsOf(fake.logs(), "navigation.invalid_target")).toHaveLength(1);
    workspace.dismissInvalid();
    expect(state().invalid).toBeNull();
    expect(fake.hash.read()).toBe("#view=journal");
  });

  it("f_7_workspace_reports_are_placed_by_kind_and_unknown_kinds_are_fetched", async () => {
    const { fake, workspace, fetched, state } = setup({
      kinds: { r1: "review" },
      fetch: (reportId) => (reportId === "r2" ? Promise.resolve("presentation") : Promise.reject(new Error("gone"))),
    });
    workspace.open({ view: "report", report_id: "r1" });
    expect(state().front).toBe("review");

    workspace.open({ view: "report", report_id: "r2" });
    expect(state().front).toBe("review");
    await settle();
    expect(fetched).toEqual(["r2"]);
    expect(state().front).toBe("presentation");
    expect(fake.hash.read()).toBe("#view=report&report_id=r2");

    fake.hash.visit("#view=report&report_id=r3");
    await settle();
    expect(state().reportFailure?.reportId).toBe("r3");
    expect(eventsOf(fake.logs(), "navigation.report_unresolved").map((entry) => entry.fields["report_id"])).toEqual(["r3"]);
    expect(fake.hash.read()).toBe("#view=report&report_id=r3");
    workspace.dismissReportFailure();
    expect(fake.hash.read()).toBe("#view=report&report_id=r2");
  });

  it("f_7_workspace_arrivals_mark_fresh_and_hold_the_front_object_when_asked", () => {
    const { fake, workspace, state } = setup({ hash: "#view=goal&goal_id=g1", kinds: { r1: "review" } });
    const report: ViewTarget = { view: "report", report_id: "r1" };
    workspace.arrive(report, "review", { holdIfFront: true });
    expect(state().front).toBe("goal");
    expect(state().classes["review"]?.target).toEqual(report);
    expect(state().classes["review"]?.fresh).toEqual([itemKeyOf(report)]);

    workspace.arrive(goal("g2"), null, { holdIfFront: true });
    expect(state().classes["goal"]?.target).toEqual(goal("g1"));
    expect(state().classes["goal"]?.fresh).toEqual([itemKeyOf(goal("g2"))]);
    expect(keys(state().classes["goal"]?.recent ?? [])).toEqual(keys([goal("g2"), goal("g1")]));
    expect(fake.hash.read()).toBe("#view=goal&goal_id=g1");

    workspace.open(report);
    expect(state().classes["review"]?.fresh).toEqual([]);
    workspace.open(goal("g2"));
    expect(state().classes["goal"]?.fresh).toEqual([]);
  });

  it("f_7_workspace_hide_generations_cover_classes_sub_tabs_and_the_right_tab", () => {
    const { workspace, rightTab, rightShown, state } = setup();
    expect(state().visible).toEqual(["chat-new", "right:board", "session"]);
    rightTab.set("reports");
    expect(state().hideGen["right:board"]).toBe(1);
    rightShown.set(false);
    expect(state().hideGen["right:reports"]).toBe(1);
    workspace.open(goal("g1"));
    expect(state().hideGen["session"]).toBe(1);
    expect(state().hideGen[NEW_CHAT]).toBe(1);
    expect(state().visible).toEqual(["goal"]);
  });

  it.each([
    { link: "#view=report&report_id=r1&version=1", shown: "waiting" as const, front: 1 },
    { link: "#view=report&report_id=r1", shown: "waiting" as const, front: 1 },
    { link: "#view=report&report_id=r1&version=1", shown: "answered" as const, front: 2 },
    { link: "#view=report&report_id=r1", shown: "answered" as const, front: 2 },
  ])("f_7_follow_a_new_version_keeps_the_shown_version_in_front_only_while_it_waits ($link, $shown)", async ({ link, shown, front }) => {
    const v1: ViewTarget = { view: "report", report_id: "r1", version: 1 };
    const v2: ViewTarget = { view: "report", report_id: "r1", version: 2 };
    const { fake, workspace, state } = setup({ hash: link, kinds: { r1: "review" } });
    const listed = { items: [reportSummary(1, shown)] };
    fake.http.handle(() => json(200, { items: listed.items, has_more: false }));
    const queryClient = createQueryClient();
    const off = followReports({ queryClient, queries: createDeskQueries(createDeskClient(fake.platform, "control"), Promise.resolve()), workspace });
    await settle();
    expect(fake.hash.read()).toBe(link);

    listed.items = [reportSummary(2, "waiting")];
    await queryClient.invalidateQueries();
    await settle();
    expect(state().front).toBe("review");
    expect(state().classes["review"]?.target).toEqual(front === 1 ? v1 : v2);
    expect(state().classes["review"]?.recent[0]).toEqual(v2);
    expect(state().classes["review"]?.fresh).toEqual(front === 1 ? [itemKeyOf(v2)] : []);
    expect(fake.hash.read()).toBe(front === 1 ? "#view=report&report_id=r1&version=1" : "#view=report&report_id=r1&version=2");

    workspace.open(v2);
    expect(state().classes["review"]?.target).toEqual(v2);
    expect(state().classes["review"]?.fresh).toEqual([]);
    off();
  });

  it("f_7_workspace_show_empty_remounts_the_class_without_an_object", () => {
    const { fake, workspace, state } = setup({ hash: "#view=goal&goal_id=g1" });
    workspace.open({ view: "session", session_id: "s1" });
    workspace.showEmpty("goal");
    expect(state().front).toBe("goal");
    expect(state().classes["goal"]?.target).toBeNull();
    expect(state().classes["goal"]?.serial).toBe(2);
    expect(keys(state().classes["goal"]?.recent ?? [])).toEqual(keys([goal("g1")]));
    expect(fake.hash.read()).toBe("");
  });

  it("f_7_workspace_panel_window_shows_only_its_panel_and_never_writes_the_hash", () => {
    const { fake, workspace, state } = setup({ search: "?panel=notes%2Fside", hash: "#view=goal&goal_id=g1" });
    expect(state().mode).toEqual({ kind: "panel", id: "notes/side" });
    workspace.open(goal("g2"));
    expect(state().visible).toEqual(["right:notes/side"]);
    expect(fake.hash.writes()).toEqual([]);
    expect(shellModeOf("?solo")).toEqual({ kind: "solo", classId: null });
    expect(shellModeOf("")).toEqual({ kind: "desk" });
  });

  it("f_7_workspace_solo_class_window_starts_on_the_empty_class_and_follows_the_hash", () => {
    expect(shellModeOf("?solo=session")).toEqual({ kind: "solo", classId: "session" });
    expect(shellModeOf("?solo=goal")).toEqual({ kind: "solo", classId: "goal" });
    expect(shellModeOf("?solo=")).toEqual({ kind: "solo", classId: null });
    expect(shellModeOf("?solo=review")).toEqual({ kind: "invalid", id: "review" });
    const { fake, state } = setup({ search: "?solo=goal" });
    expect(state().front).toBe("goal");
    expect(state().classes["goal"]?.target).toBeNull();
    expect(state().visible).toContain("goal");
    expect(fake.hash.read()).toBe("");
    fake.hash.visit("#view=goal&goal_id=g1");
    expect(state().classes["goal"]?.target).toEqual(goal("g1"));
    const session = setup({ search: "?solo=session" });
    expect(session.state().front).toBe("session");
    expect(session.state().visible).toContain(NEW_CHAT);
    const invalid = setup({ search: "?solo=nope", hash: "#view=goal&goal_id=g1" });
    invalid.workspace.open(goal("g2"));
    expect(invalid.state().visible.filter((id) => id === "goal" || id === "session")).toEqual([]);
    expect(invalid.fake.hash.writes()).toEqual([]);
  });

  it("f_7_workspace_narrow_maximizes_the_active_tabset_and_desktop_restores_it", () => {
    const { workspace, narrow, state } = setup({ hash: "#view=goal&goal_id=g1" });
    const shownClasses = () => state().visible.filter((id) => state().tabs.includes(id));
    workspace.outer.doAction(Actions.moveNode("goal", "classes", DockLocation.RIGHT, -1, true));
    expect(shownClasses()).toHaveLength(2);
    narrow.set(true);
    expect(workspace.outer.getMaximizedTabset()).toBe(workspace.outer.getActiveTabset());
    expect(shownClasses()).toEqual(["goal"]);
    narrow.set(false);
    expect(workspace.outer.getMaximizedTabset()).toBeUndefined();
    expect(shownClasses()).toHaveLength(2);
  });
});
