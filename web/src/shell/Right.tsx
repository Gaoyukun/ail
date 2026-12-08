import { useCallback, useState } from "react";
import type { ReactNode } from "react";
import { useI18n } from "../i18n/index.ts";
import { rightTabId, useAccessMode, usePlugins, useRightTab, useRuntime } from "../runtime/react.tsx";
import { useOpenWindow } from "../runtime/views.tsx";
import { ErrorBoundary } from "../ui/ErrorBoundary.tsx";
import { ControlBarContext, OpenAloneIcon } from "../ui/bar.tsx";
import { localText } from "../ui/contributions.ts";
import { mountRef } from "../ui/primitives.ts";
import { SlotBody, slotKey, usePluginSlots } from "./PluginSlots.tsx";
import { useRegistry } from "./registry.tsx";
import styles from "./right.module.css";

interface RightEntry {
  readonly id: string;
  readonly title: string;
  readonly about: string;
  readonly body: ReactNode;
  readonly actions: ReactNode;
}

const useRightEntries = (): readonly RightEntry[] => {
  const registry = useRegistry();
  const accessMode = useAccessMode();
  const slots = usePluginSlots("right.panel");
  const { language } = useI18n();
  return [
    ...registry.rightTabs
      .filter((tab) => tab.controlOnly !== true || accessMode === "control")
      .map((tab) => ({
        id: tab.id,
        title: localText(tab.title, language),
        about: localText(tab.about, language),
        body: <tab.Content tabId={rightTabId(tab.id)} />,
        actions: tab.Actions === undefined ? null : <tab.Actions tabId={rightTabId(tab.id)} />,
      })),
    ...slots.map((placed) => ({
      id: slotKey(placed),
      title: placed.slot.title[language],
      about: placed.plugin.id,
      body: <SlotBody placed={placed} />,
      actions: null,
    })),
  ];
};

const Panel = ({ entry, shown }: { readonly entry: RightEntry; readonly shown: boolean }) => {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  return (
    <div role="tabpanel" className={styles.panel} hidden={!shown} data-right-panel={entry.id} aria-label={entry.title}>
      <div className={styles.row2}>
        <div ref={setSlot} className={styles.slot} />
        <h2 className={styles.fallbackTitle} title={entry.about}>
          {entry.title}
        </h2>
        {entry.actions === null ? null : <span className={styles.actions}>{entry.actions}</span>}
      </div>
      <ControlBarContext value={slot}>
        <div className={styles.body}>
          <ErrorBoundary owner={entry.title}>{entry.body}</ErrorBoundary>
        </div>
      </ControlBarContext>
    </div>
  );
};

export const RightContent = () => {
  const { t } = useI18n();
  const runtime = useRuntime();
  const openWindow = useOpenWindow();
  const entries = useRightEntries();
  const preferred = useRightTab();
  const selected = entries.find((entry) => entry.id === preferred) ?? entries[0];
  return (
    <div className={styles.right}>
      <div className={styles.row1}>
        <div role="tablist" className={styles.tabs} aria-label={t("region.right_views")}>
          {entries.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="tab"
              aria-selected={entry === selected}
              data-right-tab={entry.id}
              onClick={() => runtime.rightTab.commit(entry.id)}
            >
              {entry.title}
            </button>
          ))}
        </div>
        {selected === undefined ? null : (
          <button
            type="button"
            className={styles.icon}
            title={t("shell.open_alone")}
            aria-label={t("shell.open_alone")}
            data-open-panel={selected.id}
            onClick={() => openWindow(`?panel=${encodeURIComponent(selected.id)}`)}
          >
            <OpenAloneIcon />
          </button>
        )}
      </div>
      <div className={styles.panels}>
        {entries.map((entry) => (
          <Panel key={entry.id} entry={entry} shown={entry === selected} />
        ))}
      </div>
    </div>
  );
};

export const InvalidPanel = ({ query, id }: { readonly query: "panel" | "solo"; readonly id: string }) => {
  const { t } = useI18n();
  const { log } = useRuntime();
  const ref = useCallback(
    mountRef<HTMLElement>(() => {
      log("warn", "navigation.invalid_panel", { [query]: id });
      return undefined;
    }),
    [log, query, id],
  );
  return (
    <section ref={ref} role="alert" className={styles.invalid} data-invalid-panel={id}>
      <strong>{t("shell.invalid_panel")}</strong>
      <code>{id}</code>
    </section>
  );
};

export const PanelAlone = ({ id }: { readonly id: string }) => {
  const entries = useRightEntries();
  const pending = usePlugins(
    (state) =>
      state.listing.status === "loading" ||
      (state.listing.status === "ready" &&
        state.listing.plugins.some((plugin) => state.mounted[plugin.id] === undefined && state.failures[plugin.id] === undefined)),
  );
  const entry = entries.find((item) => item.id === id);
  if (entry === undefined) {
    return pending ? null : <InvalidPanel query="panel" id={id} />;
  }
  return (
    <div className={styles.right} data-panel-alone={id}>
      <div className={styles.panels}>
        <Panel entry={entry} shown />
      </div>
    </div>
  );
};
