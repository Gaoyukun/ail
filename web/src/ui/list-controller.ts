export interface ListRange {
  readonly start: number;
  readonly end: number;
}

export interface ListTarget {
  readonly scrollToIndex: (index: number) => void;
}

export interface ListController {
  readonly subscribe: (listener: () => void) => () => void;
  readonly range: () => ListRange | null;
  readonly setRange: (range: ListRange | null) => void;
  readonly attach: (target: ListTarget) => () => void;
  readonly scrollToIndex: (index: number) => void;
}

export const createListController = (): ListController => {
  const listeners = new Set<() => void>();
  let current: ListRange | null = null;
  let target: ListTarget | null = null;
  return Object.freeze({
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    range: () => current,
    setRange: (next: ListRange | null) => {
      if (next?.start === current?.start && next?.end === current?.end) {
        return;
      }
      current = next;
      for (const listener of listeners) {
        listener();
      }
    },
    attach: (next: ListTarget) => {
      target = next;
      return () => {
        if (target === next) {
          target = null;
        }
      };
    },
    scrollToIndex: (index: number) => {
      if (target === null) {
        throw new Error(`the list is not mounted; cannot scroll to row ${index}`);
      }
      target.scrollToIndex(index);
    },
  });
};
