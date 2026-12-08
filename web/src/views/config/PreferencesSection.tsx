import { useId, useState } from "react";
import { useI18n, useWords } from "../../i18n/index.ts";
import { useLanguage, usePlugins } from "../../runtime/react.tsx";
import {
  CHAT_TABS_MIN,
  ChatTabsPreference,
  ComposerItemsPreference,
  FoldPreference,
  HarnessAliasPreference,
  LanguagePreference,
  MessageFoldPreference,
  ThemePreference,
  TimePreference,
} from "../../runtime/reads.tsx";
import type { JsonValue } from "../../runtime/reads.tsx";
import { CHAT_BLOCK_KINDS, kindFolded } from "../../ui/chat-blocks.ts";
import { PreferenceStatus, readyValue, usePreference } from "./preference.tsx";
import type { PreferenceWriter } from "./preference.tsx";
import { Block, SaveBar } from "./parts.tsx";
import { ALIAS_MAX, LANGUAGES, editsDirty, harnessAliasDraft, linesDraft, moveItem, preparePrefs, themeChoices, timeDraft, withFold } from "./prefs.ts";
import type { ComposerItems, HarnessAliases, PrefsEdits, ThemeChoice } from "./prefs.ts";
import styles from "./config.module.css";
import { CONFIG_WORDS } from "./words.ts";

interface TabScope {
  readonly tabId: string;
}

const ThemeLabel = ({ choice }: { readonly choice: ThemeChoice }) => {
  const { t } = useWords(CONFIG_WORDS);
  if (choice.kind === "default") {
    return <>{t("prefs.theme_default")}</>;
  }
  if (choice.kind === "unavailable") {
    return (
      <>
        <code>{choice.value}</code>
        <span className={styles.muted}>{t("prefs.theme_unavailable")}</span>
      </>
    );
  }
  return <span title={`${choice.plugin} · ${choice.layout} · ${choice.value}`}>{choice.label}</span>;
};

const Appearance = ({ tabId }: TabScope) => {
  const { t } = useWords(CONFIG_WORDS);
  const languageName = useId();
  const themeName = useId();
  const language = usePreference(LanguagePreference, tabId);
  const theme = usePreference(ThemePreference, tabId);
  const shownLanguage = useLanguage();
  const mounted = usePlugins((state) => state.mounted);
  const languageValue = readyValue(language);
  const themeValue = readyValue(theme);
  const choices = themeChoices(mounted, shownLanguage, themeValue ?? ThemePreference.initial);
  return (
    <div className={styles.group}>
      <h4>
        {t("prefs.appearance")}
        <span className={styles.note}>{t("prefs.applies_at_once")}</span>
      </h4>
      <fieldset className={styles.choices} data-preference="language">
        <legend>{t("prefs.language")}</legend>
        {LANGUAGES.map((item) => (
          <label key={item}>
            <input
              type="radio"
              name={languageName}
              value={item}
              checked={languageValue === item}
              disabled={languageValue === null || language.busy}
              onChange={() => language.apply(() => item)}
              data-write="preference.language"
            />
            {t(`prefs.language.${item}`)}
          </label>
        ))}
      </fieldset>
      <fieldset className={styles.choices} data-preference="theme">
        <legend>{t("prefs.theme")}</legend>
        {choices.map((choice) => (
          <label key={choice.value} className={choice.kind === "unavailable" ? styles.muted : undefined}>
            <input
              type="radio"
              name={themeName}
              value={choice.value}
              checked={themeValue === choice.value}
              disabled={themeValue === null || theme.busy || (choice.kind === "unavailable" && themeValue !== choice.value)}
              onChange={() => theme.apply(() => choice.value)}
              data-write="preference.theme"
            />
            <ThemeLabel choice={choice} />
          </label>
        ))}
      </fieldset>
      <PreferenceStatus writer={language} name="language" />
      <PreferenceStatus writer={theme} name="theme" />
    </div>
  );
};

const valueOf = <T extends JsonValue>(writer: PreferenceWriter<T>, name: string): T => {
  const value = readyValue(writer);
  if (value === null) {
    throw new Error(`the preference ${name} is read before it is ready`);
  }
  return value;
};

const BROWSER_ZONE = (): string => new Intl.DateTimeFormat().resolvedOptions().timeZone;

const TimeGroup = ({ zone, format, onChange }: { readonly zone: string; readonly format: string; readonly onChange: (zone: string, format: string) => void }) => {
  const { t } = useWords(CONFIG_WORDS);
  const ids = useId();
  const browser = BROWSER_ZONE();
  const zones = [...new Set(["UTC", "Asia/Shanghai", "America/Los_Angeles", browser])];
  const formats = [TimePreference.initial.date_format, "yyyy-MM-dd HH:mm", t("prefs.local_format")];
  return (
    <div className={styles.group} data-preference="time">
      <h4>{t("prefs.time")}</h4>
      <div className={styles.fields}>
        <label className={styles.field}>
          {t("prefs.zone")}
          <input
            className={styles.zone}
            value={zone}
            list={`${ids}-zones`}
            placeholder={t("prefs.zone_browser").replace("{zone}", browser)}
            autoCapitalize="none"
            spellCheck={false}
            aria-describedby={`${ids}-zone-hint`}
            onChange={(event) => onChange(event.target.value, format)}
            data-field="zone"
          />
        </label>
        <datalist id={`${ids}-zones`}>
          {zones.map((value) => (
            <option key={value} value={value} />
          ))}
        </datalist>
        <label className={styles.field}>
          {t("prefs.date_format")}
          <input
            value={format}
            list={`${ids}-formats`}
            maxLength={64}
            autoCapitalize="none"
            spellCheck={false}
            aria-describedby={`${ids}-format-hint`}
            onChange={(event) => onChange(zone, event.target.value)}
            data-field="date_format"
          />
        </label>
        <datalist id={`${ids}-formats`}>
          {formats.map((value) => (
            <option key={value} value={value} />
          ))}
        </datalist>
      </div>
      <p className={styles.note} id={`${ids}-zone-hint`}>
        {t("prefs.zone_hint")}
      </p>
      <p className={styles.note} id={`${ids}-format-hint`}>
        {t("prefs.format_hint")}
      </p>
    </div>
  );
};

const NumberField = ({ label, value, min, field, onChange }: { readonly label: string; readonly value: string; readonly min: number; readonly field: string; readonly onChange: (value: string) => void }) => (
  <label className={styles.field}>
    {label}
    <input type="number" min={min} step={1} required value={value} onChange={(event) => onChange(event.target.value)} data-field={field} />
  </label>
);

const ComposerGroup = ({ items, onChange }: { readonly items: ComposerItems; readonly onChange: (items: ComposerItems) => void }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <fieldset className={styles.composer} data-preference="composer_items">
      <legend>{t("prefs.composer")}</legend>
      <ol>
        {items.map((item, index) => {
          const label = t(`prefs.composer.${item.id}`);
          return (
            <li key={item.id} data-composer-item={item.id}>
              <label>
                <input
                  type="checkbox"
                  checked={item.visible}
                  onChange={(event) => {
                    const visible = event.target.checked;
                    onChange(items.map((each) => (each.id === item.id ? { id: each.id, visible } : each)));
                  }}
                />
                {label}
              </label>
              <button
                type="button"
                aria-label={t("prefs.move_up").replace("{item}", label)}
                title={t("prefs.move_up").replace("{item}", label)}
                disabled={index === 0}
                onClick={() => onChange(moveItem(items, index, index - 1))}
                data-move="up"
              >
                ↑
              </button>
              <button
                type="button"
                aria-label={t("prefs.move_down").replace("{item}", label)}
                title={t("prefs.move_down").replace("{item}", label)}
                disabled={index === items.length - 1}
                onClick={() => onChange(moveItem(items, index, index + 1))}
                data-move="down"
              >
                ↓
              </button>
            </li>
          );
        })}
      </ol>
    </fieldset>
  );
};

const FoldGroup = ({ folds, onChange }: { readonly folds: Readonly<Record<string, boolean>>; readonly onChange: (folds: Record<string, boolean>) => void }) => {
  const { t } = useWords(CONFIG_WORDS);
  const common = useI18n();
  return (
    <fieldset className={styles.choices} data-preference="fold">
      <legend>{t("prefs.fold")}</legend>
      {CHAT_BLOCK_KINDS.map((kind) => (
        <label key={kind}>
          <input
            type="checkbox"
            checked={kindFolded(folds, kind)}
            onChange={(event) => onChange(withFold(folds, kind, event.target.checked))}
            data-fold-kind={kind}
          />
          {common.t(`chat.kind.${kind}`)}
        </label>
      ))}
    </fieldset>
  );
};

const HarnessAliasGroup = ({ aliases, onChange }: { readonly aliases: HarnessAliases; readonly onChange: (aliases: HarnessAliases) => void }) => {
  const { t } = useWords(CONFIG_WORDS);
  return (
    <div className={styles.group} data-preference="harness_alias">
      <h4>{t("prefs.harness_alias")}</h4>
      <div className={styles.aliases}>
        {Object.entries(aliases).map(([id, alias]) => (
          <label key={id} className={styles.field} data-harness-alias={id}>
            <code>{id}</code>
            <input
              value={alias}
              maxLength={ALIAS_MAX}
              placeholder={id}
              aria-label={t("prefs.harness_alias_of").replace("{id}", id)}
              autoCapitalize="none"
              spellCheck={false}
              onChange={(event) => onChange({ ...aliases, [id]: event.target.value })}
              data-field="alias"
            />
          </label>
        ))}
      </div>
      <p className={styles.note}>{t("prefs.harness_alias_hint")}</p>
    </div>
  );
};

const Drafted = ({ tabId }: TabScope) => {
  const { t } = useWords(CONFIG_WORDS);
  const time = usePreference(TimePreference, tabId);
  const lines = usePreference(MessageFoldPreference, tabId);
  const chatTabs = usePreference(ChatTabsPreference, tabId);
  const composer = usePreference(ComposerItemsPreference, tabId);
  const fold = usePreference(FoldPreference, tabId);
  const harnesses = usePreference(HarnessAliasPreference, tabId);
  const [edits, setEdits] = useState<PrefsEdits>({});
  const writers = [time, lines, chatTabs, composer, fold, harnesses];
  const statuses = (
    <>
      <PreferenceStatus writer={time} name="time" />
      <PreferenceStatus writer={lines} name="message_fold" />
      <PreferenceStatus writer={chatTabs} name="chat_tabs" />
      <PreferenceStatus writer={composer} name="composer_items" />
      <PreferenceStatus writer={fold} name="fold" />
      <PreferenceStatus writer={harnesses} name="harness_alias" />
    </>
  );
  if (writers.some((writer) => writer.state.status !== "ready")) {
    return (
      <>
        {writers.some((writer) => writer.state.status === "loading") ? <p className={styles.muted}>{t("config.loading")}</p> : null}
        {statuses}
      </>
    );
  }
  const shownTime = edits.time ?? timeDraft(valueOf(time, "time"));
  const shownLines = edits.message_fold ?? linesDraft(valueOf(lines, "message_fold"));
  const shownTabs = edits.chat_tabs ?? String(valueOf(chatTabs, "chat_tabs"));
  const shownComposer = edits.composer_items ?? valueOf(composer, "composer_items");
  const shownFold = edits.fold ?? valueOf(fold, "fold");
  const shownHarnesses = edits.harness_alias ?? harnessAliasDraft(HarnessAliasPreference.initial, valueOf(harnesses, "harness_alias"));
  const dirty = editsDirty(edits);
  const busy = writers.some((writer) => writer.busy);
  const prepared = preparePrefs(edits, CHAT_TABS_MIN);
  const problem = "problem" in prepared ? prepared.problem : null;
  const edit = (patch: PrefsEdits): void => setEdits((current) => ({ ...current, ...patch }));
  const put = <T extends JsonValue>(writer: PreferenceWriter<T>, value: T | undefined, key: keyof PrefsEdits): void => {
    if (value !== undefined) {
      writer.apply(
        () => value,
        () => setEdits((current) => ({ ...current, [key]: undefined })),
      );
    }
  };
  const save = (): void => {
    if ("problem" in prepared) {
      return;
    }
    const values = prepared.values;
    put(time, values.time, "time");
    put(lines, values.message_fold, "message_fold");
    put(chatTabs, values.chat_tabs, "chat_tabs");
    put(composer, values.composer_items, "composer_items");
    put(fold, values.fold, "fold");
    put(harnesses, values.harness_alias, "harness_alias");
  };
  return (
    <form
      data-preference-form=""
      onSubmit={(event) => {
        event.preventDefault();
        save();
      }}
    >
      <TimeGroup zone={shownTime.zone} format={shownTime.format} onChange={(zone, format) => edit({ time: { zone, format } })} />
      <div className={styles.group} data-preference="conversations">
        <h4>{t("prefs.conversations")}</h4>
        <div className={styles.fields}>
          <NumberField label={t("prefs.fold_received")} value={shownLines.received} min={1} field="received" onChange={(received) => edit({ message_fold: { ...shownLines, received } })} />
          <NumberField label={t("prefs.fold_sent")} value={shownLines.sent} min={1} field="sent" onChange={(sent) => edit({ message_fold: { ...shownLines, sent } })} />
          <NumberField label={t("prefs.chat_tabs")} value={shownTabs} min={CHAT_TABS_MIN} field="chat_tabs" onChange={(value) => edit({ chat_tabs: value })} />
        </div>
        <FoldGroup folds={shownFold} onChange={(folds) => edit({ fold: folds })} />
      </div>
      <div className={styles.group}>
        <ComposerGroup items={shownComposer} onChange={(items) => edit({ composer_items: items })} />
      </div>
      <HarnessAliasGroup aliases={shownHarnesses} onChange={(aliases) => edit({ harness_alias: aliases })} />
      <SaveBar dirty={dirty} busy={busy}>
        <button type="submit" data-variant="primary" disabled={!dirty || busy || problem !== null} data-write="preference.save" data-save="">
          {busy ? t("table.saving") : t("table.save")}
        </button>
        <button type="button" disabled={!dirty || busy} onClick={() => setEdits({})} data-undo="">
          {t("config.undo")}
        </button>
        {dirty && problem !== null ? (
          <span className={styles.error} role="alert" data-preference-problem={problem}>
            {t(`prefs.problem.${problem}`).replace("{min}", String(CHAT_TABS_MIN))}
          </span>
        ) : null}
      </SaveBar>
      {statuses}
    </form>
  );
};

export const PreferencesSection = ({ tabId }: TabScope) => (
  <Block id="preferences">
    <Appearance tabId={tabId} />
    <Drafted tabId={tabId} />
  </Block>
);
