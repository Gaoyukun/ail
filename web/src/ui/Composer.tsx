import { Fragment, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import { useI18n, useWords } from "../i18n/index.ts";
import { useDeskCommands, useDeskState } from "../runtime/react.tsx";
import type { DeskCommands } from "../runtime/react.tsx";
import { ComposerItemsPreference } from "../runtime/reads.tsx";
import { useDraft, useModelAliases } from "../runtime/views.tsx";
import type { DraftTarget, Session, SessionConfig } from "../runtime/views.tsx";
import { AnchoredPopover } from "./anchored.tsx";
import { SEARCH_FROM, composerBar, configLocked, extraConfigs, harnessLogo, matchingOptions, optionName } from "./chat-derive.ts";
import type { ComposerItem } from "./chat-derive.ts";
import { CHAT_WORDS } from "./chat-words.ts";
import styles from "./composer.module.css";
import { ErrorAlert } from "./ErrorAlert.tsx";
import { useTabOverlayState } from "./primitives.ts";

export interface ComposerSpec {
  readonly target: DraftTarget;
  readonly command: string;
  readonly enabled: boolean;
  readonly send: (commands: DeskCommands, text: string) => Promise<unknown>;
  readonly afterSend?: () => Promise<void>;
}

export type ComposerSession = Pick<Session, "harness" | "model" | "thinking" | "configs" | "config_change" | "status">;

export type ComposerMetadata = Partial<Record<Exclude<ComposerItem, "model" | "thinking" | "speed">, ReactNode>>;

export interface ComposerProps {
  readonly tabId: string;
  readonly spec: ComposerSpec;
  readonly session: ComposerSession | null;
  readonly configure: ((configId: string, value: string) => Promise<unknown>) | null;
  readonly stop: (() => Promise<unknown>) | null;
  readonly metadata: ComposerMetadata;
  readonly blocked?: boolean;
  readonly placeholder?: string;
  readonly label?: string;
}

const ThinkingIcon = () => (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M12 5a3 3 0 0 0-5.8-1.1A4 4 0 0 0 4 10.6a3.7 3.7 0 0 0 .9 6.4A3.6 3.6 0 0 0 12 18V5Zm0 0a3 3 0 0 1 5.8-1.1 4 4 0 0 1 2.2 6.7 3.7 3.7 0 0 1-.9 6.4A3.6 3.6 0 0 1 12 18M6.3 9A3.4 3.4 0 0 0 9 12m8.7-3A3.4 3.4 0 0 1 15 12" />
  </svg>
);

const HarnessIcon = ({ harness }: { readonly harness: string }) => {
  const logo = harnessLogo(harness);
  return (
    <span className={styles.harness} aria-hidden="true">
      {logo === null ? (
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="5" width="18" height="14" rx="3" />
          <path d="m7 9 3 3-3 3m6 0h4" />
        </svg>
      ) : (
        <span className={styles.logo} data-logo={logo} />
      )}
    </span>
  );
};

interface PickerProps {
  readonly tabId: string;
  readonly config: SessionConfig;
  readonly label: string;
  readonly className: string | undefined;
  readonly change: ComposerSession["config_change"];
  readonly locked: boolean;
  readonly configure: (configId: string, value: string) => Promise<unknown>;
  readonly children: ReactNode;
}

const ConfigPicker = ({ tabId, config, label, className, change, locked, configure, children }: PickerProps) => {
  const { t } = useWords(CHAT_WORDS);
  const [open, setOpen] = useTabOverlayState(tabId);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<unknown>(null);
  const mine = change !== null && change.config_id === config.id ? change : null;
  const pending = mine !== null && (mine.status === "queued" || mine.status === "applying");
  const failed = mine !== null && mine.status === "failed" ? mine : null;
  const options = matchingOptions(config, query);
  const pick = async (value: string): Promise<void> => {
    setError(null);
    try {
      await configure(config.id, value);
      setOpen(false);
    } catch (failure) {
      setError(failure);
    }
  };
  return (
    <AnchoredPopover
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        setQuery("");
      }}
      label={config.name}
      size={config.options.length >= SEARCH_FROM ? "search" : "menu"}
      sideOffset={8}
      flush
      trigger={
        <button
          type="button"
          className={className}
          aria-label={label}
          title={label}
          aria-haspopup="listbox"
          disabled={locked}
          data-write="session.config"
          data-config={config.id}
        >
          {children}
        </button>
      }
    >
      <div className={styles.pickerHead}>{config.name}</div>
      {config.options.length >= SEARCH_FROM ? (
        <div className={styles.searchBox}>
          <input
            type="search"
            className={styles.search}
            value={query}
            placeholder={t("composer.search")}
            aria-label={t("composer.search")}
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>
      ) : null}
      <div className={styles.options} role="listbox" aria-label={config.name}>
        {options.length === 0 ? <p className={styles.empty}>{t("composer.no_match")}</p> : null}
        {options.map((option) => (
          <button
            key={option.id}
            type="button"
            role="option"
            className={styles.option}
            aria-selected={option.id === config.current}
            disabled={pending}
            onClick={() => void pick(option.id)}
            data-option={option.id}
          >
            <span className={styles.optionName}>{option.name}</span>
            {option.id === config.current ? (
              <span className={styles.check} aria-hidden="true">
                ✓
              </span>
            ) : null}
          </button>
        ))}
      </div>
      {!pending && failed === null && error === null ? null : (
        <div className={styles.status}>
          {pending ? <p className={styles.note}>{t("composer.pending")}</p> : null}
          {failed === null ? null : (
            <div className={styles.failed} role="alert">
              <span>
                {t("composer.config_failed")}
                {failed.error === null ? "" : `：${failed.error.code}: ${failed.error.message}`}
              </span>
              <button type="button" onClick={() => void pick(failed.value)} data-retry-config="">
                {t("composer.retry_config")}
              </button>
            </div>
          )}
          {error === null ? null : <ErrorAlert error={error} />}
        </div>
      )}
    </AnchoredPopover>
  );
};

const Values = ({ tabId, session, configure, metadata }: Pick<ComposerProps, "tabId" | "session" | "configure" | "metadata">) => {
  const { t } = useWords(CHAT_WORDS);
  const models = useModelAliases();
  const layout = useDeskState(ComposerItemsPreference);
  const items = layout.status === "ready" ? layout.value : ComposerItemsPreference.initial;
  const configs = session?.configs ?? [];
  const modelConfig = configs.find((config) => config.category === "model");
  const thinkingConfig = configs.find((config) => config.category === "thought_level");
  const modelId = modelConfig?.current ?? session?.model ?? null;
  const thinking = thinkingConfig === undefined ? (session?.thinking ?? null) : optionName(thinkingConfig);
  const available = new Set<ComposerItem>(
    [
      session === null ? null : ("model" as const),
      thinking === null ? null : ("thinking" as const),
      ...(["cwd", "role", "host", "id"] as const).filter((id) => metadata[id] !== undefined),
    ].filter((id) => id !== null),
  );
  const bar = composerBar(items, available);
  const extras = configure === null ? [] : extraConfigs(configs, bar);
  const modelText = modelId === null ? null : (models[modelId] ?? modelId);
  const modelLabel = `${t("composer.model")}：${modelId ?? session?.harness ?? ""}`;
  const thinkingLabel = `${t("composer.thinking")}：${thinking ?? ""}`;
  const editable = (config: SessionConfig | undefined): config is SessionConfig =>
    configure !== null && config !== undefined && config.options.length > 0;
  const locked = session !== null && configLocked(session.status);
  const modelBody =
    session === null ? null : (
      <>
        <HarnessIcon harness={session.harness} />
        {modelText === null ? null : <span className={styles.model}>{modelText}</span>}
      </>
    );
  const rendered: Partial<Record<ComposerItem, ReactNode>> = {
    ...metadata,
    model:
      configure !== null && editable(modelConfig) && session !== null ? (
        <ConfigPicker tabId={tabId} config={modelConfig} label={modelLabel} className={styles.modelGroup} change={session.config_change} locked={locked} configure={configure}>
          {modelBody}
        </ConfigPicker>
      ) : (
        <span className={styles.modelGroup} title={modelLabel} data-item="model">
          {modelBody}
        </span>
      ),
    thinking:
      configure !== null && editable(thinkingConfig) && session !== null ? (
        <ConfigPicker tabId={tabId} config={thinkingConfig} label={thinkingLabel} className={styles.icon} change={session.config_change} locked={locked} configure={configure}>
          <ThinkingIcon />
        </ConfigPicker>
      ) : (
        <span className={styles.icon} role="img" aria-label={thinkingLabel} title={thinkingLabel} data-item="thinking">
          <ThinkingIcon />
        </span>
      ),
  };
  return (
    <div className={styles.values} data-composer-items={bar.join(" ")}>
      {bar.map((id) => (
        <Fragment key={id}>{rendered[id]}</Fragment>
      ))}
      {configure === null || session === null
        ? null
        : extras.map((config) => {
            const value = optionName(config);
            const label = `${config.name}：${value}`;
            return (
              <ConfigPicker key={config.id} tabId={tabId} config={config} label={label} className={styles.extra} change={session.config_change} locked={locked} configure={configure}>
                <span>{value}</span>
              </ConfigPicker>
            );
          })}
    </div>
  );
};

const SendIcon = () => (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    <path d="M12 19V5m-6 6 6-6 6 6" />
  </svg>
);

const StopIcon = () => (
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" />
  </svg>
);

export const Composer = ({ tabId, spec, session, configure, stop, metadata, blocked, placeholder, label }: ComposerProps) => {
  const { t } = useWords(CHAT_WORDS);
  const words = useI18n();
  const commands = useDeskCommands();
  const draft = useDraft(spec.target);
  const [busy, setBusy] = useState<"send" | "stop" | null>(null);
  const [error, setError] = useState<unknown>(null);
  const empty = draft.text.trim() === "";
  const ready = spec.enabled && busy === null && blocked !== true && !empty;
  const stopping = stop !== null && empty;
  const run = async (kind: "send" | "stop", action: () => Promise<unknown>): Promise<void> => {
    setBusy(kind);
    setError(null);
    try {
      await action();
    } catch (failure) {
      setError(failure);
    } finally {
      setBusy(null);
    }
  };
  const send = (): Promise<void> => {
    const text = draft.text;
    return run("send", async () => {
      await spec.send(commands, text);
      if (draft.current() === text) {
        draft.remove();
      }
      await spec.afterSend?.();
    });
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>): void => {
    if (event.nativeEvent.isComposing || event.key !== "Enter" || !(event.ctrlKey || event.metaKey)) {
      return;
    }
    event.preventDefault();
    if (ready) {
      void send();
    }
  };
  return (
    <form
      className={styles.composer}
      data-write={spec.command}
      onSubmit={(event) => {
        event.preventDefault();
        if (ready) {
          void send();
        }
      }}
    >
      {error === null ? null : <ErrorAlert error={error} />}
      <div className={styles.card}>
        <textarea
          className={styles.input}
          aria-label={label ?? words.t("chat.input")}
          placeholder={placeholder ?? t("composer.placeholder")}
          value={draft.text}
          rows={1}
          disabled={!spec.enabled}
          onChange={(event) => draft.set(event.target.value)}
          onKeyDown={onKeyDown}
          data-composer={spec.target}
        />
        <div className={styles.bar}>
          <Values tabId={tabId} session={session} configure={configure} metadata={metadata} />
          {stopping ? (
            <button
              type="button"
              className={styles.action}
              data-stop=""
              data-write="session.cancel"
              aria-label={t("composer.stop")}
              title={t("composer.stop")}
              disabled={busy !== null}
              onClick={() => void run("stop", stop)}
            >
              <StopIcon />
            </button>
          ) : (
            <button type="submit" className={styles.action} data-send="" aria-label={t("composer.send")} title={t("composer.send")} disabled={!ready}>
              <SendIcon />
            </button>
          )}
        </div>
      </div>
    </form>
  );
};
