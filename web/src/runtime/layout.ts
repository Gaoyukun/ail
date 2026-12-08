import type { ComponentType } from "react";
import { createStore } from "zustand/vanilla";
import type { ImplicitPreference } from "../domain/implicit-preference.ts";
import type { ReadStore } from "../domain/live.ts";
import type { Viewport } from "../domain/model.ts";
import type { KeyInput } from "../domain/ports.ts";
import type { Columns } from "../domain/preferences.ts";

export type { Columns, Viewport };

export const NARROW_QUERY = "(max-width: 1023px)";

export const COLUMN_MIN = Object.freeze({ left: 200, center: 400, right: 320 });

export type Region = "left" | "center" | "right";

export type Side = "left" | "right";

export const REGIONS: readonly Region[] = Object.freeze(["left", "center", "right"]);

export type ShellTheme =
  | { readonly layout: "skin" }
  | { readonly layout: "world" | "custom"; readonly id: string; readonly Root: ComponentType };

export type RegionHost = "layout" | "overlay";

export interface FocusRequest {
  readonly region: Region;
  readonly seq: number;
}

export interface LayoutState {
  readonly theme: ShellTheme;
  readonly screen: Region;
  readonly overlay: Region | null;
  readonly focus: FocusRequest | null;
}

export interface Layout {
  readonly store: ReadStore<LayoutState>;
  readonly columns: ImplicitPreference<Columns>;
  readonly setTheme: (theme: ShellTheme) => void;
  readonly request: (region: Region) => void;
  readonly step: (delta: -1 | 1) => void;
  readonly toggle: (side: Side) => void;
  readonly toCenter: () => void;
  readonly closeOverlay: () => void;
  readonly mount: (region: Region, host: RegionHost) => () => void;
  readonly focused: (request: FocusRequest) => void;
  readonly onKey: (input: KeyInput) => void;
}

const REGION_NAMES: Readonly<Record<Region, string>> = Object.freeze({
  left: "LeftRegion",
  center: "CenterRegion",
  right: "RightRegion",
});

const KEYS: Readonly<Record<string, Region>> = Object.freeze({ Digit1: "left", Digit2: "center", Digit3: "right" });

export interface LayoutDeps {
  readonly narrow: ReadStore<boolean>;
  readonly columns: ImplicitPreference<Columns>;
}

export const createLayout = ({ narrow, columns }: LayoutDeps): Layout => {
  const store = createStore<LayoutState>(() => ({
    theme: { layout: "skin" },
    screen: "center",
    overlay: null,
    focus: null,
  }));
  const mounted = new Map<Region, RegionHost>();
  let focusSeq = 0;

  const openColumn = (side: Side, open: boolean): void => {
    const current = columns.getState();
    if (current[side].open !== open) {
      columns.commit({ ...current, [side]: { ...current[side], open } });
    }
  };

  const request = (region: Region): void => {
    const state = store.getState();
    focusSeq += 1;
    const focus = { region, seq: focusSeq };
    if (state.theme.layout === "skin") {
      if (region !== "center" && !narrow.getState()) {
        openColumn(region, true);
      }
      store.setState({ screen: region, focus });
      return;
    }
    const host = mounted.get(region);
    store.setState({ screen: region, overlay: host === "layout" ? null : region, focus });
  };

  const step = (delta: -1 | 1): void => {
    const next = REGIONS[REGIONS.indexOf(store.getState().screen) + delta];
    if (next !== undefined) {
      store.setState({ screen: next });
    }
  };

  const toggle = (side: Side): void => {
    if (narrow.getState()) {
      store.setState({ screen: store.getState().screen === side ? "center" : side });
      return;
    }
    openColumn(side, !columns.getState()[side].open);
  };

  const toCenter = (): void => {
    if (narrow.getState() && store.getState().screen !== "center") {
      store.setState({ screen: "center" });
    }
  };

  const mount = (region: Region, host: RegionHost): (() => void) => {
    const existing = mounted.get(region);
    if (existing !== undefined) {
      throw new Error(
        `${REGION_NAMES[region]} is already mounted (${existing}); a region can be mounted in only one place at a time`,
      );
    }
    mounted.set(region, host);
    return () => {
      if (mounted.get(region) === host) {
        mounted.delete(region);
      }
    };
  };

  const onKey = (input: KeyInput): void => {
    if (input.key === "Escape" && !input.defaultPrevented) {
      const state = store.getState();
      if (state.overlay !== null) {
        store.setState({ overlay: null });
      } else {
        toCenter();
      }
      return;
    }
    const region = KEYS[input.code];
    if (region === undefined || !input.altKey || input.ctrlKey || input.metaKey || input.shiftKey) {
      return;
    }
    input.preventDefault();
    request(region);
  };

  return Object.freeze({
    store,
    columns,
    setTheme: (theme: ShellTheme) => {
      store.setState({ theme, overlay: null });
    },
    request,
    step,
    toggle,
    toCenter,
    closeOverlay: () => {
      store.setState({ overlay: null });
    },
    mount,
    focused: (done: FocusRequest) => {
      if (store.getState().focus?.seq === done.seq) {
        store.setState({ focus: null });
      }
    },
    onKey,
  });
};
