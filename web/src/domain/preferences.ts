import { z } from "zod";
import { defineDeskState } from "./desk-state.ts";
import type { DeskStateHandle, JsonValue } from "./desk-state.ts";

const Aliases = z.record(z.string(), z.string());

export const LanguagePreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "language",
  schema: z.enum(["zh", "en"]),
  initial: "zh",
});

export type Language = z.output<typeof LanguagePreference.schema>;

export const ThemePreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "theme",
  schema: z.string().regex(/^(default|[^/\s]+\/[^/\s]+)$/),
  initial: "default",
});

export const dateTokens = (): RegExp => /yyyy|yy|MM|dd|HH|mm/g;

export const validTimeZone = (zone: string): boolean => {
  if (zone === "") {
    return false;
  }
  try {
    return new Intl.DateTimeFormat("en", { timeZone: zone }).resolvedOptions().timeZone !== "";
  } catch (error) {
    if (error instanceof RangeError) {
      return false;
    }
    throw error;
  }
};

export const validDateFormat = (pattern: string): boolean =>
  pattern.length <= 64 &&
  (pattern.match(dateTokens())?.length ?? 0) > 0 &&
  /^[ ./:,_年月日时分-]*$/.test(pattern.replace(dateTokens(), ""));

export const TimePreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "time",
  schema: z.strictObject({
    zone: z.string().refine(validTimeZone, "not an IANA time zone").nullable(),
    date_format: z.string().refine(validDateFormat, "not a date format of yyyy yy MM dd HH mm"),
  }),
  initial: { zone: null, date_format: "yy-MM-dd_HH:mm" },
});

export type TimeSetting = z.output<typeof TimePreference.schema>;

export const MessageFoldPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "message_fold",
  schema: z.strictObject({ received: z.number().int().positive(), sent: z.number().int().positive() }),
  initial: { received: 10, sent: 20 },
});

export const CHAT_TABS_MIN = 2;

export const ChatTabsPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "chat_tabs",
  schema: z.number().int().min(CHAT_TABS_MIN),
  initial: 4,
});

export const COMPOSER_ITEMS = Object.freeze(["model", "thinking", "speed", "cwd", "role", "host", "id"] as const);

export const ComposerItemsPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "composer_items",
  schema: z
    .array(z.strictObject({ id: z.enum(COMPOSER_ITEMS), visible: z.boolean() }))
    .refine(
      (items) => items.length === COMPOSER_ITEMS.length && new Set(items.map((item) => item.id)).size === COMPOSER_ITEMS.length,
      "every composer item exactly once",
    ),
  initial: [
    { id: "model", visible: true },
    { id: "thinking", visible: true },
    { id: "speed", visible: true },
    { id: "cwd", visible: true },
    { id: "role", visible: true },
    { id: "host", visible: true },
    { id: "id", visible: true },
  ],
});

export const RECENT_FOLDERS_MAX = 8;

export const RecentFoldersPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "recent_folders",
  schema: z.record(z.string(), z.array(z.string().min(1)).max(RECENT_FOLDERS_MAX)),
  initial: {},
});

export const rememberFolder = (
  recent: Readonly<Record<string, readonly string[]>>,
  client: string,
  folder: string,
): Record<string, string[]> => ({
  ...Object.fromEntries(Object.entries(recent).map(([key, list]) => [key, [...list]])),
  [client]: [folder, ...(recent[client] ?? []).filter((known) => known !== folder)].slice(0, RECENT_FOLDERS_MAX),
});

const Column = z.strictObject({ width: z.number().positive(), open: z.boolean() });

export const ColumnsPreference = defineDeskState({
  namespace: "shell",
  object: "layout",
  key: "columns",
  schema: z.strictObject({ left: Column, right: Column }),
  initial: { left: { width: 260, open: true }, right: { width: 400, open: true } },
});

export type Columns = z.output<typeof ColumnsPreference.schema>;

export const RightTabPreference = defineDeskState({
  namespace: "shell",
  object: "layout",
  key: "right_tab",
  schema: z.string().min(1),
  initial: "board",
});

export const FoldPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "fold",
  schema: z.record(z.string(), z.boolean()),
  initial: {},
});

export const ModelAliasPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "model_alias",
  schema: Aliases,
  initial: {
    opus: "op-5.5",
    "claude-opus-5-5": "op-5.5",
    "claude-opus-5-5-medium": "op-5.5",
    "opencode/claude-opus-5-5": "op-5.5",
    "gpt-6.2-sol": "sol-6.2",
    "gpt-6-2-sol-medium": "sol-6.2",
    "openai/gpt-6.2-sol": "sol-6.2",
    "opencode/gpt-6.2-sol": "sol-6.2",
    "gpt-6.2-astra": "astra-6.2",
    "gpt-6-2-astra-medium": "astra-6.2",
    "openai/gpt-6.2-astra": "astra-6.2",
    "opencode/gpt-6.2-astra": "astra-6.2",
    "gemini-4-neon": "neon",
    "gemini-4-neon-high": "neon",
    "opencode/gemini-4-neon": "neon",
    "gemini-4-carbon": "carbon",
    "gemini-4-carbon-medium": "carbon",
    "opencode/gemini-4-carbon": "carbon",
  },
});

export const HarnessAliasPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "harness_alias",
  schema: Aliases,
  initial: { codex: "cx", claude: "cc", antigravity: "agy", devin: "dv", dsh: "dsh", pi: "pi" },
});

export const ClientAliasPreference = defineDeskState({
  namespace: "shell",
  object: "global",
  key: "client_alias",
  schema: Aliases,
  initial: {},
});

export const ArchivedGoalsPreference = defineDeskState({
  namespace: "shell",
  object: "board",
  key: "archived_goals",
  schema: z.array(z.string()),
  initial: [],
});

export const SHELL_PREFERENCES: readonly DeskStateHandle<JsonValue>[] = Object.freeze([
  LanguagePreference,
  ThemePreference,
  TimePreference,
  MessageFoldPreference,
  ChatTabsPreference,
  ComposerItemsPreference,
  RecentFoldersPreference,
  ColumnsPreference,
  RightTabPreference,
  FoldPreference,
  ModelAliasPreference,
  HarnessAliasPreference,
  ClientAliasPreference,
  ArchivedGoalsPreference,
]);

export const pluginStateHandle = (pluginId: string, key: string): DeskStateHandle<JsonValue> =>
  defineDeskState({ namespace: `plugin-${pluginId}`, object: "global", key, schema: z.json(), initial: null });

export const harnessEnabledPreference = (client: string): DeskStateHandle<Record<string, boolean>> =>
  defineDeskState({
    namespace: "shell-clients",
    object: client,
    key: "harness_enabled",
    schema: z.record(z.string(), z.boolean()),
    initial: {},
  });
