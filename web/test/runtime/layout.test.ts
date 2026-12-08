import { describe, expect, it } from "vitest";
import type { ImplicitPreference } from "../../src/domain/implicit-preference.ts";
import type { KeyInput } from "../../src/domain/ports.ts";
import { ColumnsPreference } from "../../src/domain/preferences.ts";
import type { Columns } from "../../src/domain/preferences.ts";
import { createLayout } from "../../src/runtime/layout.ts";

const key = (code: string, modifiers: Partial<Pick<KeyInput, "altKey" | "ctrlKey" | "metaKey" | "shiftKey" | "defaultPrevented">>) => {
  const prevented: string[] = [];
  const input: KeyInput = {
    key: code === "Escape" ? "Escape" : code.slice(-1),
    code,
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    defaultPrevented: false,
    ...modifiers,
    preventDefault: () => {
      prevented.push(code);
    },
  };
  return { input, prevented };
};

interface ColumnsBench extends ImplicitPreference<Columns> {
  readonly commits: Columns[];
}

const columnsOf = (initial: Columns = ColumnsPreference.initial): ColumnsBench => {
  const listeners = new Set<() => void>();
  const commits: Columns[] = [];
  const box = { value: initial };
  const set = (value: Columns): void => {
    box.value = value;
    for (const listener of listeners) {
      listener();
    }
  };
  return {
    handle: ColumnsPreference,
    getState: () => box.value,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    set,
    commit: (value) => {
      commits.push(value);
      set(value);
    },
    commits,
  };
};

const fixed = (value: boolean) => ({ subscribe: () => () => undefined, getState: () => value });

const Root = () => null;

describe("f_7_layout", () => {
  it("f_7_alt_keys_open_and_focus_regions_in_the_skin_layout", () => {
    const columns = columnsOf({ left: { width: 260, open: false }, right: { width: 400, open: true } });
    const layout = createLayout({ narrow: fixed(false), columns });
    const alt1 = key("Digit1", { altKey: true });
    layout.onKey(alt1.input);
    expect(alt1.prevented).toEqual(["Digit1"]);
    expect(layout.store.getState()).toMatchObject({ screen: "left", focus: { region: "left", seq: 1 } });
    expect(columns.commits).toEqual([{ left: { width: 260, open: true }, right: { width: 400, open: true } }]);
    layout.onKey(key("Digit3", { altKey: true }).input);
    expect(layout.store.getState()).toMatchObject({ screen: "right", focus: { region: "right", seq: 2 } });
    expect(columns.commits).toHaveLength(1);
    layout.focused({ region: "right", seq: 2 });
    expect(layout.store.getState().focus).toBeNull();
    for (const ignored of [key("Digit2", {}), key("Digit2", { altKey: true, ctrlKey: true }), key("Digit4", { altKey: true })]) {
      layout.onKey(ignored.input);
      expect(ignored.prevented).toEqual([]);
    }
    expect(layout.store.getState().screen).toBe("right");
  });

  it("f_7_column_toggles_write_columns_on_desktop_and_switch_screens_on_narrow", () => {
    const columns = columnsOf();
    const desktop = createLayout({ narrow: fixed(false), columns });
    desktop.toggle("right");
    expect(columns.getState().right).toEqual({ width: 400, open: false });
    desktop.toggle("right");
    expect(columns.commits.map((value) => value.right.open)).toEqual([false, true]);
    expect(desktop.store.getState().screen).toBe("center");
    const narrowColumns = columnsOf();
    const narrow = createLayout({ narrow: fixed(true), columns: narrowColumns });
    narrow.toggle("left");
    expect(narrow.store.getState().screen).toBe("left");
    narrow.toggle("left");
    expect(narrow.store.getState().screen).toBe("center");
    narrow.onKey(key("Digit3", { altKey: true }).input);
    expect(narrow.store.getState().screen).toBe("right");
    expect(narrowColumns.commits).toEqual([]);
  });

  it("f_7_escape_closes_the_narrow_overlay_unless_a_layer_already_took_it", () => {
    const layout = createLayout({ narrow: fixed(true), columns: columnsOf() });
    layout.toggle("right");
    layout.onKey(key("Escape", { defaultPrevented: true }).input);
    expect(layout.store.getState().screen).toBe("right");
    layout.onKey(key("Escape", {}).input);
    expect(layout.store.getState().screen).toBe("center");
  });

  it("f_7_a_region_mounts_in_at_most_one_place", () => {
    const layout = createLayout({ narrow: fixed(false), columns: columnsOf() });
    const release = layout.mount("left", "layout");
    expect(() => layout.mount("left", "overlay")).toThrow(/LeftRegion is already mounted/);
    release();
    layout.mount("left", "overlay")();
    layout.mount("left", "layout");
  });

  it("f_7_regions_the_theme_did_not_mount_open_as_an_overlay", () => {
    const layout = createLayout({ narrow: fixed(false), columns: columnsOf() });
    layout.setTheme({ layout: "world", id: "amber/amber", Root });
    layout.mount("center", "layout");
    layout.request("left");
    expect(layout.store.getState()).toMatchObject({ screen: "left", overlay: "left" });
    layout.request("center");
    expect(layout.store.getState()).toMatchObject({ screen: "center", overlay: null });
    layout.request("right");
    expect(layout.store.getState().overlay).toBe("right");
    layout.onKey(key("Escape", {}).input);
    expect(layout.store.getState().overlay).toBeNull();
  });

  it("f_7_swipe_steps_stop_at_the_outer_screens", () => {
    const layout = createLayout({ narrow: fixed(true), columns: columnsOf() });
    layout.step(1);
    expect(layout.store.getState().screen).toBe("right");
    layout.step(1);
    expect(layout.store.getState().screen).toBe("right");
    layout.step(-1);
    layout.step(-1);
    layout.step(-1);
    expect(layout.store.getState().screen).toBe("left");
  });
});
