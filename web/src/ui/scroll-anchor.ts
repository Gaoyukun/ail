export const PIN_THRESHOLD_PX = 36;
export const NEAR_START_PX = 240;

const UPWARD_KEYS: readonly string[] = Object.freeze(["ArrowUp", "PageUp", "Home"]);

export interface Follower {
  readonly scrollToEnd: () => void;
  readonly isAtEnd: (threshold?: number) => boolean;
}

export interface ScrollAnchor {
  readonly subscribe: (listener: () => void) => () => void;
  readonly getState: () => boolean;
  readonly scrollElement: () => HTMLElement | null;
  readonly settle: () => void;
  readonly jumpToEnd: () => void;
  readonly release: () => void;
  readonly bindScroll: (element: HTMLElement, follower: Follower) => () => void;
  readonly bindContent: (element: HTMLElement) => () => void;
}

const distanceToEnd = (element: HTMLElement): number => element.scrollHeight - element.clientHeight - element.scrollTop;

export const createScrollAnchor = (): ScrollAnchor => {
  const listeners = new Set<() => void>();
  let pinned = true;
  let bound: { readonly element: HTMLElement; readonly follower: Follower } | null = null;
  let lastTop = 0;
  let programmatic = 0;

  const pin = (next: boolean): void => {
    if (pinned !== next) {
      pinned = next;
      for (const listener of listeners) {
        listener();
      }
    }
  };

  const toEnd = (): void => {
    if (bound === null) {
      return;
    }
    const { element, follower } = bound;
    programmatic += 1;
    try {
      follower.scrollToEnd();
      const end = Math.max(0, element.scrollHeight - element.clientHeight);
      if (Math.abs(element.scrollTop - end) > 1) {
        element.scrollTop = end;
      }
      lastTop = element.scrollTop;
    } finally {
      programmatic -= 1;
    }
  };

  const settle = (): void => {
    if (pinned && bound !== null && !bound.follower.isAtEnd(1)) {
      toEnd();
    }
  };

  const bindScroll = (element: HTMLElement, follower: Follower): (() => void) => {
    const current = { element, follower };
    bound = current;
    lastTop = element.scrollTop;
    const onWheel = (event: WheelEvent): void => {
      if (event.deltaY < 0) {
        pin(false);
      }
    };
    const onKey = (event: KeyboardEvent): void => {
      if (UPWARD_KEYS.includes(event.key)) {
        pin(false);
      }
    };
    const onScroll = (): void => {
      const top = element.scrollTop;
      if (programmatic === 0) {
        if (distanceToEnd(element) <= PIN_THRESHOLD_PX) {
          pin(true);
        } else if (top < lastTop - 2) {
          pin(false);
        }
      }
      lastTop = top;
    };
    element.addEventListener("wheel", onWheel, { passive: true });
    element.addEventListener("keydown", onKey);
    element.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      element.removeEventListener("wheel", onWheel);
      element.removeEventListener("keydown", onKey);
      element.removeEventListener("scroll", onScroll);
      if (bound === current) {
        bound = null;
      }
    };
  };

  const bindContent = (content: HTMLElement): (() => void) => {
    const observer = new ResizeObserver(() => {
      if (pinned && bound !== null && distanceToEnd(bound.element) > 1) {
        toEnd();
      }
    });
    observer.observe(content);
    return () => observer.disconnect();
  };

  return Object.freeze({
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getState: () => pinned,
    scrollElement: () => bound?.element ?? null,
    settle,
    jumpToEnd: () => {
      pin(true);
      toEnd();
    },
    release: () => pin(false),
    bindScroll,
    bindContent,
  });
};
