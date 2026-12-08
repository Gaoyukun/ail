import { useState } from "react";
import { useI18n } from "../i18n/index.ts";
import { pageTabId, useWorkspace } from "../runtime/react.tsx";
import { ErrorBoundary } from "../ui/ErrorBoundary.tsx";
import { ControlBarContext } from "../ui/bar.tsx";
import { localText } from "../ui/contributions.ts";
import type { PageView } from "../ui/contributions.ts";
import { useRegistry } from "./registry.tsx";
import styles from "./page.module.css";

export const Page = ({ page, alone }: { readonly page: PageView; readonly alone: boolean }) => {
  const { t, language } = useI18n();
  const workspace = useWorkspace();
  const registry = useRegistry();
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const contribution = registry.pages[page];
  const sections = registry.sections.filter((section) => section.page === page);
  const tabId = pageTabId(page);
  const title = t(`shell.page.${page}`);
  return (
    <div className={styles.page} data-page={page}>
      {alone ? null : (
        <div className={styles.row1}>
          <button type="button" className={styles.back} data-back-desk="" onClick={workspace.closePage}>
            {t("shell.back")}
          </button>
        </div>
      )}
      <div className={styles.row2}>
        <span className={styles.title}>{title}</span>
        <div ref={setSlot} className={styles.slot} data-control-bar={tabId} />
      </div>
      <ControlBarContext value={slot}>
        <div className={styles.body}>
          <ErrorBoundary owner={title}>
            {contribution === undefined ? (
              <p className={styles.empty}>
                {t("shell.view_unregistered")} <code>{page}</code>
              </p>
            ) : (
              <contribution.Content tabId={tabId} />
            )}
          </ErrorBoundary>
          {sections.map((section) => (
            <section key={section.id} className={styles.section} aria-label={localText(section.title, language)} data-page-section={section.id}>
              <h2 className={styles.sectionTitle}>{localText(section.title, language)}</h2>
              <ErrorBoundary owner={localText(section.title, language)}>
                <section.Content tabId={tabId} />
              </ErrorBoundary>
            </section>
          ))}
        </div>
      </ControlBarContext>
    </div>
  );
};
