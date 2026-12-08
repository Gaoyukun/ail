import type { Instance } from "./instance.ts";
import type { Page, Viewport } from "./page.ts";

export interface WalkContext {
  readonly instance: Instance;
  readonly open: (url: string, viewport?: Viewport) => Promise<Page>;
  readonly log: (line: string) => void;
}

export interface Walk {
  readonly name: string;
  readonly run: (context: WalkContext) => Promise<void>;
}

export const defineWalk = (name: string, run: (context: WalkContext) => Promise<void>): Walk => Object.freeze({ name, run });

export const pathOf = (url: string): string => {
  const parsed = new URL(url);
  return `${parsed.pathname}${parsed.search}`;
};
