import type { Language, MountedPlugin, TimeSetting } from "../../runtime/react.tsx";
import { validDateFormat, validTimeZone } from "../../runtime/reads.tsx";
import type { ComposerItemsPreference, FoldPreference } from "../../runtime/reads.tsx";

export const LANGUAGES: readonly Language[] = Object.freeze(["zh", "en"]);

export const pick = <T extends string>(options: readonly T[], value: string): T => {
  const found = options.find((option) => option === value);
  if (found === undefined) {
    throw new TypeError(`${value} is not one of ${options.join(", ")}`);
  }
  return found;
};

export type ThemeChoice =
  | { readonly kind: "default"; readonly value: "default" }
  | { readonly kind: "declared"; readonly value: string; readonly label: string; readonly plugin: string; readonly layout: string }
  | { readonly kind: "unavailable"; readonly value: string };

export const themeChoices = (
  mounted: Readonly<Record<string, MountedPlugin>>,
  language: Language,
  current: string,
): readonly ThemeChoice[] => {
  const declared = Object.values(mounted)
    .sort((a, b) => a.id.localeCompare(b.id))
    .flatMap((plugin) =>
      plugin.themes.map(
        (theme): ThemeChoice => ({
          kind: "declared",
          value: `${plugin.id}/${theme.id}`,
          label: theme.label[language],
          plugin: plugin.name,
          layout: theme.layout,
        }),
      ),
    );
  const choices: ThemeChoice[] = [{ kind: "default", value: "default" }, ...declared];
  return choices.some((choice) => choice.value === current) ? choices : [...choices, { kind: "unavailable", value: current }];
};

export const withFold = (folds: Readonly<Record<string, boolean>>, kind: string, folded: boolean): Record<string, boolean> => ({
  ...folds,
  [kind]: folded,
});

export const harnessOn = (enabled: Readonly<Record<string, boolean>>, harness: string): boolean => enabled[harness] ?? true;

export const withHarness = (
  enabled: Readonly<Record<string, boolean>>,
  harness: string,
  on: boolean,
): Record<string, boolean> => ({ ...enabled, [harness]: on });

export const harnessNames = (reported: readonly { readonly name: string }[], enabled: Readonly<Record<string, boolean>>): readonly string[] =>
  [...new Set([...reported.map((item) => item.name), ...Object.keys(enabled)])].sort();

export const ALIAS_MAX = 16;

export interface AliasRow {
  readonly id: string;
  readonly key: string;
  readonly alias: string;
}

export const aliasRows = (aliases: Readonly<Record<string, string>>): readonly AliasRow[] =>
  Object.entries(aliases)
    .sort(([a, x], [b, y]) => x.localeCompare(y) || a.localeCompare(b))
    .map(([key, alias]) => ({ id: `saved:${key}`, key, alias }));

export const sameAliases = (a: Readonly<Record<string, string>>, b: Readonly<Record<string, string>>): boolean =>
  Object.keys(a).length === Object.keys(b).length && Object.entries(a).every(([key, alias]) => Object.hasOwn(b, key) && b[key] === alias);

export type AliasProblem = "blank" | "duplicate";

export const aliasProblem = (rows: readonly AliasRow[]): AliasProblem | null => {
  const keys = rows.map((row) => row.key.trim());
  if (keys.some((key) => key === "") || rows.some((row) => row.alias.trim() === "")) {
    return "blank";
  }
  return new Set(keys).size === keys.length ? null : "duplicate";
};

export const aliasRecord = (rows: readonly AliasRow[]): Record<string, string> =>
  Object.fromEntries(rows.map((row) => [row.key.trim(), row.alias.trim()]));

export type HarnessAliases = Readonly<Record<string, string>>;

export const harnessAliasDraft = (defaults: HarnessAliases, saved: HarnessAliases): HarnessAliases =>
  Object.fromEntries([...new Set([...Object.keys(defaults), ...Object.keys(saved)])].map((id) => [id, saved[id] ?? ""]));

export const typedAliases = (draft: HarnessAliases): Record<string, string> =>
  Object.fromEntries(Object.entries(draft).flatMap(([id, alias]) => (alias.trim() === "" ? [] : [[id, alias.trim()]])));

export type ComposerItems = (typeof ComposerItemsPreference)["initial"];

export type Folds = (typeof FoldPreference)["initial"];

export interface TimeDraft {
  readonly zone: string;
  readonly format: string;
}

export interface LinesDraft {
  readonly received: string;
  readonly sent: string;
}

export interface PrefsEdits {
  readonly time?: TimeDraft | undefined;
  readonly message_fold?: LinesDraft | undefined;
  readonly chat_tabs?: string | undefined;
  readonly composer_items?: ComposerItems | undefined;
  readonly fold?: Folds | undefined;
  readonly harness_alias?: HarnessAliases | undefined;
}

export interface PrefsValues {
  readonly time?: TimeSetting;
  readonly message_fold?: { readonly received: number; readonly sent: number };
  readonly chat_tabs?: number;
  readonly composer_items?: ComposerItems;
  readonly fold?: Folds;
  readonly harness_alias?: Record<string, string>;
}

export type PrefsProblem = "zone" | "format" | "lines" | "chat_tabs";

export const timeDraft = (time: TimeSetting): TimeDraft => ({ zone: time.zone ?? "", format: time.date_format });

export const linesDraft = (lines: { readonly received: number; readonly sent: number }): LinesDraft => ({
  received: String(lines.received),
  sent: String(lines.sent),
});

const wholeAtLeast = (text: string, min: number): number | null => {
  const value = Number(text.trim());
  return text.trim() !== "" && Number.isSafeInteger(value) && value >= min ? value : null;
};

export const editsDirty = (edits: PrefsEdits): boolean => Object.values(edits).some((value) => value !== undefined);

export const preparePrefs = (
  edits: PrefsEdits,
  chatTabsMin: number,
): { readonly problem: PrefsProblem } | { readonly values: PrefsValues } => {
  const zone = edits.time?.zone.trim() ?? "";
  if (edits.time !== undefined && zone !== "" && !validTimeZone(zone)) {
    return { problem: "zone" };
  }
  const format = edits.time?.format.trim() ?? "";
  if (edits.time !== undefined && !validDateFormat(format)) {
    return { problem: "format" };
  }
  const received = edits.message_fold === undefined ? null : wholeAtLeast(edits.message_fold.received, 1);
  const sent = edits.message_fold === undefined ? null : wholeAtLeast(edits.message_fold.sent, 1);
  if (edits.message_fold !== undefined && (received === null || sent === null)) {
    return { problem: "lines" };
  }
  const chatTabs = edits.chat_tabs === undefined ? null : wholeAtLeast(edits.chat_tabs, chatTabsMin);
  if (edits.chat_tabs !== undefined && chatTabs === null) {
    return { problem: "chat_tabs" };
  }
  return {
    values: {
      ...(edits.time === undefined ? {} : { time: { zone: zone === "" ? null : zone, date_format: format } }),
      ...(received === null || sent === null ? {} : { message_fold: { received, sent } }),
      ...(chatTabs === null ? {} : { chat_tabs: chatTabs }),
      ...(edits.composer_items === undefined ? {} : { composer_items: edits.composer_items }),
      ...(edits.fold === undefined ? {} : { fold: edits.fold }),
      ...(edits.harness_alias === undefined ? {} : { harness_alias: typedAliases(edits.harness_alias) }),
    },
  };
};

export const moveItem = <T>(items: readonly T[], from: number, to: number): T[] => {
  const next = [...items];
  const [item] = next.splice(from, 1);
  if (item === undefined) {
    throw new RangeError(`no item at ${from} of ${items.length}`);
  }
  next.splice(to, 0, item);
  return next;
};
