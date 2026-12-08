export const SWIPE_OWNERS =
  'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [data-interactive], ' +
  ".flexlayout__tabset_tabbar_outer, .react-flow, .xterm, iframe";

export const SWIPE_MIN_PX = 50;

const scrollsSideways = (element: Element): boolean => {
  if (element.scrollWidth <= element.clientWidth + 1) {
    return false;
  }
  const overflow = element.ownerDocument.defaultView?.getComputedStyle(element).overflowX;
  return overflow === "auto" || overflow === "scroll";
};

export const swipeOwner = (target: Element, boundary: Element): Element | null => {
  const owner = target.closest(SWIPE_OWNERS);
  if (owner !== null && boundary.contains(owner)) {
    return owner;
  }
  for (let element: Element | null = target; element !== null && element !== boundary; element = element.parentElement) {
    if (scrollsSideways(element)) {
      return element;
    }
  }
  return null;
};

export const swipeStep = (dx: number, dy: number): -1 | 0 | 1 => {
  if (Math.abs(dx) < SWIPE_MIN_PX || Math.abs(dx) <= 2 * Math.abs(dy)) {
    return 0;
  }
  return dx < 0 ? 1 : -1;
};

interface Start {
  readonly id: number;
  readonly x: number;
  readonly y: number;
}

export const attachSwipe = (
  element: HTMLElement,
  enabled: () => boolean,
  step: (delta: -1 | 1) => void,
): (() => void) => {
  const controller = new AbortController();
  const options = { passive: true, capture: true, signal: controller.signal };
  let start: Start | null = null;
  element.addEventListener(
    "touchstart",
    (event) => {
      const touch = event.touches[0];
      start =
        enabled() &&
        event.touches.length === 1 &&
        touch !== undefined &&
        event.target instanceof Element &&
        swipeOwner(event.target, element) === null
          ? { id: touch.identifier, x: touch.clientX, y: touch.clientY }
          : null;
    },
    options,
  );
  element.addEventListener(
    "touchend",
    (event) => {
      const from = start;
      start = null;
      const touch = from === null ? undefined : [...event.changedTouches].find((item) => item.identifier === from.id);
      if (from === null || touch === undefined || !enabled()) {
        return;
      }
      const delta = swipeStep(touch.clientX - from.x, touch.clientY - from.y);
      if (delta !== 0) {
        step(delta);
      }
    },
    options,
  );
  element.addEventListener(
    "touchcancel",
    () => {
      start = null;
    },
    options,
  );
  return () => controller.abort();
};
