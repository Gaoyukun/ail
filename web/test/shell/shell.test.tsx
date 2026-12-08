import { fireEvent } from "@testing-library/react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { COLUMN_MIN } from "../../src/runtime/react.tsx";
import { widthWithin } from "../../src/shell/Desk.tsx";
import { CenterRegion, LeftRegion } from "../../src/shell/regions.tsx";
import { ThreeScreen } from "../../src/shell/Screens.tsx";
import { ControlOnly } from "../../src/ui/ControlOnly.tsx";
import { ErrorBoundary } from "../../src/ui/ErrorBoundary.tsx";
import { ControlBar, ControlBarEnd } from "../../src/ui/bar.tsx";
import { defineArea } from "../../src/ui/contributions.ts";
import type { TabProps } from "../../src/ui/contributions.ts";
import { Popover } from "../../src/ui/overlays.tsx";
import { useNavigation, useTabOverlayState } from "../../src/ui/primitives.ts";
import { eventsOf } from "../support/platform.ts";
import { regionOf, renderClassFrames, renderShell, renderWith } from "../support/shell.tsx";

const shell = renderShell;

const TEXT = Object.freeze({ zh: "测试", en: "Test" });

const Boom = (): never => {
  throw new Error("panel exploded");
};

const JournalCrash = (): never => {
  throw new Error("journal exploded");
};

const ReviewOk = () => <p data-review-ok="">review ok</p>;

const ConfigOk = () => <p data-config-ok="">config ok</p>;

const SectionOk = () => <p data-section-ok="">section ok</p>;

const OverlayView = ({ tabId }: TabProps<"journal">) => {
  const [open, onOpenChange] = useTabOverlayState(tabId);
  return (
    <Popover open={open} onOpenChange={onOpenChange} trigger={<button type="button" data-overlay-trigger="">menu</button>}>
      <p data-popover-body="">popover body</p>
    </Popover>
  );
};

const GoalDraft = ({ target }: TabProps<"goal">) => <input aria-label="draft" data-goal-draft={target.goal_id} defaultValue="" />;

const GoalListStub = () => {
  const navigate = useNavigation();
  return (
    <button type="button" data-goal-list-stub="" onClick={() => navigate({ view: "goal", goal_id: "g1" })}>
      g1
    </button>
  );
};

const SessionNewStub = () => <p data-session-new-stub="">new session</p>;

const EmptyStub = ({ name }: { readonly name: string }) => <p data-empty-stub={name}>{name}</p>;

const ReviewEmptyStub = () => <EmptyStub name="review" />;

const PresentationEmptyStub = () => <EmptyStub name="presentation" />;

const BashEmptyStub = () => <EmptyStub name="bash" />;

const emptyClasses = defineArea({
  area: "test",
  views: [{ view: "goal", Content: GoalDraft }],
  classes: [
    { id: "session", Empty: SessionNewStub },
    { id: "goal", Empty: GoalListStub },
    { id: "review", Empty: ReviewEmptyStub },
    { id: "presentation", Empty: PresentationEmptyStub },
    { id: "bash", Empty: BashEmptyStub },
  ],
});

const Panel = ({ name }: { readonly name: string }) => <p data-panel-body={name}>{name}</p>;

const PanelA = () => <Panel name="a" />;

const PanelB = () => <Panel name="b" />;

const crashingRight = defineArea({ area: "test", rightTabs: [{ id: "boom", order: 1, title: TEXT, about: TEXT, Content: Boom }] });

const crashingJournal = defineArea({
  area: "test",
  views: [{ view: "journal", Content: JournalCrash }],
  classes: [{ id: "review", Empty: ReviewOk }],
});

const overlayJournal = defineArea({ area: "test", views: [{ view: "journal", Content: OverlayView }] });

const goalDrafts = defineArea({ area: "test", views: [{ view: "goal", Content: GoalDraft }] });

const OwnEntry = () => (
  <ControlBar>
    <button type="button" data-own-entry="">
      own
    </button>
  </ControlBar>
);

const GoalWithEnd = ({ target }: TabProps<"goal">) => (
  <ControlBarEnd>
    <button type="button" data-bar-end={target.goal_id}>
      end
    </button>
  </ControlBarEnd>
);

const rowTwo = defineArea({
  area: "test",
  views: [{ view: "goal", Content: GoalWithEnd }],
  classes: [{ id: "review", Empty: OwnEntry }],
});

const configPage = defineArea({
  area: "test",
  pages: [{ id: "config", Content: ConfigOk }],
  sections: [{ page: "config", id: "extra", title: TEXT, Content: SectionOk }],
});

const twoRightTabs = defineArea({
  area: "test",
  rightTabs: [
    { id: "a", order: 1, title: { zh: "甲", en: "A" }, about: { zh: "甲说明", en: "About A" }, Content: PanelA },
    { id: "b", order: 2, title: { zh: "乙", en: "B" }, about: { zh: "乙说明", en: "About B" }, Content: PanelB, controlOnly: true },
  ],
});

const GoalLink = () => {
  const navigate = useNavigation();
  return (
    <button type="button" data-goal-link="" onClick={() => navigate({ view: "goal", goal_id: "g1" })}>
      g1
    </button>
  );
};

const goalLinks = defineArea({
  area: "test",
  views: [{ view: "goal", Content: GoalDraft }],
  rightTabs: [
    { id: "a", order: 1, title: { zh: "甲", en: "A" }, about: { zh: "甲说明", en: "About A" }, Content: GoalLink },
    { id: "b", order: 2, title: { zh: "乙", en: "B" }, about: { zh: "乙说明", en: "About B" }, Content: PanelB },
  ],
});

const CenterOnly = () => <CenterRegion />;

const TwoLefts = () => (
  <ErrorBoundary owner="theme:twice">
    <LeftRegion />
    <LeftRegion />
  </ErrorBoundary>
);

const Canvas = () => <div data-canvas="">world canvas</div>;

const ThreeScreenTheme = () => <ThreeScreen left={<Canvas />} center={<CenterRegion />} right={<p data-right-canvas="">right</p>} />;

const textOf = (element: Element | null | undefined): string => element?.textContent ?? "";

const sizeLayouts = (): void => {
  const measured = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 1000, 800));
  onTestFinished(() => {
    measured.mockRestore();
  });
};

const must = <T extends Element>(root: ParentNode, selector: string): T => {
  const found = root.querySelector<T>(selector);
  if (found === null) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
};

const swipe = (target: Element, dx: number): void => {
  const touch = (x: number) => ({ identifier: 1, clientX: x, clientY: 100, target });
  fireEvent.touchStart(target, { touches: [touch(200)], changedTouches: [touch(200)] });
  fireEvent.touchEnd(target, { touches: [], changedTouches: [touch(200 + dx)] });
};

const escape = Object.freeze({
  key: "Escape",
  code: "Escape",
  altKey: false,
  ctrlKey: false,
  metaKey: false,
  shiftKey: false,
  defaultPrevented: false,
  preventDefault: () => undefined,
});

describe("f_7_shell", () => {
  it("f_7_shell_a_right_tab_crash_stays_inside_its_panel", () => {
    const { container } = shell({ areas: [crashingRight] });
    const right = regionOf(container, "right");
    expect(textOf(right?.querySelector('[data-right-panel="boom"] [role=alert]'))).toContain("panel exploded");
    expect(right?.querySelector('[data-right-tab="boom"]')).not.toBeNull();
    expect(regionOf(container, "left")?.querySelectorAll("[data-left-list]")).toHaveLength(5);
    expect(regionOf(container, "center")?.querySelector("[role=alert]")).toBeNull();
  });

  it("f_7_shell_a_class_crash_stays_inside_its_class", () => {
    const harness = renderClassFrames({ areas: [crashingJournal], hash: "#view=journal" }, ["goal", "review"]);
    const crashed = harness.container.querySelector('[data-class="goal"]');
    expect(textOf(crashed?.querySelector("[role=alert]"))).toContain("journal exploded");
    expect(harness.container.querySelector('[data-class="review"] [data-review-ok]')).not.toBeNull();
    expect(harness.container.querySelector('[data-class="review"] [role=alert]')).toBeNull();
    expect(eventsOf(harness.fake.logs(), "shell.render_crash").map((entry) => entry.fields["owner"])).toContain("goal");
  });

  it("f_7_shell_hiding_a_class_closes_its_overlay", () => {
    const harness = renderClassFrames({ areas: [overlayJournal], hash: "#view=journal" }, ["goal", "review"]);
    const page = harness.container.ownerDocument;
    fireEvent.click(must(harness.container, "[data-overlay-trigger]"));
    expect(page.querySelector("[data-popover-body]")).not.toBeNull();
    harness.step(() => harness.runtime.workspace.showEmpty("review"));
    expect(page.querySelector("[data-popover-body]")).toBeNull();
    harness.step(() => harness.runtime.workspace.open({ view: "journal" }));
    expect(page.querySelector("[data-popover-body]")).toBeNull();
  });

  it("f_7_shell_the_same_object_keeps_its_mount_and_another_object_remounts", () => {
    const harness = renderClassFrames({ areas: [goalDrafts], hash: "#view=goal&goal_id=g1" }, ["goal"]);
    fireEvent.change(must(harness.container, "[data-goal-draft]"), { target: { value: "kept" } });
    harness.step(() => harness.runtime.workspace.open({ view: "goal", goal_id: "g1", workflow_id: "w1" }));
    expect(must<HTMLInputElement>(harness.container, "[data-goal-draft='g1']").value).toBe("kept");
    harness.step(() => harness.runtime.workspace.open({ view: "goal", goal_id: "g2" }));
    expect(must<HTMLInputElement>(harness.container, "[data-goal-draft='g2']").value).toBe("");
  });

  it("f_7_shell_row_two_has_no_shell_entry_menu_and_the_end_slot_follows_open_alone", () => {
    const harness = renderClassFrames({ areas: [rowTwo], hash: "#view=goal&goal_id=g1" }, ["goal", "review"]);
    harness.step(() => harness.runtime.workspace.arrive({ view: "goal", goal_id: "g2" }, null, { holdIfFront: true }));
    const goal = harness.runtime.workspace.store.getState().classes["goal"];
    expect(goal?.recent).toHaveLength(2);
    expect(goal?.fresh).toHaveLength(1);
    expect(harness.container.querySelector("[data-entry-menu]")).toBeNull();
    expect(must(harness.container, '[data-class="review"] [data-control-bar="review"]').firstElementChild?.hasAttribute("data-own-entry")).toBe(true);
    const row = must(harness.container, '[data-control-bar="goal"]').parentElement;
    if (row === null) {
      throw new Error("the goal control bar has no row");
    }
    expect(row.firstElementChild?.getAttribute("data-control-bar")).toBe("goal");
    const marks = ["data-control-bar", "data-open-alone", "data-control-bar-end"];
    const order = [...row.querySelectorAll(marks.map((mark) => `[${mark}]`).join(", "))].map((element) => marks.find((mark) => element.hasAttribute(mark)));
    expect(order).toEqual(marks);
    expect(row.querySelector('[data-control-bar-end="goal"] [data-bar-end="g1"]')).not.toBeNull();
  });

  it("f_7_shell_unparsable_link_shows_an_alert_until_dismissed", () => {
    const harness = shell({ hash: "#view=nope&x=1" });
    const alert = must(harness.container, "[data-invalid-link]");
    expect(textOf(alert)).toContain("无法打开的链接");
    expect(textOf(alert)).toContain("#view=nope&x=1");
    expect(eventsOf(harness.fake.logs(), "navigation.invalid_target")).toHaveLength(1);
    fireEvent.click(must(alert, "button"));
    expect(harness.container.querySelector("[data-invalid-link]")).toBeNull();
  });

  it("f_7_shell_a_page_covers_the_desk_and_back_returns_to_the_front_object", () => {
    const harness = shell({ areas: [configPage], hash: "#view=goal&goal_id=g1" });
    harness.step(() => harness.runtime.workspace.open({ view: "config" }));
    const page = must(harness.container, '[data-page="config"]');
    expect(page.querySelector("[data-config-ok]")).not.toBeNull();
    expect(page.querySelector('[data-page-section="extra"] [data-section-ok]')).not.toBeNull();
    expect(must(harness.container, "[data-desk]").closest("[hidden]")).not.toBeNull();
    expect(harness.fake.hash.read()).toBe("#view=config");
    fireEvent.click(must(page, "[data-back-desk]"));
    expect(harness.container.querySelector("[data-page]")).toBeNull();
    expect(must(harness.container, "[data-desk]").closest("[hidden]")).toBeNull();
    expect(harness.fake.hash.read()).toBe("#view=goal&goal_id=g1");
  });

  it("f_7_shell_solo_window_shows_one_object_or_page_and_the_desk_when_empty", () => {
    const goal = shell({ search: "?solo", hash: "#view=goal&goal_id=g1", areas: [goalDrafts] });
    expect(goal.container.querySelector("[data-desk]")).toBeNull();
    expect(goal.container.querySelector('[data-class="goal"] [data-goal-draft="g1"]')).not.toBeNull();
    expect(goal.container.querySelector("[data-open-alone]")).toBeNull();
    const config = shell({ search: "?solo", hash: "#view=config", areas: [configPage] });
    expect(config.container.querySelector('[data-page="config"] [data-config-ok]')).not.toBeNull();
    expect(config.container.querySelector("[data-back-desk]")).toBeNull();
    expect(shell({ search: "?solo" }).container.querySelector("[data-desk]")).not.toBeNull();
  });

  it("f_7_shell_open_alone_opens_a_solo_window_for_the_object", () => {
    const harness = renderClassFrames({ areas: [goalDrafts], hash: "#view=goal&goal_id=g1" }, ["goal"]);
    fireEvent.click(must(harness.container, '[data-open-alone="#view=goal&goal_id=g1"]'));
    expect(harness.fake.opened()).toEqual(["?solo#view=goal&goal_id=g1"]);
  });

  it("f_7_shell_open_alone_on_the_empty_session_and_goal_classes_only", () => {
    sizeLayouts();
    const harness = shell({ areas: [emptyClasses] });
    const chats = must(harness.container, '[data-region="center"] [data-layer="chats"]');
    expect(chats.querySelector("[data-session-new-stub]")).not.toBeNull();
    const toolbar = [...chats.querySelectorAll(".flexlayout__tab_toolbar button")].map(
      (button) => button.getAttribute("data-open-alone") ?? (button.hasAttribute("data-chat-plus") ? "+" : "?"),
    );
    expect(toolbar).toEqual(["+", "session"]);
    fireEvent.click(must(chats, '[data-open-alone="session"]'));
    expect(harness.fake.opened()).toEqual(["?solo=session"]);
    const goal = renderClassFrames({ areas: [emptyClasses] }, ["goal"]);
    fireEvent.click(must(goal.container, '[data-class="goal"] [data-open-alone="goal"]'));
    expect(goal.fake.opened()).toEqual(["?solo=goal"]);
    const others = renderClassFrames({ areas: [emptyClasses] }, ["review", "presentation", "bash"]);
    for (const classId of ["review", "presentation", "bash"]) {
      expect(must(others.container, `[data-class="${classId}"]`).querySelector(`[data-empty-stub="${classId}"]`)).not.toBeNull();
    }
    expect(others.container.querySelector("[data-open-alone]")).toBeNull();
  });

  it("f_7_shell_solo_class_window_shows_its_empty_state_and_follows_links", () => {
    const goal = shell({ search: "?solo=goal", areas: [emptyClasses] });
    expect(goal.container.querySelector("[data-desk]")).toBeNull();
    expect(regionOf(goal.container, "left")).toBeNull();
    expect(regionOf(goal.container, "right")).toBeNull();
    const frame = must(goal.container, '[data-class="goal"]');
    expect(frame.querySelector('[data-control-bar="goal"]')).not.toBeNull();
    expect(frame.querySelector("[data-goal-list-stub]")).not.toBeNull();
    expect(goal.container.querySelector("[data-open-alone]")).toBeNull();
    expect(goal.fake.document.title()).toBe("Goal");
    expect(goal.fake.document.icon()).toBe("/plugins/shell/static/icons/goal.svg");
    fireEvent.click(must(frame, "[data-goal-list-stub]"));
    expect(goal.fake.hash.read()).toBe("#view=goal&goal_id=g1");
    expect(must(goal.container, '[data-class="goal"] [data-goal-draft]').getAttribute("data-goal-draft")).toBe("g1");
    expect(goal.container.querySelector("[data-desk]")).toBeNull();
    sizeLayouts();
    const session = shell({ search: "?solo=session", areas: [emptyClasses] });
    expect(session.container.querySelector("[data-desk]")).toBeNull();
    expect(regionOf(session.container, "left")).toBeNull();
    expect(session.container.querySelector('[data-layer="chats"] [data-session-new-stub]')).not.toBeNull();
    expect(session.container.querySelector("[data-chat-plus]")).not.toBeNull();
    expect(session.container.querySelector("[data-open-alone]")).toBeNull();
    expect(session.fake.document.title()).toBe("会话");
  });

  it("f_7_shell_solo_window_with_an_unknown_class_shows_the_invalid_panel", () => {
    const harness = shell({ search: "?solo=review", hash: "#view=goal&goal_id=g1", areas: [emptyClasses] });
    expect(textOf(must(harness.container, '[data-invalid-panel="review"]'))).toContain("无法打开的面板");
    expect(harness.container.querySelector("[data-desk]")).toBeNull();
    expect(harness.container.querySelector('[data-class="goal"]')).toBeNull();
    expect(eventsOf(harness.fake.logs(), "navigation.invalid_panel").map((entry) => entry.fields)).toContainEqual({ solo: "review" });
    expect(harness.fake.hash.writes()).toEqual([]);
  });

  it("f_7_shell_panel_window_shows_one_right_tab_and_flags_unknown_ids", () => {
    const panel = shell({ search: "?panel=a", areas: [twoRightTabs] });
    expect(panel.container.querySelector('[data-panel-alone="a"] [data-panel-body="a"]')).not.toBeNull();
    expect(panel.container.querySelector("[data-desk]")).toBeNull();
    const unknown = shell({ search: "?panel=nope", areas: [twoRightTabs] });
    expect(unknown.container.querySelector("[data-invalid-panel]")).toBeNull();
    unknown.step(() => unknown.runtime.plugins.listed({ status: "ready", plugins: [], shellBuild: null }));
    expect(textOf(must(unknown.container, '[data-invalid-panel="nope"]'))).toContain("无法打开的面板");
    expect(eventsOf(unknown.fake.logs(), "navigation.invalid_panel").map((entry) => entry.fields)).toContainEqual({ panel: "nope" });
  });

  it("f_7_shell_right_tabs_are_single_choice_and_remember_the_choice", () => {
    const harness = shell({ areas: [twoRightTabs] });
    const right = must(harness.container, '[data-region="right"]');
    expect(must(right, '[data-right-tab="a"]').getAttribute("aria-selected")).toBe("true");
    expect(must<HTMLElement>(right, '[data-right-panel="b"]').hidden).toBe(true);
    fireEvent.click(must(right, '[data-right-tab="b"]'));
    expect(must(right, '[data-right-tab="b"]').getAttribute("aria-selected")).toBe("true");
    expect(must<HTMLElement>(right, '[data-right-panel="a"]').hidden).toBe(true);
    expect(must(right, '[data-right-panel="b"] h2').textContent).toBe("乙");
    expect(must(right, '[data-right-panel="b"] h2').getAttribute("title")).toBe("乙说明");
    expect(harness.runtime.rightTab.getState()).toBe("b");
    fireEvent.click(must(right, '[data-open-panel="b"]'));
    expect(harness.fake.opened()).toEqual(["?panel=b"]);
    const readonly = shell({ areas: [twoRightTabs], accessMode: "readonly" });
    expect(readonly.container.querySelector('[data-right-tab="b"]')).toBeNull();
  });

  it("f_7_shell_column_width_stays_within_the_room", () => {
    const columns = { left: { width: 260, open: true }, right: { width: 400, open: true } };
    const taken = 400 + COLUMN_MIN.center + 12;
    expect(widthWithin(columns, "left", 900, 1400)).toBe(1400 - taken);
    expect(widthWithin(columns, "left", 10, 1400)).toBe(COLUMN_MIN.left);
    expect(widthWithin({ ...columns, right: { width: 400, open: false } }, "left", 900, 1400)).toBe(900);
    expect(widthWithin(columns, "right", 333.4, 1400)).toBe(333);
  });

  it("f_7_shell_desktop_toggle_collapses_a_column_and_alt_key_reopens_it", () => {
    const harness = shell();
    const page = harness.container.ownerDocument;
    fireEvent.click(must(harness.container, '[data-toggle="left"]'));
    expect(must<HTMLElement>(harness.container, 'aside[data-side="left"]').hidden).toBe(true);
    expect(harness.runtime.layout.columns.getState().left.open).toBe(false);
    harness.altKey(1);
    expect(must<HTMLElement>(harness.container, 'aside[data-side="left"]').hidden).toBe(false);
    expect(page.activeElement).toBe(regionOf(page, "left"));
  });

  it("f_7_shell_narrow_overlays_follow_keys_toggles_and_swipes", () => {
    const harness = shell({ narrow: true });
    const screens = must(harness.container, "[data-screen]");
    const slot = (side: string) => must(harness.container, `[data-screen-slot="${side}"]`);
    expect(screens.getAttribute("data-screen")).toBe("center");
    expect(slot("left").getAttribute("data-open")).toBe("false");
    harness.altKey(1);
    expect(slot("left").getAttribute("data-open")).toBe("true");
    harness.step(() => harness.fake.document.press(escape));
    expect(screens.getAttribute("data-screen")).toBe("center");
    fireEvent.click(must(slot("center"), '[data-toggle="right"]'));
    expect(slot("right").getAttribute("data-open")).toBe("true");
    fireEvent.click(must(slot("right"), '[data-toggle="right"]'));
    expect(screens.getAttribute("data-screen")).toBe("center");
    const body = must(slot("center"), "[data-region='center']");
    swipe(body, 80);
    expect(screens.getAttribute("data-screen")).toBe("left");
    swipe(must(slot("left"), "[data-region='left']"), -80);
    expect(screens.getAttribute("data-screen")).toBe("center");
    harness.fake.document.select(true);
    swipe(body, 80);
    expect(screens.getAttribute("data-screen")).toBe("center");
  });

  it("f_7_shell_narrow_opening_a_center_target_from_an_overlay_returns_to_the_center", () => {
    const harness = shell({ narrow: true, areas: [goalLinks] });
    const screen = () => must(harness.container, "[data-screen]").getAttribute("data-screen");
    const right = must(harness.container, '[data-screen-slot="right"]');
    harness.altKey(3);
    fireEvent.click(must(right, '[data-right-tab="b"]'));
    fireEvent.click(must(right, '[data-right-tab="a"]'));
    expect(screen()).toBe("right");
    fireEvent.click(must(right, "[data-goal-link]"));
    expect(screen()).toBe("center");
    expect(harness.fake.hash.read()).toBe("#view=goal&goal_id=g1");
    harness.altKey(3);
    fireEvent.click(must(right, "[data-goal-link]"));
    expect(screen()).toBe("center");
    harness.altKey(1);
    harness.step(() => harness.runtime.workspace.showEmpty("goal"));
    expect(screen()).toBe("center");
  });

  it("f_7_shell_narrow_background_arrivals_keep_the_overlay", () => {
    const harness = shell({ narrow: true, hash: "#view=session&session_id=s1" });
    const screen = () => must(harness.container, "[data-screen]").getAttribute("data-screen");
    harness.altKey(3);
    harness.step(() => harness.runtime.workspace.arrive({ view: "session", session_id: "s2" }, null, { holdIfFront: false }));
    harness.step(() => harness.runtime.workspace.arrive({ view: "goal", goal_id: "g1" }, null, { holdIfFront: false }));
    expect(harness.fake.hash.read()).toBe("#view=session&session_id=s2");
    expect(harness.runtime.workspace.store.getState().classes["goal"]?.fresh).toHaveLength(1);
    expect(screen()).toBe("right");
  });

  it("f_7_shell_desktop_opening_a_center_target_leaves_the_columns_and_screen_alone", () => {
    const harness = shell({ areas: [goalLinks] });
    harness.altKey(3);
    fireEvent.click(must(must(harness.container, '[data-region="right"]'), "[data-goal-link]"));
    expect(harness.fake.hash.read()).toBe("#view=goal&goal_id=g1");
    expect(harness.runtime.layout.store.getState().screen).toBe("right");
    expect(harness.runtime.layout.columns.getState().right.open).toBe(true);
    expect(must<HTMLElement>(harness.container, 'aside[data-side="right"]').hidden).toBe(false);
  });

  it("f_7_shell_viewport_follows_the_breakpoint", () => {
    const harness = shell({ narrow: true });
    expect(harness.container.querySelector("[data-viewport]")?.getAttribute("data-viewport")).toBe("narrow");
    expect(harness.container.querySelector("[data-screen]")).not.toBeNull();
    expect(harness.container.querySelector("[data-desk]")).toBeNull();
    harness.step(() => harness.fake.media.set("(max-width: 1023px)", false));
    expect(harness.container.querySelector("[data-viewport]")?.getAttribute("data-viewport")).toBe("desktop");
    expect(harness.container.querySelector("[data-screen]")).toBeNull();
    expect(harness.container.querySelector("[data-desk]")).not.toBeNull();
    expect(harness.container.querySelector("[data-switch]")).toBeNull();
  });

  it("f_7_shell_a_region_mounted_twice_throws_into_the_mount_point_boundary", () => {
    const harness = shell({ theme: { layout: "world", id: "test/twice", Root: TwoLefts } });
    const alert = harness.container.querySelector('[data-crashed="theme:twice"] [role=alert]');
    expect(textOf(alert)).toContain("LeftRegion is already mounted");
  });

  it("f_7_shell_alt_key_opens_a_region_the_theme_did_not_mount_as_an_overlay", () => {
    const harness = shell({ theme: { layout: "custom", id: "test/center", Root: CenterOnly } });
    const page = harness.container.ownerDocument;
    expect(regionOf(page, "left")).toBeNull();
    harness.altKey(1);
    const left = regionOf(page, "left");
    expect(left?.closest("[role=dialog]")).not.toBeNull();
    expect(page.activeElement).toBe(left);
    fireEvent.keyDown(left ?? page, { key: "Escape", code: "Escape" });
    expect(regionOf(page, "left")).toBeNull();
    harness.altKey(2);
    expect(page.querySelector("[role=dialog]")).toBeNull();
    expect(page.activeElement).toBe(regionOf(page, "center"));
  });

  it("f_7_shell_three_screen_theme_shares_the_screen_with_keys_and_swipes", () => {
    const harness = shell({ narrow: true, theme: { layout: "world", id: "test/three", Root: ThreeScreenTheme } });
    const page = harness.container.ownerDocument;
    const screens = must(harness.container, "[data-screen]");
    const canvas = must(harness.container, "[data-canvas]");
    expect(screens.getAttribute("data-screen")).toBe("center");
    harness.altKey(3);
    expect(screens.getAttribute("data-screen")).toBe("right");
    expect(page.querySelector("[role=dialog]")).not.toBeNull();
    harness.altKey(1);
    expect(screens.getAttribute("data-screen")).toBe("left");
    harness.step(() => harness.runtime.layout.closeOverlay());
    swipe(canvas, -80);
    expect(screens.getAttribute("data-screen")).toBe("center");
    harness.step(() => harness.runtime.layout.request("left"));
    expect(screens.getAttribute("data-screen")).toBe("left");
  });

  it("f_7_shell_control_only_is_absent_on_the_readonly_plane", () => {
    for (const accessMode of ["control", "readonly"] as const) {
      const { container } = renderWith(
        { accessMode },
        <ControlOnly>
          <button type="button" data-write="">
            write
          </button>
        </ControlOnly>,
      );
      expect(container.querySelector("[data-write]") !== null).toBe(accessMode === "control");
    }
  });
});
