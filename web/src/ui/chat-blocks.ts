import type { ChatBlock } from "../runtime/react.tsx";
import type { Folds } from "../runtime/views.tsx";

export const CHAT_BLOCK_KINDS = Object.freeze([
  "user_message",
  "assistant_message",
  "context_injection",
  "event_envelope",
  "system_info",
] as const);

const OPEN_KINDS: readonly string[] = Object.freeze(["user_message", "assistant_message"]);

export const kindFolded = (folds: Folds, kind: string): boolean => folds[kind] ?? !OPEN_KINDS.includes(kind);

export const foldedByDefault =
  (folds: Folds) =>
  (block: ChatBlock): boolean =>
    kindFolded(folds, block.kind);

export const epochChanged = (block: ChatBlock, previous: ChatBlock | null): boolean =>
  previous !== null && previous.context_epoch !== block.context_epoch;

export const formatSize = (bytes: number): string => `${(bytes / 1024).toFixed(1)} KB`;
