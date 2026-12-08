import type { ComponentType } from "react";
import { useState } from "react";
import { useWords } from "../../i18n/index.ts";
import { useAccessMode } from "../../runtime/react.tsx";
import type { ScopeProps } from "../../ui/contributions.ts";
import { REDUCED_MOTION_QUERY, useMediaQuery } from "../../ui/primitives.ts";
import { CatalogSection } from "./CatalogSection.tsx";
import { CfgSection } from "./CfgSection.tsx";
import { ClientsSection } from "./ClientsSection.tsx";
import styles from "./config.module.css";
import { DocsSection } from "./DocsSection.tsx";
import { configGroups } from "./layout.ts";
import type { SectionId } from "./layout.ts";
import { MainRepoSection } from "./MainRepoSection.tsx";
import { ModelsSection } from "./ModelsSection.tsx";
import { ConfigAnchors } from "./parts.tsx";
import type { Anchor } from "./parts.tsx";
import { PluginsSection } from "./PluginsSection.tsx";
import { PreferencesSection } from "./PreferencesSection.tsx";
import { CONFIG_WORDS } from "./words.ts";

const SECTIONS: Readonly<Record<SectionId, ComponentType<ScopeProps>>> = Object.freeze({
  preferences: PreferencesSection,
  clients: ClientsSection,
  "main-repo": MainRepoSection,
  catalog: CatalogSection,
  cfg: CfgSection,
  models: ModelsSection,
  docs: DocsSection,
  plugins: PluginsSection,
});

export const ConfigTab = ({ tabId }: ScopeProps) => {
  const { t } = useWords(CONFIG_WORDS);
  const groups = configGroups(useAccessMode() === "control");
  const reduced = useMediaQuery(REDUCED_MOTION_QUERY);
  const [anchors] = useState(() => new Map<SectionId, HTMLElement>());
  const anchor: Anchor = (id) => (element) => {
    if (element !== null) {
      anchors.set(id, element);
    }
    return () => {
      anchors.delete(id);
    };
  };
  const go = (id: SectionId): void => {
    const element = anchors.get(id);
    if (element === undefined) {
      throw new Error(`the config page lists the section ${id} but has not mounted it`);
    }
    element.scrollIntoView({ behavior: reduced ? "auto" : "smooth", block: "start" });
  };
  return (
    <div className={styles.page} data-config="">
      <nav className={styles.nav} aria-label={t("config.nav")}>
        {groups.map((group) => (
          <div key={group.id} className={styles.navGroup} data-config-group={group.id}>
            <p className={styles.navTitle}>{t(`config.group.${group.id}`)}</p>
            <ul className={styles.navList}>
              {group.sections.map((section) => (
                <li key={section}>
                  <button type="button" onClick={() => go(section)} data-config-nav={section}>
                    {t(`config.section.${section}`)}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ))}
      </nav>
      <div className={styles.main}>
        <ConfigAnchors value={anchor}>
          {groups
            .flatMap((group) => group.sections)
            .map((section) => {
              const Section = SECTIONS[section];
              return <Section key={section} tabId={tabId} />;
            })}
        </ConfigAnchors>
      </div>
    </div>
  );
};
