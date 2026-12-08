import type { ChatBlock } from "../runtime/react.tsx";
import type { COMPOSER_ITEMS } from "../runtime/reads.tsx";
import type { Session, SessionConfig } from "../runtime/views.tsx";

export const OUTLINE_MIN_WIDTH = 640;
export const OUTLINE_MIN_TURNS = 2;

export interface OutlinePrompt {
  readonly turnId: string;
  readonly index: number;
  readonly text: string;
}

export const outlinePrompts = (blocks: readonly ChatBlock[]): readonly OutlinePrompt[] => {
  const asked = new Map<string, string>();
  for (const block of blocks) {
    if (block.kind === "user_message" && !asked.has(block.turn_id)) {
      asked.set(block.turn_id, block.summary);
    }
  }
  const listed = new Set<string>();
  const prompts: OutlinePrompt[] = [];
  blocks.forEach((block, index) => {
    if (!listed.has(block.turn_id)) {
      listed.add(block.turn_id);
      prompts.push({ turnId: block.turn_id, index, text: asked.get(block.turn_id) ?? block.summary });
    }
  });
  return prompts;
};

export const outlineVisible = (width: number, prompts: readonly OutlinePrompt[]): boolean =>
  width >= OUTLINE_MIN_WIDTH && prompts.length >= OUTLINE_MIN_TURNS;

export const activePrompt = (prompts: readonly OutlinePrompt[], firstRow: number | null): number => {
  if (firstRow === null) {
    return prompts.length - 1;
  }
  return prompts.reduce((active, prompt, at) => (prompt.index <= firstRow ? at : active), 0);
};

export const tickMagnification = (distance: number): number => {
  const away = Math.abs(distance);
  return away === 0 ? 1 : away === 1 ? 0.55 : away === 2 ? 0.2 : 0;
};

export const exceedsLines = (contentPx: number, linePx: number, lines: number): boolean =>
  Number.isFinite(linePx) && linePx > 0 && contentPx > linePx * lines + 1;

export type ComposerItem = (typeof COMPOSER_ITEMS)[number];

export interface ComposerItemSetting {
  readonly id: ComposerItem;
  readonly visible: boolean;
}

export const composerBar = (items: readonly ComposerItemSetting[], available: ReadonlySet<ComposerItem>): readonly ComposerItem[] =>
  items.filter((item) => item.visible && available.has(item.id)).map((item) => item.id);

export const PLACED_CATEGORIES: Readonly<Partial<Record<SessionConfig["category"], ComposerItem>>> = Object.freeze({
  model: "model",
  thought_level: "thinking",
});

export const extraConfigs = (configs: readonly SessionConfig[], bar: readonly ComposerItem[]): readonly SessionConfig[] =>
  configs.filter((config) => {
    const place = PLACED_CATEGORIES[config.category];
    return config.options.length > 0 && (place === undefined || !bar.includes(place));
  });

export const configLocked = (status: Session["status"]): boolean => status === "queued" || status === "failed";

export const SEARCH_FROM = 12;

export const matchingOptions = (config: SessionConfig, query: string): SessionConfig["options"] => {
  const wanted = query.trim().toLowerCase();
  return wanted === ""
    ? config.options
    : config.options.filter((option) => option.name.toLowerCase().includes(wanted) || option.id.toLowerCase().includes(wanted));
};

export const optionName = (config: SessionConfig): string =>
  config.options.find((option) => option.id === config.current)?.name ?? config.current;

const LOGOS: Readonly<Record<string, string>> = Object.freeze({
  antigravity: "antigravity",
  agy: "antigravity",
  claude: "claude",
  devin: "devin",
  codex: "openai",
});

export const harnessLogo = (harness: string): string | null => LOGOS[harness] ?? null;
