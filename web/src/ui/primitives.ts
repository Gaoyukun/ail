import { useState } from "react";
import {
  NARROW_QUERY,
  useClockStore,
  useMediaStore,
  useNavigate,
  useRouteStore,
  useViewport as useViewportStore,
  useWorkspaceState,
} from "../runtime/react.tsx";
import type { ClockGranularity, ParsedView, ViewTarget, Viewport } from "../runtime/react.tsx";

export { NARROW_QUERY };

export const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

export const useClock = (granularity: ClockGranularity): number => useClockStore(granularity);

export const useMediaQuery = (query: string): boolean => useMediaStore(query);

export const useViewport = (): Viewport => useViewportStore();

export const useRoute = (): ParsedView => useRouteStore();

export const useNavigation = (): ((target: ViewTarget) => void) => useNavigate();

export const useTabOverlayState = (tabId: string): readonly [boolean, (open: boolean) => void] => {
  const hideGen = useWorkspaceState((state) => state.hideGen[tabId] ?? 0);
  const [openedAt, setOpenedAt] = useState<number | null>(null);
  const onOpenChange = (open: boolean): void => {
    setOpenedAt(open ? hideGen : null);
  };
  return [openedAt === hideGen, onOpenChange];
};

export type Mount<T extends Element> = (element: T) => (() => void) | undefined;

export const mountRef =
  <T extends Element>(mount: Mount<T>) =>
  (element: T | null): (() => void) | undefined =>
    element === null ? undefined : mount(element);
