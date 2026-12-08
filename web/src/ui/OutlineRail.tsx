import { useState, useSyncExternalStore } from "react";
import { useWords } from "../i18n/index.ts";
import { activePrompt, tickMagnification } from "./chat-derive.ts";
import type { OutlinePrompt } from "./chat-derive.ts";
import { CHAT_WORDS, fill } from "./chat-words.ts";
import type { ListController } from "./list-controller.ts";
import { REDUCED_MOTION_QUERY, useMediaQuery } from "./primitives.ts";
import styles from "./outline-rail.module.css";

const RESTING_WIDTH = 10;
const ACTIVE_WIDTH = 18;
const MAGNIFIED_WIDTH = 26;
const RESTING_HEIGHT = 2;
const MAGNIFIED_HEIGHT = 4;

export const OutlineRail = ({ prompts, controller }: { readonly prompts: readonly OutlinePrompt[]; readonly controller: ListController }) => {
  const { t } = useWords(CHAT_WORDS);
  const range = useSyncExternalStore(controller.subscribe, controller.range);
  const reduced = useMediaQuery(REDUCED_MOTION_QUERY);
  const [hovered, setHovered] = useState<number | null>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const active = activePrompt(prompts, range?.start ?? null);
  const attention = hovered ?? focused;
  return (
    <div
      className={styles.rail}
      role="tablist"
      aria-orientation="vertical"
      aria-label={t("outline.label")}
      onPointerLeave={() => setHovered(null)}
      data-outline-rail=""
    >
      {prompts.map((prompt, at) => {
        const magnified = reduced || attention === null ? 0 : tickMagnification(at - attention);
        const resting = at === active ? ACTIVE_WIDTH : RESTING_WIDTH;
        return (
          <div key={prompt.turnId} className={styles.slot} onPointerEnter={() => setHovered(at)}>
            <button
              type="button"
              role="tab"
              className={styles.target}
              aria-selected={at === active}
              aria-label={fill(t("outline.item"), { i: at + 1, n: prompts.length, text: prompt.text })}
              onClick={() => controller.scrollToIndex(prompt.index)}
              onFocus={() => setFocused(at)}
              onBlur={() => setFocused(null)}
              data-outline-turn={prompt.turnId}
            >
              <span
                className={styles.pill}
                data-active={at === active}
                data-attention={at === attention}
                style={{
                  inlineSize: resting + magnified * (MAGNIFIED_WIDTH - resting),
                  blockSize: RESTING_HEIGHT + magnified * (MAGNIFIED_HEIGHT - RESTING_HEIGHT),
                }}
              />
            </button>
            {at === attention ? (
              <div className={styles.preview} aria-hidden="true">
                <span>{prompt.text}</span>
              </div>
            ) : null}
          </div>
        );
      })}
    </div>
  );
};
